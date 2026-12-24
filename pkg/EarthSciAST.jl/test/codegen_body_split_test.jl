# Intra-kernel body split (tree_walk/codegen_kernel.jl).
#
# A kernel whose emitted cell body exceeds `_codegen_fn_node_cap` is partitioned
# so no single generated function is oversized — the body is split across
# `@noinline` helper functions threaded by RETURN VALUE — while the kernel STAYS
# FULLY COMPILED and NEVER declines to the per-cell interpreter (runtime speed is
# critical; the duo LMARS momentum kernels are ~1.5e5 nodes and would otherwise
# OOM the Julia compiler as one function). This pins:
#   * a forced-split build (tiny ESS_CODEGEN_FN_NODE_CAP) still CODEGENS the
#     kernel (`:codegen_kernel` fires) and does NOT decline it to the interpreter;
#   * its du is BIT-identical to the un-split build — the same build with the
#     cap left at its default, which the kernel fits inside — at Float64 and
#     under ForwardDiff (the split is value-exact, order-preserving).
# The split has TWO transports, and this pins both:
#
#   * BY VALUE — each sub-function compiled on its own (a `_CGSubFn`)
#     and handed to the body in a tuple (behind one reference, `_CGFns`)
#     appended to `tabs`, called as `_cgfns.fns[k](...)` at a literal index.
#     Every build takes this one.
#   * inner `@noinline` definitions inside the generated body, called by name —
#     what `ESS_CODEGEN_SPLIT_TRANSPORT=definition` keeps on Julia >= 1.12
#     (an inner definition is an UNTYPED opaque closure before that: it boxes
#     per cell and segfaults when nested).
#
# Both run the SAME partitioned expression, so this pins that the split
# codegens and is bit-identical under EITHER transport -- there is no Julia on
# which an oversized body has to decline to the per-cell interpreter, which
# under `compiler=:native` would be a refusal.
using Test
using EarthSciAST
using ForwardDiff
using Serialization
include("testutils.jl")
const ESM = EarthSciAST

# A cell body with enough distinct arithmetic that a small fn-node cap must split
# it into several helper functions (a 2-D 9-point-ish combination over gathers).
function _bs_model(N)
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable; shape = ["i", "j"]))
    g(di, dj) = _idx(
        "u", _op(di < 0 ? "-" : "+", _v("i"), _i(abs(di) == 0 ? 0 : abs(di))),
        _op(dj < 0 ? "-" : "+", _v("j"), _i(abs(dj) == 0 ? 0 : abs(dj)))
    )
    # nonlinear so the tree is deep and not trivially foldable
    terms = ASTExpr[]
    for di in -1:1, dj in -1:1
        push!(terms, _op("*", g(di, dj), _op("+", g(di, dj), _op("*", _n(0.5), g(0, 0)))))
    end
    body = _op("+", terms...)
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

# Build at an explicit per-function node cap (a retained tuning threshold);
# `fncap = nothing` is the shipped cap, which this kernel fits inside, so that
# build is the un-split reference. `transport` forces the by-value transport.
# Returns RHS + the build's counts.
function _bs_build(model, ics; fncap = nothing, transport = nothing)
    return withenv(
        "ESS_CODEGEN_FN_NODE_CAP" => (fncap === nothing ? nothing : string(fncap)),
        "ESS_CODEGEN_SPLIT_TRANSPORT" => transport
    ) do
        f!, u0, p, _t, vm, rep = ESM.Internal.build(model; initial_conditions = ics)
        (f!, u0, p, rep.counts)
    end
end

_bs_du(f!, u, p, t) = (d = similar(u); fill!(d, 0.0); f!(d, u, p, t); d)
_bs_probe(n, k) = Float64[1.4 + 0.9 * sin(1.3i + 0.7k) * cos(0.31i * k) + 0.05i for i in 1:n]
_bs_same(a, b) = size(a) == size(b) && all(a .=== b)
# Compare the entire Jacobian while compiling a small dual-number kernel.
function _bs_jacobian(f!, u, p)
    rhs = uu -> _bs_du(f!, uu, p, 0.4)
    return ForwardDiff.jacobian(rhs, u, ForwardDiff.JacobianConfig(rhs, u, ForwardDiff.Chunk{2}()))
