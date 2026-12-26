# `compiler = :mtk` — the ModelingToolkit compiler behind `esm_problem`
# (API_SPEC §5.8, esm-libraries-spec §2.5.2/§2.5.10, CONFORMANCE_SPEC §5.39).
#
# Four things are pinned here, and nothing else in the suite pins any of them:
#
#   * `:mtk` RUNS THE THREE CONSTRUCTS §5.39 has every other evaluator refuse —
#     a continuous event, a discrete event and an implicit equation — on the
#     very fixtures that category owns, to the values those fixtures' inline
#     tests name. Each is also asserted to REFUSE under `:native` in the same
#     session, so what is measured is the compiler and not the document.
#   * what it REFUSES BY NAME, which is the other half of "works only for some
#     documents": data fed in at the call or declared by a `data` update, the
#     projection-pushdown rewrite, a continuous spatial dimension, a time
#     derivative of an expression, a parameter recomputed by its own update
#     rule, a coupling-level event, and an operator it has no lowering for.
#     Every one is `compiler_refused_rule` with the rule in the message — never
#     a silent partial build and never a fallback.
#   * AGREEMENT with `:interpreter`, the oracle that exists to check the other
#     compilers, on documents both run, inside the compiler-agreement tier's
#     own band.
#   * the PROBLEM SURFACE: `compiler`, `compiler_report` (whose tiers name what
#     `mtkcompile` DID — integrated, residual, or eliminated into an observed),
#     `var_map`, `observed_field`, `remake`, and `show`.
#
# Needs ModelingToolkit loaded, which this suite's environment
# (test/mtk/Project.toml) carries. The `:mtk` UNAVAILABLE arm —
# `compiler_unavailable` naming what to load — cannot be asserted from here for
# the same reason: this session has MTK, so `:mtk` is available in it. It is
# asserted in test/compiler_selection_test.jl, where the vocabulary lives,
# because the regular suite IS the MTK-free session.
using Test
using EarthSciAST
using JSON3
using SciMLBase
using OrdinaryDiffEqTsit5
using OrdinaryDiffEqRosenbrock
# The DAE initialization an implicit equation compiles to is a nonlinear solve,
# and OrdinaryDiffEq only carries one when this is loaded. Without it the
# implicit fixtures raise "requires a DAE initialization … no nonlinear solve
# has been loaded" instead of running.
import OrdinaryDiffEqNonlinearSolve
import ModelingToolkit

const _MTKC = EarthSciAST
const _MTKC_ROOT = normpath(joinpath(@__DIR__, "..", "..", "..", ".."))
_mtkc_fixture(parts...) = joinpath(_MTKC_ROOT, "tests", parts...)
_mtkc_uc(name) = _mtkc_fixture(
    "conformance", "unsupported_construct",
    "fixtures", name
)

# The compiler-agreement tier's own band for a transcendental scalar fixture
# (tests/conformance/compiler_agreement/manifest.json), used here for the
# `:mtk` vs `:interpreter` comparison so the two places agree on what "the same
# trajectory" means.
const _MTKC_RTOL = 1.0e-6
const _MTKC_ATOL = 1.0e-9

# A document with a CONTINUOUS spatial dimension: `dim = "z"` on the operator
# nodes is what makes `z` an independent variable (esm-spec §4.9.1(ii)), which
# is the ODE-vs-PDE split this compiler refuses on.
_mtkc_pde_doc() = Dict{String, Any}(
    "esm" => "2.0.0",
    "metadata" => Dict{String, Any}("name" => "MtkPde"),
    "models" => Dict{String, Any}(
        "Diffuse" => Dict{String, Any}(
            "variables" => Dict{String, Any}(
                "u" => Dict{String, Any}("type" => "unknown", "default" => 1.0),
                "Dc" => Dict{String, Any}("type" => "parameter", "default" => 0.1)
            ),
            "equations" => Any[
                Dict{String, Any}(
                    "lhs" => Dict{String, Any}("op" => "D", "args" => Any["u"], "wrt" => "t"),
                    "rhs" => Dict{String, Any}(
                        "op" => "*", "args" => Any[
                            "Dc",
                            Dict{String, Any}(
                                "op" => "grad", "dim" => "z", "args" => Any[
                                    Dict{String, Any}(
                                        "op" => "grad", "dim" => "z",
                                        "args" => Any["u"]
                                    ),
                                ]
                            ),
                        ]
                    )
                ),
            ]
        )
    )
)

# A scalar decay with a state-free observed (`twice_k ~ 2*k`) and a
# state-DEPENDENT one (`scaled ~ 3*x`) — the two sides of `observed_field`'s
# build-time contract.
_mtkc_obs_doc() = Dict{String, Any}(
    "esm" => "2.0.0",
    "metadata" => Dict{String, Any}("name" => "MtkObs"),
    "models" => Dict{String, Any}(
        "M" => Dict{String, Any}(
            "variables" => Dict{String, Any}(
                "x" => Dict{String, Any}("type" => "unknown", "default" => 2.0),
                "k" => Dict{String, Any}("type" => "parameter", "default" => 0.5),
                "twice_k" => Dict{String, Any}("type" => "unknown"),
                "scaled" => Dict{String, Any}("type" => "unknown")
            ),
            "equations" => Any[
                Dict{String, Any}(
                    "lhs" => Dict{String, Any}("op" => "D", "args" => Any["x"], "wrt" => "t"),
                    "rhs" => Dict{String, Any}(
                        "op" => "neg", "args" => Any[
                            Dict{String, Any}("op" => "*", "args" => Any["k", "x"]),
                        ]
                    )
                ),
                Dict{String, Any}(
                    "lhs" => "twice_k",
                    "rhs" => Dict{String, Any}(
                        "op" => "*",
                        "args" => Any[2.0, "k"]
                    )
                ),
                Dict{String, Any}(
                    "lhs" => "scaled",
                    "rhs" => Dict{String, Any}(
                        "op" => "*",
                        "args" => Any[3.0, "x"]
                    )
                ),
            ]
        )
    )
)

