# Named, switchable optimization passes (esm-libraries-spec §2.5.14,
# src/passes.jl).
#
# Pinned here:
#   * the registry: names unique, document passes first, every backend pass
#     changes nothing and names the backends it exists for;
#   * the switches: an unknown name or a malformed text is refused, never
#     ignored; `pushdown_rewrite = true` with the pass named off is refused;
#   * every backend pass of the native compiler can be switched off, and the
#     build then gives the bit-identical right-hand side (against the default
#     build and the interpreter), and the report says the pass did not run;
#   * the report names, per pass, its level, the backend it ran for and how
#     often it fired; a range-restricted program of the Problem is built under
#     the Problem's switches;
#   * every program built from a Problem (`rhs_program`, `select`, `restrict`,
#     `lanes`, `cell_program`) builds under the Problem's switches and reports
#     its own pass records (`pass_records`): a pass off at the Problem did not
#     run for any of them, and each evaluates to the bits of the default build;
#   * `pass_switches` checks switches without building;
#   * no source file takes the default plan of a computed compiler, which would
#     build without the Problem's switches (`_problem_plan`).
# The pass `taken_branch` has a test file of its own (taken_branch_test.jl).

using Test
using EarthSciAST
include("testutils.jl")

const _OP = EarthSciAST

_op_faq1(i, n, body) = Dict{String, Any}(
    "op" => "faq", "output_idx" => Any[i], "args" => Any[],
    "ranges" => Dict(i => Any[1, n]), "expr" => body
)
_op_eq(v, n, rhs) = Dict(
    "lhs" => _op_faq1("i", n, jD(jidx(v, "i"))),
    "rhs" => _op_faq1("i", n, rhs)
)

# A model on which every native backend pass has something to do:
#   * `q[i]` sums an indicator over a constant axis (count_fold);
#   * the bands `c1…c4` have one structure over different states, so their
#     kernels merge into one class (class_merge), and each reads the same rate
#     `exp(cos(0.1·t)·0.25)` (interning; a time-only value, time_cadence_tier)
#     and the same constant `exp(0.3)` (cadence_tiers);
#   * the band `d` has a structure of its own reading the same rate, so the
#     rate is a value two kernels compute alike (cross_kernel_sharing);
#   * the indicator of `q[i]`, emitted as the conditional it is written as
#     when `count_fold` is off, evaluates only its taken operand
#     (taken_branch).
function _op_doc(; n = 12, nb = 4)
    axis = jconst([(k - 3) / 2 for k in 1:n])
    rate() = jop("exp", jop("*", jop("cos", jop("*", 0.1, "t")), 0.25))
    konst() = jop("exp", 0.3)
    vars = Dict{String, Any}(
        "q" => Dict("type" => "unknown", "shape" => Any["i"]),
        "d" => Dict("type" => "unknown", "shape" => Any["i"]),
    )
    cnt = Dict{String, Any}(
        "op" => "faq", "output_idx" => Any[], "reduce" => "+", "args" => Any[],
        "ranges" => Dict("k" => Any[1, n]),
        "expr" => jop("ifelse", jop("<=", jidx(axis, "k"), jidx("q", "i")), 1, 0)
    )
    eqs = Any[_op_eq("q", n, cnt)]
    for b in 1:nb
        vars["c$b"] = Dict("type" => "unknown", "shape" => Any["i"])
        push!(eqs, _op_eq("c$b", n, jop("*", rate(), konst(), jidx("c$b", "i"))))
    end
    push!(eqs, _op_eq("d", n, jop("+", jop("*", rate(), jidx("d", "i")), jidx("d", "i"), jidx("d", "i"))))
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "optimization_passes"),
        "models" => Dict("M" => Dict{String, Any}("variables" => vars, "equations" => eqs))
    )
    u0 = Dict{String, Any}()
    for i in 1:n
        u0["M.q[$i]"] = (i - 5) / 3
        u0["M.d[$i]"] = 0.5 + 0.01i
        for b in 1:nb
            u0["M.c$b[$i]"] = 0.1b + 0.01i
        end
    end
    return doc, u0