end

# Bytes one steady-state call of `f!` allocates (after a warm-up call).
function _bs_alloc(f!, u, p)
    du = zero(u)
    f!(du, u, p, 0.7)
    return @allocated f!(du, u, p, 0.7)
end
_decl(t) = sum(v for (k, v) in t if startswith(String(k), "codegen_decline"); init = 0)

@testset "intra-kernel body split" begin
    model = _bs_model(6)
    ics = Dict("M.u" => 1.0)

    # Reference: the shipped cap, which this kernel fits inside — so the split
    # is a no-op and the emission is one function per kernel.
    fr, u0, pr, rt = _bs_build(model, ics)
    @test get(rt, :codegen_kernel, 0) >= 1        # kernel codegens (not interpreter)
    @test _decl(rt) == 0                          # nothing declined

    # Forced split: a small fn-node cap makes the body exceed one function. It is
    # partitioned into sub-functions — and STILL codegens, on EVERY Julia. The
    # transport differs by version; whether the kernel compiles does not.
    fs, v0, ps, st = _bs_build(model, ics; fncap = 40)
    @test get(st, :codegen_kernel, 0) >= 1    # STILL codegen'd (split, not declined)
    @test _decl(st) == 0                      # the split never falls back to the interpreter
    # Its sub-functions are carried by value, however small the body.
    @test get(st, :cg_split_by_value, 0) >= 1

    @test u0 == v0

    # Bit-identical du across the split and the reference, Float64 + the AD axis.
    probes = map(1:5) do k
        u = k == 1 ? copy(u0) : _bs_probe(length(u0), k)
        [(u, t, _bs_du(fr, u, pr, t)) for t in (0.0, 0.7, 3.25)]
    end
    for group in probes, (u, t, want) in group
        @test _bs_same(_bs_du(fs, u, ps, t), want)
    end
    Js = _bs_jacobian(fs, u0, ps)
    Jr = _bs_jacobian(fr, u0, pr)
    @test _bs_same(Js, Jr)

    # The BY-VALUE transport, forced. On Julia < 1.12 this is the same build the
    # block above already made; on 1.12+ it is the one that would otherwise
    # never run here, which is the point — a transport a version cannot
    # exercise is the one that rots.
    fv, w0, pv, vt = _bs_build(model, ics; fncap = 40, transport = "value")
    @test get(vt, :codegen_kernel, 0) >= 1
    @test _decl(vt) == 0
    @test get(vt, :cg_split_by_value, 0) >= 1
    @test u0 == w0
    for group in probes, (u, t, want) in group
        @test _bs_same(_bs_du(fv, u, pv, t), want)
    end
    @test _bs_same(_bs_jacobian(fv, u0, pv), Jr)
    # …and allocation-free: each sub-function is called through its own
    # method, so no argument is boxed at the call (an RGF calling an RGF is
    # recursion to inference, and was called boxed, on every call).
    @test _bs_alloc(fv, copy(u0), pv) == 0
    T = ForwardDiff.Dual{Nothing, Float64, 2}
    @test _bs_alloc(fv, T.(u0), pv) == 0

    # The INNER-DEFINITION transport, forced, so the override is exercised.
    if ESM._cg_split_supported()
        fd, y0, pd, dt = _bs_build(model, ics; fncap = 40, transport = "definition")
        @test get(dt, :codegen_kernel, 0) >= 1
        @test _decl(dt) == 0
        @test get(dt, :cg_split_by_value, 0) == 0
        @test u0 == y0
        for group in probes, (u, t, want) in group
            @test _bs_same(_bs_du(fd, u, pd, t), want)
        end
        @test _bs_same(_bs_jacobian(fd, u0, pd), Jr)
    end
end