# `D(x) = -k*x` with a DEFAULTED parameter `k`, as one model of a document.
_mtkc_decay_model(x0, k) = Dict{String, Any}(
    "variables" => Dict{String, Any}(
        "x" => Dict{String, Any}("type" => "unknown", "default" => x0),
        "k" => Dict{String, Any}("type" => "parameter", "default" => k)
    ),
    "equations" => Any[
        Dict{String, Any}(
            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["x"], "wrt" => "t"),
            "rhs" => Dict{String, Any}(
                "op" => "neg", "args" => Any[
                    Dict{String, Any}("op" => "*", "args" => Any["k", "x"]),
                ]
            )
        ),
    ]
)
_mtkc_doc(models; index_sets = nothing) = begin
    d = Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict{String, Any}("name" => "MtkDoc"),
        "models" => Dict{String, Any}(models)
    )
    index_sets === nothing || (d["index_sets"] = index_sets)
    d
end

# An ARRAY state over three cells decaying at a defaulted rate,
# `D(u[i]) = -k*u[i]`. `init` is how its initial value is written: an `ic`
# equation with a per-cell `faq` value, an `ic` equation with one broadcast
# number, or the variable's own `default`.
function _mtkc_array_doc(init::Symbol)
    faq(body) = Dict{String, Any}(
        "op" => "faq", "args" => Any[],
        "output_idx" => Any["i"],
        "ranges" => Dict{String, Any}("i" => Dict{String, Any}("from" => "cells")),
        "expr" => body
    )
    cell(v) = Dict{String, Any}("op" => "index", "args" => Any[v, "i"])
    u = Dict{String, Any}("type" => "unknown", "shape" => Any["cells"])
    init === :default && (u["default"] = 1.5)
    eqs = Any[
        Dict{String, Any}(
            "lhs" => faq(
                Dict{String, Any}(
                    "op" => "D", "args" => Any[cell("u")],
                    "wrt" => "t"
                )
            ),
            "rhs" => faq(
                Dict{String, Any}(
                    "op" => "neg", "args" => Any[
                        Dict{String, Any}("op" => "*", "args" => Any["k", cell("u")]),
                    ]
                )
            )
        ),
    ]
    ic_lhs = Dict{String, Any}("op" => "ic", "args" => Any["u"])
    init === :ic_per_cell && push!(
        eqs, Dict{String, Any}(
            "lhs" => ic_lhs,
            "rhs" => faq(Dict{String, Any}("op" => "+", "args" => Any[1.0, "i"]))
        )
    )
    init === :ic_broadcast && push!(
        eqs, Dict{String, Any}(
            "lhs" => ic_lhs,
            "rhs" => 2.5
        )
    )
    return _mtkc_doc(
        [
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "u" => u,
                    "k" => Dict{String, Any}("type" => "parameter", "default" => 0.5)
                ),
                "equations" => eqs
            ),
        ];
        index_sets = Dict{String, Any}(
            "cells" => Dict{String, Any}("kind" => "interval", "size" => 3)
        )
    )
end

# `:mtk` and `:native` integrate the same states to the same values, compared by
# NAME because the two compilers order the state vector differently.
function _mtkc_same_trajectory(doc, span; model_name = nothing)
    pm = esm_problem(doc, span; compiler = :mtk, model_name)
    pn = esm_problem(doc, span; compiler = :native, model_name)
    @test Set(keys(pm.var_map)) == Set(keys(pn.var_map))
    for (nm, i) in pn.var_map
        @test pm.u0[pm.var_map[nm]] ≈ pn.u0[i] rtol = 1.0e-12
    end
    sm = solve(pm, Rodas5P(); reltol = 1.0e-10, abstol = 1.0e-12, saveat = [span[2]])
    sn = solve(pn, Rodas5P(); reltol = 1.0e-10, abstol = 1.0e-12, saveat = [span[2]])
    @test SciMLBase.successful_retcode(sm)
    for (nm, i) in pn.var_map
        @test isapprox(
            sm.u[end][pm.var_map[nm]], sn.u[end][i];
            rtol = _MTKC_RTOL, atol = _MTKC_ATOL
        )
    end
    return pm, pn
end

# The smallest sink that satisfies the producer protocol: it records `(t, state)`
# at every output tick and tracks the lifecycle calls.
mutable struct _MtkcSink
    rows::Vector{Tuple{Float64, Vector{Float64}}}
    opened::Bool
    closed::Bool
end
_MtkcSink() = _MtkcSink(Tuple{Float64, Vector{Float64}}[], false, false)
EarthSciAST.sink_output_times(::_MtkcSink) = Float64[0.0, 1.5, 2.5]
EarthSciAST.sink_open!(s::_MtkcSink) = (s.opened = true; nothing)
EarthSciAST.sink_write!(s::_MtkcSink, snap::StateSnapshot; selection = nothing) =
    (push!(s.rows, (snap.t, Vector{Float64}(snap.state[1][1]))); nothing)
EarthSciAST.sink_flush!(::_MtkcSink) = nothing
EarthSciAST.sink_close!(s::_MtkcSink) = (s.closed = true; nothing)

# The refusal an `esm_problem` call raised, or `nothing` when it built.
function _mtkc_raise(f, args...; kwargs...)
    try
        f(args...; kwargs...)
        return nothing
    catch err
        return err
    end
end