end

# `du` keyed by variable name, at two times.
function _op_du(prob)
    out = Dict{String, Float64}()
    for t in (0.0, 3.7)
        du = zeros(Float64, length(prob.u0))
        prob.f!(du, prob.u0, prob.p, t)
        for (k, v) in prob.var_map
            out["$k@$t"] = du[v]
        end
    end
    return out
end
_op_same(a, b) = keys(a) == keys(b) && all(a[k] === b[k] for k in keys(a))

_op_record(prob, name) = only(r for r in compiler_report(prob).passes if r.name == name)

const _OP_BACKEND = [p.name for p in optimization_passes() if p.level === :backend]

@testset "optimization passes (§2.5.14)" begin
    @testset "the registry" begin
        ps = optimization_passes()
        names = [p.name for p in ps]
        @test allunique(names)
        levels = [p.level for p in ps]
        @test issorted(levels; by = l -> l === :document ? 0 : 1)
        @test "projection_pushdown" in names
        for p in ps
            @test p.level in (:document, :backend)
            if p.level === :backend
                @test p.may_change === :nothing
                @test !isempty(p.backends)
                @test all(b -> b in (:native, :xla), p.backends)
            else
                @test isempty(p.backends)
            end
        end
        @test only(p for p in ps if p.name == "projection_pushdown").default_on === false
        # The document passes, in the specified order.
        @test [p.name for p in ps if p.level === :document] ==
            ["projection_pushdown", "power_lowering", "simplification"]
        simp = only(p for p in ps if p.name == "simplification")
        @test simp.default_on && simp.may_change === :nan_payload
        # Evaluating only the taken operand of a conditional is a pass of the
        # in-place kernels alone: the out-of-place form always selects.
        @test only(p for p in ps if p.name == "taken_branch").backends == (:native,)
    end

    doc, u0 = _op_doc()
    span = (0.0, 1.0)

    @testset "switches are validated" begin
        err = try
            esm_problem(doc, span; u0 = u0, passes = Dict("no_such_pass" => false))
            nothing
        catch e
            e
        end
        @test err isa SimulateError && occursin("no_such_pass", sprint(showerror, err))
        @test_throws SimulateError esm_problem(doc, span; u0 = u0, passes = "count_fold=maybe")
        @test_throws SimulateError esm_problem(doc, span; u0 = u0, passes = "count_fold")
        @test_throws SimulateError esm_problem(
            doc, span; u0 = u0, pushdown_rewrite = true,
            passes = (; projection_pushdown = false)
        )
    end

    ref = esm_problem(doc, span; u0 = u0, compiler = :interpreter)
    # The interpreter runs the document passes and no backend pass.
    @test [r.name for r in compiler_report(ref).passes] ==
        ["projection_pushdown", "power_lowering", "simplification"]
    base = esm_problem(doc, span; u0 = u0)
    dref, dbase = _op_du(ref), _op_du(base)
    @test _op_same(dbase, dref)

    @testset "the default build reports every pass" begin
        rep = compiler_report(base)
        @test [r.name for r in rep.passes] ==
            ["projection_pushdown"; "power_lowering"; "simplification"; [p.name for p in optimization_passes() if p.level === :backend && :native in p.backends]]
        pd = _op_record(base, "projection_pushdown")
        @test pd.level === :document && pd.backend === nothing && !pd.ran
        # Power lowering runs by default; this model has no power it rewrites.
        pl = _op_record(base, "power_lowering")
        @test pl.level === :document && pl.backend === nothing && pl.ran && pl.fired == 0
        # Simplification runs by default too and changes no result.
        sp = _op_record(base, "simplification")
        @test sp.level === :document && sp.backend === nothing && sp.ran
        for name in _OP_BACKEND
            r = _op_record(base, name)
            @test r.level === :backend && r.backend === :native
            @test r.ran
        end
        # The passes this model is built to exercise fired.
        @test _op_record(base, "count_fold").fired > 0
        @test _op_record(base, "class_merge").fired > 0
        @test _op_record(base, "interning").fired > 0
        @test _op_record(base, "time_cadence_tier").fired > 0
        # The indicator is a count, so no conditional is emitted; written as a
        # fold, it is one.
        @test _op_record(base, "taken_branch").fired == 0
        nofold = esm_problem(doc, span; u0 = u0, passes = (; count_fold = false))
        @test _op_record(nofold, "taken_branch").fired > 0
    end

    @testset "$name off" for name in _OP_BACKEND
        prob = esm_problem(doc, span; u0 = u0, passes = Dict(name => false))
        r = _op_record(prob, name)
        @test !r.ran && r.fired == 0
        @test _op_same(_op_du(prob), dbase)
        # The same switches in their text form.
        prob2 = esm_problem(doc, span; u0 = u0, passes = "$name=off")
        @test !_op_record(prob2, name).ran
    end

    @testset "every backend pass off at once" begin
        prob = esm_problem(doc, span; u0 = u0, passes = Dict(n => false for n in _OP_BACKEND))
        @test all(!_op_record(prob, n).ran for n in _OP_BACKEND)
        @test _op_same(_op_du(prob), dbase)
    end

    @testset "a program of the Problem builds under its switches" begin
        prob = esm_problem(doc, span; u0 = u0, passes = (; count_fold = false), program_build = true)
        @test !_op_record(prob, "count_fold").ran
        @test _op_same(_op_du(prob), dbase)
    end

    @testset "pass_switches checks switches without building" begin
        @test pass_switches("count_fold=off, interning=on") ==
            Dict("count_fold" => false, "interning" => true)
        @test pass_switches((; class_merge = false)) == Dict("class_merge" => false)
        @test pass_switches(nothing) == Dict{String, Bool}()
        err = try
            pass_switches("no_such_pass=off")
            nothing
        catch e
            e
        end
        @test err isa SimulateError && err.code == "invalid_argument"
        @test_throws SimulateError pass_switches("count_fold=maybe")
        @test_throws SimulateError pass_switches(Dict("count_fold" => 1))
    end