# A by-value sub-function from a bare definition, `function (params…,
# _cgfns) body end` — the form `_cg_split_transport` lifts.
_bs_def(params, body) = Expr(:function, Expr(:tuple, params..., :_cgfns), body)

# `x * k + 0.0625` as a sub-function definition, built inside a function so
# nothing at top level keeps the `Expr` alive.
_bs_lin(k) = _bs_def([:x], :(x * $k + 0.0625))

# Register `_bs_lin(k)` and return only what survives without the instance: its
# serialized bytes and its `ID`. Never called here, so no method instance for
# that `ID` exists yet.
function _bs_serialized(k)
    f = only(ESM._cg_subfns(Expr[_bs_lin(k)]))
    io = IOBuffer()
    Serialization.serialize(io, f)
    return take!(io), typeof(f).parameters[1]
end
_bs_deepcopied(k) = deepcopy(only(ESM._cg_subfns(Expr[_bs_lin(k)])))
_bs_registered_id(k) = typeof(only(ESM._cg_subfns(Expr[_bs_lin(k)]))).parameters[1]

@testset "by-value sub-function identity" begin
    # A literal's TYPE is part of a definition's content: `hash` equates these
    # literals, and each must still run its own body.
    lits = Any[1, 1.0, Int32(1), true]
    fs = ESM._cg_subfns(Expr[_bs_def([:x], :(typeof($l))) for l in lits])
    @test length(unique(typeof.(fs))) == length(lits)
    @test [f(0, fs) for f in fs] == Any[typeof(l) for l in lits]
    sq = ESM._cg_subfns(Expr[_bs_def([:x], :(x^2)), _bs_def([:x], :(x^2.0))])
    @test sq[1](3, sq) === 9
    @test sq[2](3, sq) === 9.0

    # The same content is the same sub-function (one compiled method).
    a = only(ESM._cg_subfns(Expr[_bs_def([:x], :(x + 0.25))]))
    b = only(ESM._cg_subfns(Expr[_bs_def([:x], :(x + 0.25))]))
    @test typeof(a) === typeof(b)
    @test a.def === b.def

    # Parameter and local names the generated method itself might use.
    nm = ESM._cg_subfns(Expr[_bs_def([:args, :N], :(ID = args + N; ID * 2))])
    @test nm[1](3, 4, nm) == 14

    # Serialized to another process: the instance carries its definition, and
    # deserializing registers it, so a call works with the original gone.
    bytes, id = _bs_serialized(3.0)
    GC.gc(true); GC.gc(true)
    @test ESM._cg_subfn_def(id) === nothing          # the original is collected
    g = Serialization.deserialize(IOBuffer(bytes))
    @test typeof(g).parameters[1] == id
    @test g(2.0, (g,)) === 6.0625

    # A deep copy outlives the original it was copied from.
    h = _bs_deepcopied(5.0)
    GC.gc(true); GC.gc(true)
    @test h(2.0, (h,)) === 10.0625

    # Dead entries leave the table at the next registration.
    dead = _bs_registered_id(7.0)
    GC.gc(true); GC.gc(true)
    ESM._cg_subfns(Expr[_bs_lin(11.0)])
    @test !haskey(@atomic(ESM._CG_SUBFN_TABLE.defs), dead)

    # The generator takes no lock: a fresh sub-function compiles and runs while
    # another task holds the registration lock.
    fresh = ESM._cg_subfns(Expr[_bs_lin(13.0)])
    held = Channel{Nothing}(1); release = Channel{Nothing}(1)
    holder = @async lock(ESM._CG_SUBFN_LOCK) do
        put!(held, nothing)
        take!(release)
    end
    take!(held)
    caller = @async fresh[1](1.0, fresh)
    ok = timedwait(() -> istaskdone(caller), 60.0)
    put!(release, nothing)
    wait(holder)
    @test ok === :ok
    @test fetch(caller) === 13.0625
end