@testset "compiler = :mtk (§5.8)" begin

    @testset "power lowering is reported by the MTK build" begin
        doc = Dict(
            "esm" => "2.6.0",
            "metadata" => Dict("name" => "MtkPower"),
            "models" => Dict(
                "M" => Dict(
                    "variables" => Dict("x" => Dict("type" => "unknown", "default" => 1.0)),
                    "equations" => [
                        Dict(
                            "lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"),
                            "rhs" => Dict("op" => "^", "args" => Any["x", 2]),
                        ),
                    ],
                )
            ),
        )
        for on in (true, false)
            prob = esm_problem(doc, (0.0, 1.0); compiler = :mtk, passes = Dict("power_lowering" => on))
            records = compiler_report(prob).passes
            @test [r.name for r in records] == [p.name for p in optimization_passes() if p.level === :document]
            record = only(r for r in records if r.name == "power_lowering")
            @test record.ran == on
            @test record.fired == Int(on)
        end
    end

    # ── The plan this session takes: the AVAILABLE arm ──────────────────────
    #
    # Strict, and every right-hand-side tier off: this compiler emits none of
    # this package's own kernels, and it refuses what it cannot express rather
    # than building part of a document. The construction-time compile-once
    # forms stay on — the initial-state seed is still this package's
    # evaluation. (The unavailable arm is test/compiler_selection_test.jl's.)
    @testset "the plan: strict, every right-hand-side tier off" begin
        @test Base.get_extension(EarthSciAST, :EarthSciASTMTKExt) !== nothing
        @test _MTKC._compiler_plan(:mtk).name === :mtk
        @test _MTKC._compiler_plan(:mtk).strict
        @test !_MTKC._compiler_plan(:mtk).codegen
        @test !_MTKC._compiler_plan(:mtk).stencil
        @test _MTKC._compiler_plan(:mtk).setup_map_compile_once
    end

    @testset "a decay reports disabled projection pushdown" begin
        doc = _mtkc_fixture("valid", "solver_block.esm")
        insp = _MTKC.BuildInspection()
        prob = esm_problem(doc, (0.0, 1.0); compiler = :mtk, inspect = insp)
        @test compiler_report(insp) === compiler_report(prob)
        pass = only(r for r in compiler_report(prob).passes if r.name == "projection_pushdown")
        @test (pass.name, pass.level, pass.backend, pass.ran, pass.fired) ==
            ("projection_pushdown", :document, nothing, false, 0)
    end

    # ── The three constructs §5.39 has every other evaluator refuse ─────────
    #
    # Each fixture's inline test states the value the document DESCRIBES, and
    # the category exists because an evaluator that drops the construct reports
    # a different one. So the assertion is that number, not merely that the
    # build succeeded.
    @testset "a continuous event: the sawtooth resets" begin
        f = _mtkc_uc("continuous_event_on_the_scalar_path.esm")
        # `:native` refuses it by name — which is what makes the run below a
        # statement about the compiler.
        err = _mtkc_raise(esm_problem, f, (0.0, 2.5))
        @test err isa TreeWalkError && err.code == "unsupported_construct"

        prob = esm_problem(f, (0.0, 2.5); compiler = :mtk)
        @test compiler(prob) === :mtk
        sol = solve(prob, Tsit5(); reltol = 1.0e-10, abstol = 1.0e-12)
        @test SciMLBase.successful_retcode(sol)
        # x climbs at rate 1 from 0 and is reset to 0 each time it reaches 1,
        # so x(2.5) = 0.5. WITHOUT the event it would be 2.5.
        @test only(EarthSciAST.final_state(sol)) ≈ 0.5 atol = 1.0e-6
        rep = compiler_report(prob)
        @test any(
            r -> r.kind === :event && r.tier === :mtk_continuous_event,
            rep.rules
        )
        @test any(r -> occursin("reset", r.rule), rep.rules)
    end

    @testset "a discrete event: the periodic fold" begin
        f = _mtkc_uc("discrete_event_on_the_scalar_path.esm")
        err = _mtkc_raise(esm_problem, f, (0.0, 3.5))
        @test err isa TreeWalkError && err.code == "unsupported_construct"

        prob = esm_problem(f, (0.0, 3.5); compiler = :mtk)
        sol = solve(prob, Tsit5(); reltol = 1.0e-10, abstol = 1.0e-12)
        @test SciMLBase.successful_retcode(sol)
        # s := 2*Pre(s) once per unit of time, from 1 — so s(3.5) = 8.
        @test only(EarthSciAST.final_state(sol)) ≈ 8.0 rtol = 1.0e-12
        @test any(r -> r.tier === :mtk_discrete_event, compiler_report(prob).rules)
    end

    @testset "an implicit equation: the residual is solved" begin
        f = _mtkc_uc("implicit_equation_on_the_scalar_path.esm")
        err = _mtkc_raise(esm_problem, f, (0.0, 1.0))
        @test err isa TreeWalkError && err.code == "unsupported_construct"

        prob = esm_problem(f, (0.0, 1.0); compiler = :mtk)
        # `2*s - 4 = 0` determines s = 2, so `mtkcompile` solves it away
        # entirely: the compiled system has NO unknown to integrate, and the
        # value is an observed equation. That is the report's `:mtk_eliminated`
        # tier — a decision no other compiler in any binding makes, and none of
        # them can report.
        @test isempty(prob.u0)
        @test any(r -> r.tier === :mtk_eliminated, compiler_report(prob).rules)
        # The document's `ic(s) ~ 1` is a GUESS for the algebraic solve, not a
        # constraint on its answer; the answer is 2.
        @test only(observed_field(prob, "s")) ≈ 2.0 rtol = 1.0e-10
        @test only(observed_field(prob, "ImplicitEquationOnTheScalarPath.s")) ≈ 2.0 rtol = 1.0e-10
        # A run over a system with nothing to integrate still returns a
        # solution rather than `nothing` (OrdinaryDiffEq's null integrator
        # would); it is empty, because every value lives in an observed.
        sol = solve(prob, Rodas5P(); reltol = 1.0e-10, abstol = 1.0e-12)
        @test sol !== nothing
        @test isempty(EarthSciAST.final_state(sol))
    end

    @testset "an implicit equation on the ARRAY path: the recurrence" begin
        f = _mtkc_uc("implicit_equation_on_the_array_path.esm")
        err = _mtkc_raise(esm_problem, f, (0.0, 1.0))
        @test err isa TreeWalkError && err.code == "unsupported_construct"

        prob = esm_problem(f, (0.0, 1.0); compiler = :mtk)
        # `s[k] = 1` at k = 1 and `2*s[k-1]` after, solved as a residual over
        # the whole shaped unknown: [1, 2, 4, 8]. The name of the whole field
        # reads its CELLS in row-major order, not the one array-typed value its
        # defining equation's left-hand side carries.
        @test observed_field(prob, "ImplicitEquationOnTheArrayPath.s") ≈
            [1.0, 2.0, 4.0, 8.0] rtol = 1.0e-10
        @test only(observed_field(prob, "ImplicitEquationOnTheArrayPath.s[4]")) ≈
            8.0 rtol = 1.0e-10
    end

    @testset "a causal self-reference is refused by name" begin
        # esm-spec §4.3.1.1: a recurrence's value is an ordered sweep, which a
        # ModelingToolkit system has no form of. Refused, not solved as an
        # algebraic system to a tolerance.
        f = _mtkc_fixture("fixtures", "recurrence", "01_recurrence_doubling.esm")
        err = _mtkc_raise(esm_problem, f, (0.0, 1.0); compiler = :mtk)
        @test err isa TreeWalkError && err.code == "compiler_refused_rule"
        @test occursin("causal self-reference", err.detail)
    end

    # ── The WHOLE §5.39 category, driven from its own manifest ─────────────
    #
    # The three testsets above assert the VALUES on three documents. This one
    # asserts the COVERAGE on all seventeen: every document that category says the
    # tree-walk evaluator must refuse either RUNS under `:mtk` or is refused BY
    # NAME, and nothing errors. It is data-driven off the shared manifest, so a
    # case added there is covered here the day it lands rather than the day
    # someone remembers this file.
    #
    # Three cases refuse, and each is named: `D(a + b) ~ 3` is a time derivative
    # of an EXPRESSION, which credits no state — an implicit equation spelled
    # wrong, and one no compiler in any binding runs; and the two Wiener-noise
    # documents are SDEs, which this compiler has no lowering for (#475).
    @testset "every §5.39 fixture runs or refuses by name" begin
        uc_dir = _mtkc_fixture("conformance", "unsupported_construct")
        manifest = JSON3.read(read(joinpath(uc_dir, "manifest.json"), String))
        refused = String[]
        for case in manifest.cases
            id = String(case.id)
            path = joinpath(uc_dir, String(case.path))
            @testset "$id" begin
                # The document's own inline test gives the interval; the values
                # are asserted above, on the three representative documents.
                doc = JSON3.read(read(path, String))
                models = get(doc, :models, nothing)
                tests = models === nothing || isempty(models) ? () :
                    get(first(values(models)), :tests, ())
                span = isempty(tests) ? (0.0, 3.5) :
                    (
                        Float64(first(tests).time_span.start),
                        Float64(first(tests).time_span[Symbol("end")]),
                    )
                err = _mtkc_raise(esm_problem, path, span; compiler = :mtk)
                if err === nothing
                    prob = esm_problem(path, span; compiler = :mtk)
                    sol = solve(prob, Rodas5P(); reltol = 1.0e-10, abstol = 1.0e-12)
                    @test SciMLBase.successful_retcode(sol)
                else
                    # A refusal, never an error: the message names the compiler,
                    # the rule and the reason.
                    @test err isa TreeWalkError
                    @test err.code == _MTKC.ERROR_CODES.COMPILER_REFUSED_RULE
                    @test occursin(r"^compiler=:mtk refuses '.+': ", err.detail)
                    push!(refused, id)
                end
            end
        end
        # Exactly these refuse: the one that is not really an event or a
        # solvable residual, and the two SDEs.
        @test refused == [
            "implicit_equation_as_the_derivative_of_an_expression",
            "wiener_noise_on_the_scalar_path",
            "wiener_noise_on_the_array_path",
        ]
    end

    # ── What it refuses, by name ────────────────────────────────────────────
    @testset "refusals name the rule and never fall back" begin
        decay = _mtkc_fixture("valid", "solver_block.esm")
        # The last element says whether the message POINTS AT ANOTHER COMPILER.
        # Four of these are documents `:native` runs, so the refusal says so.
        # `D(<expression>)` is not: no compiler in any binding runs it — the
        # tree walk raises `unsupported_construct` on the same document — so
        # naming one would be wrong advice, and the message says how to REWRITE
        # the equation instead.
        cases = [
            (
                "data handed in at the call",
                () -> esm_problem(
                    decay, (0.0, 1.0); compiler = :mtk,
                    const_arrays = Dict("tbl" => [1.0, 2.0])
                ),
                "const_arrays", true,
            ),
            (
                "a provider",
                () -> esm_problem(
                    decay, (0.0, 1.0); compiler = :mtk,
                    providers = Dict("Loader.v" => nothing)
                ),
                "DATA-FED", true,
            ),
            (
                "the pushdown rewrite",
                () -> esm_problem(
                    decay, (0.0, 1.0); compiler = :mtk,
                    pushdown_rewrite = true
                ),
                "pushdown", true,
            ),
            (
                "a continuous spatial dimension",
                () -> esm_problem(_mtkc_pde_doc(), (0.0, 1.0); compiler = :mtk),
                "PDE", true,
            ),
            (
                "a time derivative of an expression",
                () -> esm_problem(
                    _mtkc_uc("implicit_equation_as_the_derivative_of_an_expression.esm"),
                    (0.0, 1.0); compiler = :mtk
                ),
                "credits no state", false,
            ),
            (
                "a parameter recomputed by a schedule update",
                () -> begin
                    m = _mtkc_decay_model(1.0, 0.5)
                    m["variables"]["k"]["update"] = Dict{String, Any}(
                        "kind" => "schedule", "times" => Any[0.5],
                        "expression" => 2.0
                    )
                    m["variables"]["k"]["shape"] = Any[]
                    esm_problem(_mtkc_doc(["M" => m]), (0.0, 1.0); compiler = :mtk)
                end,
                "`schedule` update", true,
            ),
            (
                "a data-fed parameter with no provider",
                () -> begin
                    m = _mtkc_decay_model(1.0, 0.5)
                    k = m["variables"]["k"]
                    delete!(k, "default")
                    k["update"] = Dict{String, Any}(
                        "kind" => "data", "source" => "S",
                        "from" => Dict{String, Any}("file_variable" => "K")
                    )
                    doc = _mtkc_doc(["M" => m])
                    doc["data_sources"] = Dict{String, Any}(
                        "S" => Dict{String, Any}(
                            "kind" => "grid",
                            "source" => Dict{String, Any}(
                                "url_template" => "file:///nonexistent/k.nc"
                            ),
                            "metadata" => Dict{String, Any}("esio_format" => "netcdf")
                        )
                    )
                    esm_problem(doc, (0.0, 1.0); compiler = :mtk)
                end,
                "DATA-FED", true,
            ),
            (
                "a coupling-level event",
                () -> esm_problem(
                    _mtkc_fixture(
                        "conformance", "strip_and_expose", "fixtures",
                        "coupling_level_event.esm"
                    ),
                    (0.0, 1.0); compiler = :mtk
                ),
                "coupling-level", true,
            ),
            (
                "an operator the lowering has no arm for",
                () -> begin
                    m = _mtkc_decay_model(1.0, 0.5)
                    # `not` has the registry's 1.0/0.0 truth value, which a
                    # Symbolics comparison does not, so the lowering leaves it out.
                    m["equations"][1]["rhs"] = Dict{String, Any}(
                        "op" => "not", "args" => Any["x"]
                    )
                    esm_problem(_mtkc_doc(["M" => m]), (0.0, 1.0); compiler = :mtk)
                end,
                "`not`", true,
            ),
        ]
        for (what, build, needle, points_elsewhere) in cases
            @testset "$what" begin
                err = _mtkc_raise(build)
                @test err isa TreeWalkError
                @test err !== nothing &&
                    err.code == _MTKC.ERROR_CODES.COMPILER_REFUSED_RULE
                # The shape esm-libraries-spec §2.5.10 fixes and the
                # compiler-agreement tier reads back: the compiler, the rule in
                # quotes, then the reason.
                @test err !== nothing &&
                    occursin(r"^compiler=:mtk refuses '.+': ", err.detail)
                @test err !== nothing && occursin(needle, err.detail)
                # Never a fallback — the refusal is the whole answer. Where
                # another compiler DOES run the document the message says so;
                # where none does it says how to rewrite it.
                @test err !== nothing &&
                    occursin("compiler=:native", err.detail) == points_elsewhere
            end
        end
        # …and the same document `:mtk` refuses for `D(a + b)` is one the tree
        # walk refuses too, which is why that message points at no compiler.
        walk = _mtkc_raise(
            esm_problem,
            _mtkc_uc("implicit_equation_as_the_derivative_of_an_expression.esm"),
            (0.0, 1.0)
        )
        @test walk isa TreeWalkError && walk.code == "unsupported_construct"
    end

    # ── Agreement with the oracle ───────────────────────────────────────────
    @testset "agrees with :interpreter: $(basename(f))" for f in (
            _mtkc_fixture("valid", "solver_block.esm"),
            _mtkc_fixture("valid", "tests_analyses_comprehensive.esm"),
        )
        pm = esm_problem(f, (0.0, 1.0); compiler = :mtk)
        pi = esm_problem(f, (0.0, 1.0); compiler = :interpreter)
        @test compiler(pm) === :mtk
        # Both compilers name the same states. The ORDER is each compiler's own
        # — `mtkcompile` chooses the compiled system's unknown order — which is
        # exactly why the comparison goes through `var_map` and not through the
        # position in the vector.
        @test Set(keys(pm.var_map)) == Set(keys(pi.var_map))
        sm = solve(pm, Rodas5P(); reltol = 1.0e-10, abstol = 1.0e-12, saveat = [1.0])
        si = solve(pi, Rodas5P(); reltol = 1.0e-10, abstol = 1.0e-12, saveat = [1.0])
        @test SciMLBase.successful_retcode(sm)
        for (nm, i) in pi.var_map
            got = sm.u[end][pm.var_map[nm]]
            want = si.u[end][i]
            @test isapprox(got, want; rtol = _MTKC_RTOL, atol = _MTKC_ATOL)
        end
    end

    # ── Model selection ─────────────────────────────────────────────────────
    #
    # Select the authored model before the common flattening step.
    @testset "model_name selects as it does under :native" begin
        two = _mtkc_doc(
            [
                "A" => _mtkc_decay_model(2.0, 0.5),
                "B" => _mtkc_decay_model(3.0, 0.25),
            ]
        )
        pm, pn = _mtkc_same_trajectory(two, (0.0, 1.0))
        @test Set(keys(pm.var_map)) == Set(["A.x", "B.x"])
        for mn in ("A", "B")
            pm, pn = _mtkc_same_trajectory(two, (0.0, 1.0); model_name = mn)
            @test Set(keys(pm.var_map)) == Set(keys(pn.var_map)) == Set(["$mn.x"])
        end
        for c in (:mtk, :native)
            err = _mtkc_raise(esm_problem, two, (0.0, 1.0); model_name = "Nope", compiler = c)
            @test err isa TreeWalkError && err.code == "E_TREEWALK_NO_MODEL"
        end
        pf = esm_problem(two, (0.0, 1.0); model_name = "Flattened", compiler = :mtk)
        @test Set(keys(pf.var_map)) ==
            Set(keys(esm_problem(two, (0.0, 1.0); model_name = "Flattened").var_map))
    end

    # ── Initial values reach the compiled system ────────────────────────────
    #
    # Only a variable `mtkcompile` ELIMINATED has its initial condition turned
    # into a guess. A parameter's default and an integrated state's initial
    # value are left alone — moved, the first would stop being a value and the
    # second would leave the state to the initialization to invent.
    @testset "a parameter default stays a value, not a guess" begin
        prob = esm_problem(
            _mtkc_doc(["A" => _mtkc_decay_model(2.0, 0.5)]),
            (0.0, 1.0); compiler = :mtk
        )
        sys = prob.f!.system
        @test !any(
            k -> occursin("A_k", string(k)),
            keys(getfield(sys, :guesses))
        )
        @test any(
            k -> occursin("A_k", string(k)),
            keys(getfield(sys, :initial_conditions))
        )
        _mtkc_same_trajectory(
            _mtkc_doc(["A" => _mtkc_decay_model(2.0, 0.5)]),
            (0.0, 1.0)
        )
    end

    @testset "an array state's initial value: $init" for init in
        (:ic_per_cell, :ic_broadcast, :default)
        pm, pn = _mtkc_same_trajectory(_mtkc_array_doc(init), (0.0, 1.0))
        want = init === :ic_per_cell ? [2.0, 3.0, 4.0] :
            init === :ic_broadcast ? fill(2.5, 3) : fill(1.5, 3)
        @test [pm.u0[pm.var_map["M.u[$i]"]] for i in 1:3] == want
        @test isempty(getfield(pm.f!.system, :guesses))
    end

    # ModelingToolkit owns the right-hand side, not the initial-state seed: a
    # `seed_ic!` hook's `seed_expression_ic!` is this package's evaluation, and
    # it takes the same compiled-once form under `:mtk` that it takes under
    # `:native`. Only the per-cell route is refused, under both.
    @testset "a seed_ic! hook seeds the array state" begin
        sq(dim) = _MTKC.expression_from_json(
            Dict{String, Any}(
                "op" => "+", "args" => Any[
                    Dict{String, Any}("op" => "*", "args" => Any[dim, dim]), 0.25,
                ]
            )
        )
        hook(dim) = (u, vm) -> seed_expression_ic!(
            u, vm, "M.u", sq(dim),
            [dim => [0.1, 0.2, 0.3]]
        )
        pm = esm_problem(
            _mtkc_array_doc(:default), (0.0, 1.0); compiler = :mtk,
            seed_ic! = hook("x")
        )
        pn = esm_problem(
            _mtkc_array_doc(:default), (0.0, 1.0); compiler = :native,
            seed_ic! = hook("x")
        )
        @test all(
            pm.u0[pm.var_map["M.u[$i]"]] === pn.u0[pn.var_map["M.u[$i]"]]
                for i in 1:3
        )
        @test [pm.u0[pm.var_map["M.u[$i]"]] for i in 1:3] ==
            [0.1 * 0.1 + 0.25, 0.2 * 0.2 + 0.25, 0.3 * 0.3 + 0.25]
        # A dimension named `t` has no compiled-once form (the name is the time
        # slot), so the seed would walk per cell — which both compilers refuse.
        for c in (:mtk, :native)
            err = _mtkc_raise(
                esm_problem, _mtkc_array_doc(:default), (0.0, 1.0);
                compiler = c, seed_ic! = hook("t")
            )
            @test err isa _MTKC.TreeWalkError &&
                err.code == _MTKC.ERROR_CODES.COMPILER_REFUSED_RULE &&
                occursin(
                "compiler=:$c refuses 'seed_expression_ic!(M.u)'",
                err.detail
            )
        end
        # An expression no form can evaluate is the caller's error, not a refusal.
        bad = (u, vm) -> seed_expression_ic!(u, vm, "M.u", sq("q"), ["x" => [0.1, 0.2, 0.3]])
        @test _mtkc_raise(
            esm_problem, _mtkc_array_doc(:default), (0.0, 1.0);
            compiler = :mtk, seed_ic! = bad
        ) isa _MTKC.UnboundVariableError
    end

    # ── The problem surface ─────────────────────────────────────────────────
    @testset "the report, the readbacks and remake" begin
        prob = esm_problem(
            _mtkc_fixture("valid", "solver_block.esm"), (0.0, 1.0);
            compiler = :mtk
        )
        rep = compiler_report(prob)
        @test rep isa _MTKC.CompilerReport
        @test rep.compiler === :mtk
        @test !isempty(rep.rules)
        for rec in rep.rules
            @test !isempty(rec.rule)
            @test rec.kind in (:equation, :observed, :event)
            @test startswith(String(rec.tier), "mtk_")
        end
        @test sum(n for (_, n) in _MTKC.tier_histogram(rep)) == length(rep.rules)
        @test occursin("compiler :mtk", sprint(show, prob))
        # `remake` swaps run knobs, not the build.
        @test compiler(remake(prob; tspan = (0.0, 2.0))) === :mtk
        # Every parameter of an `:mtk` build is `:structural`: its value is read
        # at BUILD and baked into the compiled problem, so changing one is an
        # explicit rebuild rather than a `p` swap.
        @test !isempty(parameter_classes(prob))
        @test all(v === :structural for v in values(parameter_classes(prob)))
        @test_throws SimulateError remake(prob; p = Dict("Decay.k" => 2.0))
        # A ready-made parameter carrier is installed verbatim, and the run
        # integrates with it rather than with the build's parameters.
        prob2 = esm_problem(
            _mtkc_fixture("valid", "solver_block.esm"), (0.0, 1.0);
            compiler = :mtk, p = Dict("Decay.k" => 2.0)
        )
        endstate(pr) = solve(pr, Tsit5(); reltol = 1.0e-10, abstol = 1.0e-12).u[end]
        @test endstate(remake(prob; p = prob2.p)) == endstate(prob2)
        @test endstate(prob2) != endstate(prob)
    end

    # A sink's output callback is a SOLVE-TIME callback, and the compiled
    # system's events live on the problem it is solved against. DiffEq composes
    # the two; it does not let one replace the other. The witness is the value:
    # if the event callback had been dropped the sawtooth would read 2.5.
    @testset "a sink composes with the compiled system's events" begin
        sink = _MtkcSink()
        prob = esm_problem(
            _mtkc_uc("continuous_event_on_the_scalar_path.esm"),
            (0.0, 2.5); compiler = :mtk, sinks = (sink,)
        )
        @test callbacks(prob) !== nothing
        sol = solve(prob, Tsit5(); reltol = 1.0e-10, abstol = 1.0e-12)
        @test SciMLBase.successful_retcode(sol)
        @test sink.opened && sink.closed
        @test !isempty(sink.rows)
        @test last(sink.rows)[1] ≈ 2.5 atol = 1.0e-9
        @test only(last(sink.rows)[2]) ≈ 0.5 atol = 1.0e-6
    end

    @testset "compiled observed cell coordinates can start above one" begin
        ext = Base.get_extension(EarthSciAST, :EarthSciASTMTKExt)
        names = ["M.f[4,2]", "M.f[3,1]", "M.f[4,1]", "M.f[3,2]"]
        backend = ext.MTKCompiler(nothing, nothing, Dict{String, Any}(), String[], names)
        cells = ext._mtk_field_cells(backend, "M.f")
        @test last.(cells) == ["M.f[3,1]", "M.f[3,2]", "M.f[4,1]", "M.f[4,2]"]
        @test ext._mtk_observed_extents(cells, "M.f") == [2, 2]
        @test_throws SimulateError ext._mtk_observed_extents(cells[1:3], "M.f")
    end

    @testset "observed_field reads the compiled system's observed equations" begin
        prob = esm_problem(_mtkc_obs_doc(), (0.0, 1.0); compiler = :mtk)
        @test only(observed_field(prob, "M.twice_k")) ≈ 1.0 rtol = 1.0e-12
        @test only(observed_field(prob, "twice_k")) ≈ 1.0 rtol = 1.0e-12
        # An override binds the build, so it is what the observed reports.
        prob2 = esm_problem(
            _mtkc_obs_doc(), (0.0, 1.0); compiler = :mtk,
            p = Dict("k" => 1.25)
        )
        @test only(observed_field(prob2, "M.twice_k")) ≈ 2.5 rtol = 1.0e-12
        # …and the same override is what the right-hand side integrates.
        sol = solve(prob2, Tsit5(); reltol = 1.0e-10, abstol = 1.0e-12)
        @test only(EarthSciAST.final_state(sol)) ≈ 2.0 * exp(-1.25) rtol = 1.0e-6
        # A STATE-DEPENDENT observed is not a build-time field, under this
        # compiler exactly as under `:native`.
        err = _mtkc_raise(observed_field, prob, "M.scaled")
        @test err isa SimulateError
        @test err !== nothing && occursin("state", err.msg)
        # A name that is not an observed at all.
        @test_throws SimulateError observed_field(prob, "M.nope")
    end
