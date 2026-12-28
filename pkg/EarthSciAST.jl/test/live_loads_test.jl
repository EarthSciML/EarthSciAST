# Live input arrays read as slots of the extended vector where that lets kernels
# merge (src/tree_walk/live_loads.jl).
#
# N tracers share one stencil equation. Each has an upstream boundary array and a
# source of its own, both live inputs, and near the edge an operand of the
# stencil is the boundary array in one cell and the tracer in the next. What must
# hold:
#   1. GROWTH — the kernels the build emits, and the size of their code, do not
#      grow with N. (Counted, never timed.)
#   2. IDENTITY — the values are the interpreter's, bit for bit. Live reads
#      retain their scalar type when differentiating.
#   3. LIVENESS — a write to an input is seen at the next call, announced or not,
#      and a program workspace reads the forcing set it is handed.
using Test
include("dual_helpers.jl")
using EarthSciAST
const LLA = EarthSciAST

const _LL_NX = 9

function _ll_doc(ntr::Int; observed::Bool = false)
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "x")), "expr" => e
    )
    vars = Dict{String, Any}("k" => Dict("type" => "parameter", "default" => 0.3))
    eqs = Any[]
    for n in 1:ntr
        q, w, s = "q$n", "w$n", "s$n"
        vars[q] = Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0)
        vars[w] = Dict("type" => "parameter", "shape" => ["b"])
        vars[s] = Dict("type" => "parameter", "shape" => ["x"])
        up(d) = jop(
            "ifelse", jop(">", "i", d), jidx(q, jop("-", "i", d)),
            jidx(w, jop("min", jop("+", "i", 2 - d), 2))
        )
        flux = jop("+", jop("*", 0.75, up(1)), jop("*", 0.25, up(2)))
        source = s
        if observed
            source = "tot$n"
            vars[source] = Dict("type" => "unknown", "shape" => ["x"])
            push!(eqs, Dict("lhs" => source, "rhs" => faq(jop("*", 2.0, jidx(q, "i"), jidx(s, "i")))))
        end
        push!(
            eqs, Dict(
                "lhs" => faq(Dict("op" => "D", "args" => Any[jidx(q, "i")], "wrt" => "t")),
                "rhs" => faq(
                    jop(
                        "+", jop("*", "k", jop("-", flux, jidx(q, "i"))),
                        jop("*", jidx(source, "i"), jop("exp", jop("*", -1, jidx(q, "i"))))
                    )
                )
            )
        )
    end
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "live_loads"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => _LL_NX),
            "b" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict("M" => Dict("variables" => vars, "equations" => eqs))
    )
end

_ll_arrays(ntr) = Dict{String, Any}(
    p for n in 1:ntr for p in (
            "M.w$n" => [0.1n + 0.7, 1.3 - 0.05n],
            "M.s$n" => [sin(i + 10n) for i in 1:_LL_NX],
        )
)
_ll_problem(ntr, pa; kw...) = esm_problem(
    _ll_doc(ntr; get(kw, :doc, (;))...), (0.0, 1.0);
    param_arrays = pa, (k => v for (k, v) in kw if k !== :doc)...
)
_ll_u(prob) = [0.5 + 0.25 * cos(3.0 * i) for i in eachindex(prob.u0)]
_ll_du(prob, u, p = prob.p, t = 0.25) = (
    T = promote_type(eltype(u), (typeof(x) for x in values(p))...);
    du = zeros(T, length(u)); prob.f!(du, u, p, t); du
)
_ll_stats(prob) = prob.build.products.stats
# The nodes of the emitted kernels' trees, each shared node once.
function _ll_nodes(prob)
    seen = Base.IdSet{Any}()
    walk(n) = n in seen || (push!(seen, n); foreach(walk, n.children))
    for K in prob.build.products.kernels
        walk(K.spine)
        foreach(walk, K.cse.recipes)
        foreach(walk, K.cse.inv_recipes)
    end
    return length(seen)
end