@testset "split transport choice" begin
    withenv("ESS_CODEGEN_SPLIT_TRANSPORT" => nothing) do
        @test ESM._cg_carry_by_value()
    end
    withenv("ESS_CODEGEN_SPLIT_TRANSPORT" => "definition") do
        @test ESM._cg_carry_by_value() == !ESM._cg_split_supported()
    end

    # The rewrite to by-value form: every call of an inner definition — from
    # the body and from another definition — becomes `_cgfns.fns[k](…, _cgfns)`,
    # and the definitions leave the body.
    ex = :(
        function (du, u, p, t, tabs, _cgci, _cgnc)
            local _cggrp1 = tabs[1]
            @noinline function _cgh1(u, p, t, x)
                return x + 1.0
            end
            @noinline function _cgh2(u, p, t, x)
                return _cgh1(u, p, t, x) * 2.0
            end
            du[1] = _cgh2(u, p, t, u[1])
            return nothing
        end
    )
    withenv("ESS_CODEGEN_SPLIT_TRANSPORT" => "value") do
        ex2, fns = ESM._cg_split_transport(Base.remove_linenums!(ex), 1)
        @test length(fns) == 2
        @test fns[1].args[1] == Expr(:tuple, :u, :p, :t, :x, :_cgfns)
        txt = string(ex2)
        @test occursin("_cgfns = tabs[2]", txt)
        @test occursin("(_cgfns.fns[2])(u, p, t, u[1], _cgfns)", txt)
        @test !occursin("_cgh", txt)
        @test occursin("(_cgfns.fns[1])(u, p, t, x, _cgfns)", string(fns[2]))
        # A definition referenced other than by a call cannot be carried.
        bad = :(
            function (du, u, p, t, tabs, _cgci, _cgnc)
                @noinline function _cgh1(u, p, t)
                    return 1.0
                end
                f = _cgh1
                return nothing
            end
        )
        @test_throws ErrorException ESM._cg_split_transport(bad, 0)
    end
    # Nothing to carry: the function comes back unchanged.
    plain = :(
        function (du, u, p, t, tabs, _cgci, _cgnc)
            return nothing
        end
    )
    @test ESM._cg_split_transport(plain, 0) === (plain, nothing)
end

# A sub-function that calls many others passes the sub-function tuple at each
# call. Passed by value, a tuple of `_CGSubFn`s (each holds its definition)
# takes one GC root per entry at every such call: calls × entries words of
# stack in one frame, which overflowed the stack on a reverse-sweep product
# document (2,965 calls over 2,978 sub-functions). Behind one reference
# (`_CGFns`) the frame stays small whatever the counts.
@testset "by-value calls pass the sub-function tuple by reference" begin
    n = 300
    helpers = Any[
        :(
            @noinline function $(Symbol(:_cgh, k))(u, p, t, x)
                return x + $(Float64(k))
            end
        ) for k in 1:n
    ]
    chain = Any[:(x = $(Symbol(:_cgh, k))(u, p, t, x)) for k in 1:n]
    top = :(
        @noinline function _cgh0(u, p, t, x)
            $(chain...)
            return x
        end
    )
    ex = :(
        function (du, u, p, t, tabs, _cgci, _cgnc)
            local _cggrp1 = tabs[1]
            $(helpers...)
            $top
            du[1] = _cgh0(u, p, t, u[1])
            return nothing
        end
    )
    withenv("ESS_CODEGEN_SPLIT_TRANSPORT" => "value") do
        ex2, fns = ESM._cg_split_transport(Base.remove_linenums!(ex), 1)
        tabs = ESM._cg_pack_fns((Float64[],), fns)
        f = eval(ex2)
        du = [0.0]
        u = [0.5]
        # Compile on the main stack, then run on a stack the by-value frame
        # (300 × 301 words, about 720 KB) does not fit in.
        Base.invokelatest(f, du, u, nothing, 0.0, tabs, 1, 1)
        @test du[1] == 0.5 + sum(Float64, 1:n)
        du[1] = 0.0
        t = Task(() -> Base.invokelatest(f, du, u, nothing, 0.0, tabs, 1, 1), 512 * 1024)
        schedule(t)
        @test (wait(t); true)
        @test du[1] == 0.5 + sum(Float64, 1:n)
        @test !(tabs[end] isa Tuple)
    end