end

# esm-spec §11.4.2 under `:mtk`: what an `ic` right-hand side may read here.
@testset "compiler = :mtk: an ic's start-of-run reads" begin
    ics_dir = _mtkc_fixture("conformance", "ic_at_start", "fixtures")
    edited(name, f!) = begin
        doc = JSON3.read(read(joinpath(ics_dir, name), String), Dict{String, Any})
        f!(doc)
        path = joinpath(mktempdir(), name)
        write(path, JSON3.write(doc))
        path
    end
    lhs_is(eq, l) = JSON3.write(eq["lhs"]) == JSON3.write(l)

    # A state-free ARRAY observed defined cell by cell is filed among the state
    # variables of the flattened system (it materializes into a buffer), but it
    # is no state: an `ic` reading it is not refused as reading one.
    no_t = edited(
        "ic_reads_t.esm", doc -> begin
            for eq in doc["models"]["T"]["equations"]
                eq["lhs"] == "rate" || continue
                # Defined cell by cell, so it materializes into a buffer.
                eq["lhs"] = Dict(
                    "op" => "faq", "args" => [], "output_idx" => ["i"],
                    "ranges" => Dict("i" => Dict("from" => "x")),
                    "expr" => Dict("op" => "index", "args" => ["rate", "i"])
                )
                eq["rhs"]["expr"] = Dict("op" => "+", "args" => ["i", "h"])
                lhs_is(eq, Dict("op" => "ic", "args" => ["a"])) && (eq["rhs"] = 1.0)
            end
        end
    )
    flat = _MTKC.flatten(_MTKC.load_path(no_t))
    @test haskey(flat.state_variables, "T.rate") && haskey(flat.observed_variables, "T.rate")
    err = _mtkc_raise(esm_problem, no_t, (0.0, 1.0); compiler = :mtk)
    @test !(err isa TreeWalkError && err.code == "ic_reads_state")

    # A data-fed parameter, read directly: refused by name, as `t` is, since
    # this compiler would read it at its construction-time value rather than
    # at the start of the run.
    fed = edited(
        "ic_data_fed.esm", doc -> begin
            for eq in doc["models"]["H"]["equations"]
                lhs_is(eq, Dict("op" => "ic", "args" => ["m"])) && (eq["rhs"] = 0.0)
                lhs_is(eq, Dict("op" => "ic", "args" => ["s"])) && (eq["rhs"] = "q")
            end
        end
    )
    err = _mtkc_raise(esm_problem, fed, (5.0, 9.0); compiler = :mtk)
    @test err isa TreeWalkError
    @test err !== nothing && err.code == _MTKC.ERROR_CODES.COMPILER_REFUSED_RULE
    @test err !== nothing && occursin("ic(H.s)", err.detail)
    @test err !== nothing && occursin("data-fed parameter 'H.q'", err.detail)