end

# ---- programs built from a Problem ------------------------------------------
# Columns of `lev` × `bin` cells with an operator reference whose body reads a
# whole array at the cell, a level-dependent parameter, a per-cell observed
# and an indicator count over a constant axis (count_fold). The Rust binding's
# tests/optimization_passes.rs runs the same checks on its programs.

_opp_ix(v, subs...) = Dict("op" => "index", "args" => Any[v, subs...])
_opp_faq(out, ranges, expr) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[out...], "ranges" => ranges,
    "expr" => expr
)
_opp_deq(var, out, ranges, rhs) = Dict(
    "lhs" => _opp_faq(out, ranges, Dict("op" => "D", "args" => Any[_opp_ix(var, out...)], "wrt" => "t")),
    "rhs" => _opp_faq(out, ranges, rhs)
)

function _opp_doc()
    kb = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"))
    kbi = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"), "i" => Dict("from" => "ion"))
    pair_body = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[],
        "ranges" => Dict("i" => Dict("from" => "ion")), "reduce" => "+",
        "expr" => jop("*", _opp_ix("w", "i"), _opp_ix("n", "k", "b", "i"))
    )
    pair = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "pair",
        "bindings" => Dict("n" => "n", "k" => "k", "b" => "b", "w" => "w")
    )
    # How many levels lie below `aw` at the cell: an indicator sum.
    below = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[], "reduce" => "+",
        "ranges" => Dict("j" => Dict("from" => "lev")),
        "expr" => jop("ifelse", jop("<=", jop("*", 0.2, "j"), _opp_ix("aw", "k", "b")), 1, 0)
    )
    var(shape; kw...) = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => shape, (String(k) => v for (k, v) in kw)...)
    rate = jop("exp", jop("*", jop("cos", jop("*", 0.1, "t")), 0.25))
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "program_passes", "authors" => ["test"]),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => 4),
            "bin" => Dict("kind" => "interval", "size" => 3),
            "ion" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict("pair" => Dict("params" => Any["n", "k", "b", "w"], "body" => pair_body)),
                "variables" => Dict(
                    "n" => var(["lev", "bin", "ion"]; default = 1.0),
                    "aw" => var(["lev", "bin"]; default = 0.7),
                    "elec" => var(["lev", "bin"]),
                    "poor" => var(["lev", "bin"]),
                    "dz" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["lev"],
                        "default" => [1.0, 1.5, 2.25, 3.0]
                    ),
                    "w" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["ion"],
                        "default" => [0.5, 3.0]
                    )
                ),
                "equations" => Any[
                    Dict("lhs" => "elec", "rhs" => _opp_faq(["k", "b"], kb, pair)),
                    Dict("lhs" => "poor", "rhs" => _opp_faq(["k", "b"], kb, jop("ifelse", jop(">", _opp_ix("aw", "k", "b"), 0.5), 1.0, 0.0))),
                    _opp_deq(
                        "n", ["k", "b", "i"], kbi,
                        jop("*", -0.1, rate, _opp_ix("n", "k", "b", "i"), _opp_ix("dz", "k"))
                    ),
                    _opp_deq(
                        "aw", ["k", "b"], kb,
                        jop(
                            "-", jop("*", _opp_ix("elec", "k", "b"), _opp_ix("dz", "k"), rate, below),
                            jop("*", _opp_ix("aw", "k", "b"), _opp_ix("poor", "k", "b"))
                        )
                    ),
                ]
            )
        )
    )