end

# The partition itself, on emitted shapes it used to leave whole. A long fold
# (`_cg_foldl` past `_CG_FOLD_NEST_MAX` terms) is a `let` of statements, and a
# reduction a `local` accumulator and a `for` loop: the statements stay, the
# values they use move into helpers, and the helpers' arguments past
# `_CG_SPILL_MAX_PARAMS` names ride one tuple. Each split expression, run with
# its helpers, gives the bits the whole one gives.
@testset "partition: values inside scope nodes" begin
    run(ex, helpers) = begin
        m = Module()
        foreach(h -> Core.eval(m, h), helpers)
        Core.eval(
            m, :(
                let u = nothing, p = nothing, t = 0.0, _cgx = 0.3
                    $ex
                end
            )
        )
    end
    term(k) = :(sin(_cgx * $k) * cos(_cgx + $k) + $k * _cgx^2 - exp(-_cgx / $k))
    cap = 400

    # A long fold: each run of terms is one statement's value.
    ctx = ESM._CGFunction(typemax(Int))
    fold = ESM._cg_foldl(ctx, :+, Any[term(k) for k in 1:300])
    @test fold.head === :let
    want = run(fold, Any[])
    out, sz = ESM._cg_partition!(ctx, deepcopy(fold), cap)
    @test sz <= cap
    @test !isempty(ctx.helpers)
    @test all(h -> ESM._cg_expr_size(h) <= 2cap, ctx.helpers)
    @test run(out, ctx.helpers) === want

    # Each run fits alone. The later run spills as a whole, with the inner
    # fold's local accumulator and a read of the outer accumulator.
    ctx = ESM._CGFunction(typemax(Int))
    n = ESM._CG_FOLD_NEST_MAX
    inner = ESM._cg_foldl(ctx, :max, Any[1:(n + 1)...])
    nested = ESM._cg_foldl(ctx, :+, Any[fill(:_cgx, n)..., inner])
    out, sz = ESM._cg_partition!(ctx, deepcopy(nested), 300)
    @test sz <= 300
    @test length(ctx.helpers) == 1
    @test run(out, ctx.helpers) === run(nested, Any[])

    # A reduction: the loop body's value moves, the accumulation stays.
    body = Expr(:call, :+, Any[:($(term(k)) * _cgk) for k in 1:40]...)
    red = :(
        1.0 + begin
            local _cgr = 0.0
            for _cgk in 1:5
                _cgr = _cgr + $body
            end
            _cgr
        end
    )
    want = run(red, Any[])
    ctx = ESM._CGFunction(typemax(Int))
    out, sz = ESM._cg_partition!(ctx, deepcopy(red), cap)
    @test sz <= cap
    @test run(out, ctx.helpers) === want

    # A block that assigns a name it does not declare stays where it is.
    @test !ESM._cg_self_contained(
        :(
            begin
                _cgr = _cgr + 1.0
            end
        )
    )
    @test ESM._cg_self_contained(
        :(
            let
                local _cgr = 0.0
                _cgr = _cgr + 1.0
            end
        )
    )
    @test !ESM._cg_self_contained(
        :(
            begin
                du[1] = 2.0
            end
        )
    )

    # Many names read from the cell: one tuple argument.
    many = Expr(:call, :+, Any[:(sin($(Symbol("_cgv", k))) * $k) for k in 1:200]...)
    ctx = ESM._CGFunction(typemax(Int))
    call = ESM._cg_spill!(ctx, many)
    @test length(call.args) == 1 + 4
    @test call.args[end] isa Expr && call.args[end].head === :tuple
    # in runs of `_CG_TUPLE_RUN`, so no argument list is tens of thousands long
    @test length(call.args[end].args) == cld(200, ESM._CG_TUPLE_RUN)
    m = Module()
    foreach(h -> Core.eval(m, h), ctx.helpers)
    vals = [0.01k for k in 1:200]
    bind = Expr(:block, Any[:($(Symbol("_cgv", k)) = $(vals[k])) for k in 1:200]...)
    got = Core.eval(
        m, :(
            let u = nothing, p = nothing, t = 0.0
                $bind
                $call
            end
        )
    )
    @test got === Core.eval(
        Module(), :(
            let
                $bind
                $many
            end
        )
    )