@testset "live inputs read as slots" begin
    @testset "the emitted kernels do not grow with the number of inputs" begin
        for doc in ((;), (; observed = true))
            counts = map((3, 6, 12)) do ntr
                prob = _ll_problem(ntr, _ll_arrays(ntr); doc)
                (_ll_stats(prob).n_acc_kernels, _ll_nodes(prob))
            end
            @test allequal(counts)
        end
        prob = _ll_problem(6, _ll_arrays(6))
        @test _ll_stats(prob).n_live_loads == 12
        # What the merge does without it: at least one kernel per tracer.
        off = _ll_problem(6, _ll_arrays(6); passes = (; class_merge = false))
        @test _ll_stats(off).n_live_loads == 0
        @test _ll_stats(off).n_acc_kernels >= 6 > _ll_stats(prob).n_acc_kernels
    end

    @testset "values, derivatives and writes: $doc, program_build = $pb" for
        doc in ((;), (; observed = true)), pb in (false, true)

        ntr = 5
        pa, pi_ = _ll_arrays(ntr), _ll_arrays(ntr)
        prob = _ll_problem(ntr, pa; doc, program_build = pb)
        ref = _ll_problem(ntr, pi_; doc, compiler = :interpreter)
        @test _ll_stats(prob).n_live_loads > 0
        @test _ll_stats(ref).n_live_loads == 0
        u = _ll_u(prob)
        @test isequal(_ll_du(prob, u), _ll_du(ref, u))
        # A write nobody announces, seen at the same `t`.
        for d in (pa, pi_)
            d["M.w3"][2] = -4.5
            d["M.s2"] .*= 1.5
        end
        @test isequal(_ll_du(prob, u), _ll_du(ref, u))
        for pr in (prob, ref)
            LLA.notify_forcing_refresh!(pr)
        end
        @test isequal(_ll_du(prob, u), _ll_du(ref, u))
        jac(pr) = dual_jacobian(x -> _ll_du(pr, x), u)
        @test jac(prob) == jac(ref)
        dk(pr) = dual_derivative(x -> _ll_du(pr, u, merge(pr.p, NamedTuple{keys(pr.p)}((x,)))), 0.3)
        @test dk(prob) == dk(ref)
        f!, p, du = prob.f!, prob.p, similar(u)
        f!(du, u, p, 0.25)
        alloc(f!, du, u, p) = @allocated f!(du, u, p, 0.25)
        alloc(f!, du, u, p)
        @test alloc(f!, du, u, p) == 0
    end

    @testset "a workspace reads the forcing set it is handed" begin
        ntr = 4
        native, interp = map((:native, :interpreter)) do compiler
            prob = _ll_problem(ntr, _ll_arrays(ntr); compiler)
            prog = rhs_program(prob)
            ws, ws2 = rhs_workspace(prog), rhs_workspace(prog)
            u = _ll_u(prob)
            a = default_forcing_set(prog)
            k = findfirst(x -> x.name == "M.w2", forcing_slots(prog))
            b = replace_forcing(a, k, [9.0, -9.0])
            run(ws, fs) = (du = similar(u); rhs!(du, prog, ws, u, Float64[], parameter_vector(prog), 0.0, fs); du)
            [run(ws, a), run(ws, b), run(ws2, b), run(ws, a), run(ws2, a)]
        end
        @test isequal(native, interp)
        @test isequal(native[1], native[4]) && isequal(native[2], native[3])
        @test !isequal(native[1], native[2])
    end

    @testset "sparse reads pack only the diagonal entries" begin
        doc = _ll_doc(2)
        model = doc["models"]["M"]
        pa = _ll_arrays(2)
        for n in 1:2
            model["variables"]["s$n"]["shape"] = ["x", "x"]
            pa["M.s$n"] = [Float64(i + j + n) for i in 1:_LL_NX, j in 1:_LL_NX]
            model["equations"][n]["rhs"]["expr"] = jop("*", jidx("s$n", "i", "i"), jidx("q$n", "i"))
        end
        prob = esm_problem(doc, (0.0, 1.0); param_arrays = pa)
        ref = esm_problem(doc, (0.0, 1.0); param_arrays = pa, compiler = :interpreter)
        @test prob.f!.observed.loads.n == 2 * _LL_NX
        @test isequal(_ll_du(prob, prob.u0), _ll_du(ref, prob.u0))
        pa["M.s2"][2, 2] += 1
        @test isequal(_ll_du(prob, prob.u0), _ll_du(ref, prob.u0))
    end

    @testset "Jacobian at a zero live value" begin
        doc = _ll_doc(2)
        for (n, eq) in enumerate(doc["models"]["M"]["equations"])
            eq["rhs"]["expr"] = jop("*", jop("sqrt", jidx("s$n", "i")), jidx("q$n", "i"))
        end
        pa = _ll_arrays(2)
        pa["M.s1"] .= 4.0
        pa["M.s2"] .= 9.0
        pa["M.s2"][2] = 0.0
        prob = esm_problem(doc, (0.0, 1.0); param_arrays = pa)
        ref = esm_problem(doc, (0.0, 1.0); param_arrays = pa, compiler = :interpreter)
        @test _ll_stats(prob).n_live_loads == 2
        jac(pr) = dual_jacobian(u -> _ll_du(pr, u), pr.u0)
        @test jac(prob) == jac(ref)
    end

    @testset "runtime array parameter writes are visible" begin
        doc = _ll_doc(2)
        for (name, value) in _ll_arrays(2)
            doc["models"]["M"]["variables"][split(name, '.')[2]]["default"] = value
        end
        for program_build in (false, true)
            prob = esm_problem(doc, (0.0, 1.0); runtime_array_parameters = true, program_build)
            @test _ll_stats(prob).n_live_loads > 0
            before = _ll_du(prob, prob.u0)
            forcing_buffers(prob)[Symbol("M.s2")][2] += 1
            @test _ll_du(prob, prob.u0, prob.p, 0.5) != before
        end
    end

    @testset "fixed live reads keep invariant math hoisted" begin
        doc = _ll_doc(2)
        for (n, eq) in enumerate(doc["models"]["M"]["equations"])
            eq["rhs"]["expr"] = jop("*", jop("exp", jidx("w$n", 1)), jidx("q$n", "i"))
        end
        prob = esm_problem(doc, (0.0, 1.0); param_arrays = _ll_arrays(2))
        @test _ll_stats(prob).n_live_loads == 0
        @test _ll_stats(prob).n_acc_inv_slots == 2
    end

    @testset "scalar parameter changes reuse the announced load" begin
        pa, pa_ref = _ll_arrays(2), _ll_arrays(2)
        prob = _ll_problem(2, pa)
        ref = _ll_problem(2, pa_ref; compiler = :interpreter)
        LLA._declare_announced!(prob)
        @test _ll_stats(prob).n_live_loads > 0
        @test isequal(_ll_du(prob, prob.u0), _ll_du(ref, prob.u0))
        # Delay the announcement to detect an unexpected copy after changing p.
        pa["M.s2"][2] += 1
        p2 = (; var"M.k" = 0.4)
        @test isequal(_ll_du(prob, prob.u0, p2), _ll_du(ref, prob.u0, p2))
        pa_ref["M.s2"][2] += 1
        LLA.notify_forcing_refresh!(prob)
        @test isequal(_ll_du(prob, prob.u0, p2), _ll_du(ref, prob.u0, p2))
    end

    @testset "live loads feed a merged observed fill" begin
        pa = _ll_arrays(2)
        prob = _ll_problem(2, pa; doc = (; observed = true))
        @test _ll_stats(prob).n_mat_array_obs == 2
        @test only(prob.f!.observed.levels).kernels.n_emitted == 1
        u = prob.u0
        before = _ll_du(prob, u)
        slot = prob.var_map["M.q2[2]"]
        pa["M.s2"][2] += 1
        after = _ll_du(prob, u)
        @test findall(!iszero, after - before) == [slot]
        @test after[slot] - before[slot] ≈ 2 * u[slot] * exp(-u[slot])
    end

    @testset "an index outside the input is 0 (esm-spec §4.3.3)" begin
        doc = _ll_doc(4)
        doc["models"]["M"]["equations"][2]["rhs"]["expr"] =
            jop("*", jidx("s2", jop("+", "i", 1)), jidx("q2", "i"))
        pa = _ll_arrays(4)
        prob = esm_problem(doc, (0.0, 1.0); param_arrays = pa)
        u = _ll_u(prob)
        du = _ll_du(prob, u)
        for i in 1:_LL_NX
            slot = prob.var_map["M.q2[$i]"]
            @test du[slot] == (i < _LL_NX ? pa["M.s2"][i + 1] : 0.0) * u[slot]
        end
    end
end