end

_opp_bits(v) = reinterpret(UInt64, Float64.(v))
_opp_varied(n) = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(n - 1)]

# Each program built from a Problem under `passes`, by name: its pass records
# and the bits it evaluates to on fixed inputs.
function _opp_outputs(passes)
    prob = esm_problem(_opp_doc(), (0.0, 1.0); passes = passes)
    prog = rhs_program(prob)
    L = tile_layout(prog)
    u = _opp_varied(L.n_u)
    aux = zeros(L.n_aux)
    fs = default_forcing_set(prog)
    out = Any[("problem", pass_records(prob), UInt64[])]

    du = fill(NaN, L.n_u)
    rhs!(du, prog, rhs_workspace(prog), u, aux, prob.p, 0.3, fs)
    push!(out, ("rhs_program", pass_records(prog), _opp_bits(du)))

    sel = select(prog)
    SL = tile_layout(sel)
    du = fill(NaN, SL.n_u)
    rhs!(du, sel, rhs_workspace(sel), _opp_varied(SL.n_u), zeros(SL.n_aux), prob.p, 0.3, default_forcing_set(sel))
    push!(out, ("select", pass_records(sel), _opp_bits(du)))

    tile = restrict(
        prog, Decomposition(axes = ["lev" => (period = nothing,)]);
        owned = ("lev" => 2:3,), storage = ("lev" => 2:3,)
    )
    TL = tile_layout(tile)
    du = fill(NaN, TL.n_u)
    rhs!(du, tile, rhs_workspace(tile), _opp_varied(TL.n_u), zeros(TL.n_aux), prob.p, 0.3, default_forcing_set(tile))
    push!(out, ("restrict", pass_records(tile), _opp_bits(du)))

    cells = Int32[2 4 1; 1 3 2]
    lp = lanes(prog, :columns, ["lev", "bin"]; chunk = 4)
    LL = lane_layout(lp)
    # One batch of `size(cells, 2)` lanes, all of them evaluated.
    du = fill(NaN, LL.n_u * 3)
    rhs!(du, lp, rhs_workspace(lp), _opp_varied(LL.n_u * 3), zeros(LL.n_aux * 3), prob.p, 0.3, default_forcing_set(lp), cells, 3)
    push!(out, ("lanes", pass_records(lp), _opp_bits(du)))

    cp = cell_program(prog, ["lev", "bin"]; chunk = 2)
    du = fill(NaN, L.n_u)
    rhs!(du, cp, rhs_workspace(cp), u, aux, prob.p, 0.3, fs, cells)
    push!(out, ("cell_program", pass_records(cp), _opp_bits(du)))
    return out