end

# A cell past `_CG_TBL_INLINE_MAX` slot-table reads reads through
# `_cg_slot_read`: the inline form's three cases — a table, a run, a table
# with ghosts (slot 0 ⇒ the ghost literal 0.0).
@testset "slot-table read as one call" begin
    v = [10.0, 20.0, 30.0]
    tb = [3, 0, 1]
    @test ESM._cg_slot_read(v, tb, -2, 1) === 30.0
    @test ESM._cg_slot_read(v, tb, 1, 1) === 20.0
    @test ESM._cg_slot_read(v, tb, -1, 2) === 0.0
    @test ESM._cg_slot_read(v, tb, -1, 3) === 10.0
    @test ESM._cg_ghost_slot_read(v, tb, 2) === 0.0
    @test ESM._cg_ghost_slot_read(v, tb, 3) === 10.0
end

# Geometry locals (`_cg_geo!`) read their tab without a bounds check, even
# where the statement sits outside every `@inbounds`, as a scalar program's
# hoisted geometry does. A check per local is a branch per local, and LLVM's
# loop-invariant code motion walks the resulting chain of blocks recursively:
# tens of thousands of them overflowed an 8 MiB stack while compiling.
@testset "geometry locals compile without bounds checks" begin
    probe = raw"""
    using Test, EarthSciAST
    using InteractiveUtils: code_llvm
    const ESM = EarthSciAST

    n = 200
    ctx = ESM._CGFunction(typemax(Int))
    syms = [ESM._cg_geo!(ctx, 1000 + k) for k in 1:n]
    acc = Any[:(local _cgs = 0)]
    append!(acc, Any[:(_cgs += $s) for s in syms])
    loop = :(
        for _cgi in eachindex(du)
            du[_cgi] = _cgs + u[_cgi]
        end
    )
    f, fns = ESM._cg_finish(ctx, (:du, :u, :p, :t, :tabs), ctx.nest.sink..., acc..., loop)
    tabs = ESM._cg_tabpack(ctx, fns)
    du = zeros(3)
    u = [1.0, 2.0, 3.0]
    f(du, u, Float64[], 0.0, tabs)
    @test du == sum(1000 .+ (1:n)) .+ u
    T = Tuple{typeof(f), typeof(du), typeof(u), Vector{Float64}, Float64, typeof(tabs)}
    ir = sprint(
        io -> code_llvm(io, ESM.RuntimeGeneratedFunctions.generated_callfunc, T; debuginfo = :none)
    )
    # Unannotated reads each emit a bounds error call (ijl_bounds_error_* on LTS).
    @test count(r"throw_boundserror|ijl_bounds_error", ir) < 10
    """
    if Base.JLOptions().check_bounds == 0
        include_string(Module(), probe)
    else
        # Pkg.test on Julia LTS forces bounds checks, including inside @inbounds.
        # The changed bounds mode requires different package images. Load the
        # sources for this small probe to avoid rerunning the precompile workloads.
        cmd = `$(Base.julia_cmd()) --startup-file=no --project=$(Base.active_project()) --check-bounds=auto --compiled-modules=no --compile=min -e $probe`
        @test success(pipeline(cmd; stdout, stderr))
    end
end