end

@testset "ModelingToolkit refuses Float32 dynamics" begin
    fixture = _mtkc_fixture("conformance", "precision_integration", "vanishing_increment.esm")
    for input in (fixture, _MTKC.flatten(_MTKC.load_path(fixture)))
        err = try
            esm_problem(input, (0.0, 100.0); compiler = :mtk)
            nothing
        catch err
            err
        end
        @test err isa _MTKC.SimulateError && err.code == _MTKC.ERROR_CODES.FLOAT32_UNSUPPORTED
    end

    function _refusal(f)
        try
            f()
        catch err
            return err
        end
        return nothing
    end
    _is_float32_refusal(err) =
        err isa _MTKC.SimulateError && err.code == _MTKC.ERROR_CODES.FLOAT32_UNSUPPORTED

    # A bare `Model` carries no `domain`: a variable's own `element_type` is
    # refused, the document's is not visible (see `ModelingToolkit.System(::Model)`).
    model = _MTKC.load_path(fixture).models["M"]
    @test ModelingToolkit.System(model; name = :M) isa ModelingToolkit.AbstractSystem
    doc = copy(JSON3.read(read(fixture, String)))
    doc[:models][:M][:variables][:x][:element_type] = "Float32"
    model = _MTKC.load_string(JSON3.write(doc)).models["M"]
    @test _is_float32_refusal(_refusal(() -> ModelingToolkit.System(model; name = :M)))

    # A reaction system carries no precision; a Float32 document's is refused
    # where the document is seen, in the flattened system.
    rdoc = copy(JSON3.read(read(_mtkc_fixture("valid", "reaction_system_only.esm"), String)))
    rdoc[:domain] = Dict{Symbol, Any}(:element_type => "Float32")
    rfile = _MTKC.load_string(JSON3.write(rdoc))
    @test _is_float32_refusal(
        _refusal(() -> ModelingToolkit.System(_MTKC.flatten(rfile); name = :R))
    )