end

_opp_record(records, name) = only(r for r in records if r.name == name)

@testset "relowering inside another Problem keeps the program's plan" begin
    doc = _opp_doc()
    prog = rhs_program(esm_problem(doc, (0.0, 1.0)))
    function seed!(_u0, _map)
        tile = restrict(
            prog, Decomposition(axes = ["lev" => (period = nothing,)]);
            owned = ("lev" => 2:3,), storage = ("lev" => 2:3,)
        )
        lane = lanes(prog, :columns, ["lev", "bin"]; chunk = 4)
        @test _opp_record(pass_records(tile), "count_fold").ran
        @test _opp_record(pass_records(lane), "count_fold").ran
    end
    esm_problem(doc, (0.0, 1.0); passes = "count_fold=off", seed_ic! = seed!)
end

@testset "programs built from a Problem build under its pass switches" begin
    native = [
        p.name for p in optimization_passes()
            if p.level === :document || (p.level === :backend && :native in p.backends)
    ]
    reference = _opp_outputs(nothing)
    for (what, records, _) in reference
        @testset "$what reports every pass" begin
            @test [r.name for r in records] == native
            @test all(r -> r.backend === :native, filter(r -> r.level === :backend, records))
            @test _opp_record(records, "count_fold").ran
        end
    end
    @testset "$name off" for name in _OP_BACKEND
        off = _opp_outputs(Dict(name => false))
        for ((what, records, bits), (_, _, want)) in zip(off, reference)
            r = _opp_record(records, name)
            @test !r.ran && r.fired == 0
            @test bits == want
        end
    end
end

# A plan computed from a variable compiler is a Problem's plan, and must carry
# the Problem's switches: it comes from `_problem_plan` (or `_switched_plan`
# while the Problem is being built), never from the default `_plan`. A literal
# compiler (`_plan(:interpreter)` for a test's oracle, `_plan(:xla)` naming the
# compiler a refusal is about) is not a Problem's.
@testset "no source file takes the default plan of a computed compiler" begin
    root = pkgdir(EarthSciAST)
    offenders = String[]
    for dir in (joinpath(root, "src"), joinpath(root, "ext")), (d, _, files) in walkdir(dir), f in files
        endswith(f, ".jl") || continue
        path = joinpath(d, f)
        path == joinpath(root, "src", "compiler.jl") && continue
        for (k, line) in enumerate(eachline(path))
            code = first(split(line, '#'; limit = 2))
            occursin(r"(?<![\w.])(?:_E\.|EarthSciAST\.)?_plan\((?!:)", code) &&
                push!(offenders, "$(relpath(path, root)):$k")
        end
    end
    @test isempty(offenders)
end

@testset "a non-object document keeps the loader's diagnostic" begin
    # With the pushdown pass on, a document that is not a JSON object fails as
    # it does with the pass off, not in the pushdown model lookup.
    mktempdir() do dir
        path = joinpath(dir, "array.esm")
        write(path, "[]")
        function failure(passes)
            try
                esm_problem(path, (0.0, 1.0); passes)
                return nothing
            catch e
                return e
            end
        end
        on = failure("projection_pushdown=on")
        off = failure("projection_pushdown=off")
        @test on !== nothing
        @test typeof(on) == typeof(off)
        # Not the failure of the pushdown model lookup.
        @test !(on isa MethodError && on.f === get && "models" in on.args)
    end
end