@testset "row fission canonicalizes geometry locals" begin
    ni, nj = 6, 12
    i, j = _v("i"), _v("j")
    at(i, j) = _idx("u", i, j)
    face = _op("-", at(_op("+", i, _i(1)), j), at(i, j))
    interior = _op("-", at(i, j), at(_op("-", i, _i(1)), j))
    # The two segments use distinct geometry locals for the same row offsets.
    # Eight shared state reads make the common expression eligible for fission.
    cross = _op(
        "+",
        (at(i, _op("-", j, _i(d))) for d in 1:4)...,
        (at(i, _op("+", j, _i(d))) for d in 1:4)...
    )
    stencil = _op(
        "makearray"; regions = [[[1, 1], [1, nj]], [[2, ni], [1, nj]]],
        values = ASTExpr[_op("+", face, cross), _op("+", interior, cross)]
    )
    faq(body) = _op(
        "faq"; output_idx = Any["i", "j"], expr_body = body,
        ranges = Dict("i" => [1, ni], "j" => [1, nj])
    )
    vars = Dict("u" => ESM.ModelVariable(ESM.UnknownVariable; shape = ["i", "j"]))
    model = ESM.Model(vars, [ESM.Equation(faq(_Didx("u", i, j)), faq(_op("index", stencil, i, j)))])
    ics = Dict("M.u" => 1.0)
    f!, u0, p, _, _, rep = ESM.Internal.build(model; initial_conditions = ics, compiler = :native)
    @test get(rep.counts, :cg_row_fission, 0) >= 1
    ref!, _, q, _, _, _ = ESM.Internal.build(model; initial_conditions = ics, compiler = :interpreter)
    u = [sin(k) for k in eachindex(u0)]
    @test bitsame(rhs_du(f!, u, p, 0.0), rhs_du(ref!, u, q, 0.0))
end

# A cell whose common subexpressions together pass the cap (each alone fits)
# runs them in groups, each a helper returning what the rest of the cell reads
# (`_cg_chunk_recipes!`); the cell's value is bit-identical.
@testset "common subexpressions in groups" begin
    run(stmts, val, helpers) = begin
        m = Module()
        foreach(h -> Core.eval(m, h), helpers)
        Core.eval(
            m, :(
                let u = nothing, p = nothing, t = 0.0, _cgx = 0.3
                    $(Expr(:block, stmts..., val))
                end
            )
        )
    end
    # 200 subexpressions, each reading the one before and one far back.
    stmts = Any[:(local _cgq1 = sin(_cgx) + 1.5)]
    for k in 2:200
        prev, far = Symbol("_cgq", k - 1), Symbol("_cgq", max(1, k - 37))
        push!(stmts, :(local $(Symbol("_cgq", k)) = $prev * 0.99 + cos($far * $k) / $k))
    end
    val = :(_cgq200 + _cgq3 - _cgq101)
    want = run(stmts, val, Any[])
    withenv("ESS_CODEGEN_FN_NODE_CAP" => "400") do
        ctx = ESM._CGFunction(typemax(Int))
        out = ESM._cg_chunk_recipes!(ctx, copy(stmts), 0, val)
        @test length(ctx.helpers) >= 4
        @test ESM._cg_expr_size(Expr(:block, out...)) < ESM._cg_expr_size(Expr(:block, stmts...))
        @test run(out, val, ctx.helpers) === want
        # Under the cap nothing moves.
        ctx2 = ESM._CGFunction(typemax(Int))
        @test ESM._cg_chunk_recipes!(ctx2, stmts[1:5], 0, val) == stmts[1:5]
        @test isempty(ctx2.helpers)
    end
    # The run guard over many tables is one call that tests the same integers.
    geo = [3, 0, -1, 5, 2]
    @test ESM._cg_all_runs(geo, [1, 2, 4, 5])
    @test !ESM._cg_all_runs(geo, [1, 3])
end