end

# esm 2.5.0 (esm-spec §11.4.3–§11.4.4) under `:mtk`: the initialization system
# rides into ModelingToolkit as `initialization_eqs` (each `ic(w)` written as
# `w`), a declared default of an unknown it determines is a guess rather than a
# held initial condition, and ModelingToolkit's initialization solves what the
# tree-walk build refuses as truly implicit (the manifest's `solved` values).
@testset "compiler = :mtk: the initialization system (tests/conformance/ic_system)" begin
    dir = _mtkc_fixture("conformance", "ic_system")
    M = JSON3.read(read(joinpath(dir, "manifest.json"), String))
    # A shaped parameter with inline data is not lowered by this compiler yet,
    # so the broadcast cases (which read one) are left to the tree-walk build.
    skip = Set(["broadcast_by_index_set_name", "migration_ode", "migration_ode_u0"])
    for c in M.cases
        id = String(c.id)
        id in skip && continue
        want = haskey(c, :solved) ? c.solved :
            (haskey(c, :expected) && isempty(c.strip) ? c.expected : nothing)
        want === nothing && continue
        @testset "$id" begin
            kw = Dict{Symbol, Any}(:compiler => :mtk)
            isempty(c.p) || (kw[:p] = Dict{String, Any}(String(k) => Float64(v) for (k, v) in pairs(c.p)))
            isempty(c.u0) || (kw[:u0] = Dict{String, Any}(String(k) => Float64(v) for (k, v) in pairs(c.u0)))
            prob = esm_problem(joinpath(dir, String(c.fixture)), (0.0, 1.0); kw...)
            sol = solve(prob, Tsit5(); saveat = [0.0], abstol = 1.0e-12, reltol = 1.0e-12)
            @test SciMLBase.successful_retcode(sol)
            for (k, v) in pairs(want)
                # The starting state by flattened element name.
                @test isapprox(sol.u[1][prob.var_map[String(k)]], Float64(v); atol = 1.0e-8)
            end
        end
    end

    @testset "solved_partial_supplied_covered" begin
        c = only(filter(c -> c.id == "solved_partial_supplied_covered", M.cases))
        u0 = Dict(String(k) => Float64(v) for (k, v) in pairs(c.u0))
        err = try
            esm_problem(joinpath(dir, String(c.fixture)), (0.0, 1.0); compiler = :mtk, u0)
            nothing
        catch e
            e
        end
        @test err isa SimulateError && err.code == c.error_code
    end
end