# Two documents that share an equation share its compiled loop nest: the nest
# is a function identified by its content, whatever else its section holds and
# wherever its tables and geometry sit there.
@testset "a loop nest is one function in every section that holds it" begin
    # The value of an assignment is read, not bound: a nest that stores an
    # invariant of its section takes it as an argument.
    @test ESM._cg_collect_bound!(
        Set{Symbol}(), :(
            for i in 1:n
                local o = i; du[o] = v
            end
        )
    ) == Set([:i, :o])
    @test ESM._cg_collect_bound!(
        Set{Symbol}(), :(
            try
                f()
            catch err
                g(err, v)
            end
        )
    ) == Set([:err])
    ids() = Set(k for (k, w) in ESM._CG_SUBFN_TABLE.defs if w.value !== nothing)
    # `u` as in `_bs_model`, and before it an equation of its own shape for `a`.
    function two(N)
        m = _bs_model(N)
        vars = merge(m.variables, Dict("a" => ESM.ModelVariable(ESM.UnknownVariable; shape = ["i"])))
        faq(e) = ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any["i"], expr_body = e, ranges = Dict("i" => [1, N])
        )
        a(k) = _idx("a", _op("+", _v("i"), _i(k)))
        s = _op("+", (_op("*", a(k % 2), _op("+", a(0), _op("*", _n(0.25 * k), a(1)))) for k in 1:9)...)
        eq = ESM.Equation(faq(_Didx("a", _v("i"))), faq(s))
        return ESM.Model(vars, ESM.Equation[eq; m.equations])
    end
    before = ids()
    f1, u1, p1, t1 = _bs_build(_bs_model(6), Dict("M.u" => 1.0))
    one = setdiff(ids(), before)
    @test 1 <= get(t1, :cg_shared_nest, 0) <= get(t1, :codegen_kernel, 0)
    f2, u2, p2, t2 = _bs_build(two(6), Dict("M.u" => 1.0, "M.a" => 1.0))
    @test get(t2, :cg_shared_nest, 0) > get(t1, :cg_shared_nest, 0)
    # The second build defines `a`'s nests and none of `u`'s again.
    @test 1 <= length(setdiff(ids(), before, one)) <= t2[:cg_shared_nest] - t1[:cg_shared_nest]
    # Another grid size is the same code too.
    known = ids()
    f3, _, _, t3 = _bs_build(_bs_model(9), Dict("M.u" => 1.0))
    @test t3[:cg_shared_nest] == t1[:cg_shared_nest]
    @test isempty(setdiff(ids(), known))
    # Making an instance compiles nothing for its type, which is a digest: no
    # collection of instances is typed by what it holds.
    compiled = [Base.unwrap_unionall(x.specTypes) for m in methods(Base.collect_to_with_first!) for x in Base.specializations(m)]
    @test !any(c -> any(T -> T isa Type && T <: ESM._CGSubFnH, c.parameters), compiled)
    GC.@preserve f1 f2 f3 begin
        # The interpreter is independent of nest extraction on every Julia version.
        fd, _, pd, _, _, report = ESM.Internal.build(
            two(6); initial_conditions = Dict("M.u" => 1.0, "M.a" => 1.0), compiler = :interpreter
        )
        @test get(report.counts, :cg_shared_nest, 0) == 0
        for k in 1:3
            u = _bs_probe(length(u2), k)
            @test _bs_same(_bs_du(f2, u, p2, 0.7), _bs_du(fd, u, pd, 0.7))
        end
        @test _bs_same(_bs_jacobian(f2, u2, p2), _bs_jacobian(fd, u2, pd))
        @test _bs_alloc(f2, copy(u2), p2) == 0
    end
end

@testset "packing embedded callees reuses their registration" begin
    ex = :(
        function (x, tabs)
            @noinline function _cghtc1(x)
                return x + 1
            end
            @noinline function _cghtc2(x)
                return x + 2
            end
            return _cghtc1(x) + _cghtc2(x)
        end
    )
    _, fns = ESM._cg_split_transport(Base.remove_linenums!(ex), 0; by_value = true)
    snapshot = ESM._CG_SUBFN_TABLE.defs
    tabs = ESM._cg_pack_fns((), fns)
    @test ESM._CG_SUBFN_TABLE.defs === snapshot
    @test length(only(tabs).fns) == 2
end
