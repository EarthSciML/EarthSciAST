# Causal self-reference (recurrence) — EVALUATION (esm-spec §4.3.1.1,
# CONFORMANCE_SPEC §5.19; src/tree_walk/recurrence_sweep.jl).
#
# The static half (rejections, candidacy) is recurrence_validation_test.jl. This
# file pins what the sweep computes, under both compilers and on every route:
#
#   * the shared fixtures (tests/fixtures/recurrence, tests/valid) pass their own
#     zero-tolerance assertions under `native` and `interpreter`;
#   * `native` and `interpreter` agree bit for bit, and the per-call fill level
#     of the right-hand side agrees with the output-time route (§5.19.3b);
#   * an unpublished or out-of-frame self-read is a fault on every route, never a
#     number (§5.19.4);
#   * `native`'s sweep is ONE generated function whatever the number of cells;
#   * what this binding cannot honour is refused by name (a binary32 recurrence,
#     the out-of-place product `:xla` lowers);
#   * build inspection reports each recurrence as the shared manifest pins it,
#     and a Thomas solve through chained recurrences differentiates.

using Test
using EarthSciAST
using JSON3
using ForwardDiff
using OrdinaryDiffEqTsit5

include("testutils.jl")

const _RS = EarthSciAST
const _RS_FIXTURES = vcat(
    [
        joinpath(TESTUTILS_REPO_ROOT, "tests", "fixtures", "recurrence", f)
            for f in sort(readdir(joinpath(TESTUTILS_REPO_ROOT, "tests", "fixtures", "recurrence")))
            if endswith(f, ".esm")
    ],
    [joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", "recurrence_causal_self_reference.esm")]
)

_rs_bits(x) = reinterpret(UInt64, collect(Float64, x))

@testset "recurrence reads makearray at a floor-division subscript" begin
    make = Dict{String, Any}(
        "op" => "makearray", "args" => [], "regions" => [[[1, 1]], [[2, 2]], [[3, 3]]],
        "values" => [10.0, 20.0, 30.0]
    )
    step = jop("+", 1, jop("floor", jop("/", jop("-", "q", 1), 3)))
    gather = jidx(make, step)
    prior = jop("ifelse", jop("==", "q", 1), 0.0, jidx("V", jop("-", "q", 1)))
    def = Dict{String, Any}(
        "op" => "faq", "args" => [], "output_idx" => ["q"],
        "ranges" => Dict("q" => Dict("from" => "steps")), "expr" => jop("+", prior, gather)
    )
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "floor_division_sweep"),
        "index_sets" => Dict("steps" => Dict("kind" => "interval", "size" => 7)),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict("V" => Dict("type" => "unknown", "shape" => ["steps"])),
                "equations" => [Dict("lhs" => "V", "rhs" => def)]
            )
        )
    )
    for compiler in (:native, :interpreter)
        prob = esm_problem(doc, (0.0, 1.0); compiler)
        @test observed_field(prob, "V") == [10.0, 20.0, 30.0, 50.0, 70.0, 90.0, 120.0]
    end
end

# `Q` reads `p[k + 1]`, out of range at k = 3, and `V` reads `Q` only under
# `k < 3`. A consumer's guard does not protect a separately defined arrayed
# observed (esm-spec §4.3.3): `Q` is evaluated over its whole range, so the
# read at k = 3 faults under either compiler.
@testset "a recurrence's guard does not protect its producer's cells" begin
    faq(body) = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => ["k"],
        "ranges" => Dict("k" => Dict("from" => "cells")), "expr" => body
    )
    prior = jop("ifelse", jop("==", "k", 1), 0, jidx("V", jop("-", "k", 1)))
    addend = jop("ifelse", jop("<", "k", 3), jidx("Q", "k"), 0)
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "guarded_sweep_producer"),
        "index_sets" => Dict("cells" => Dict("kind" => "interval", "size" => 3)),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "p" => Dict("type" => "parameter", "shape" => ["cells"], "default" => [3, 5, 7]),
                    "Q" => Dict("type" => "unknown", "shape" => ["cells"]),
                    "V" => Dict("type" => "unknown", "shape" => ["cells"]),
                    "y" => Dict("type" => "unknown", "default" => 0)
                ),
                "equations" => [
                    Dict("lhs" => "Q", "rhs" => faq(jop("+", "t", jidx("p", jop("+", "k", 1))))),
                    Dict("lhs" => "V", "rhs" => faq(jop("+", prior, addend))),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["y"], "wrt" => "t"),
                        "rhs" => jidx("V", 3)
                    ),
                ]
            )
        )
    )
    for compiler in (:native, :interpreter)
        err = try
            prob = esm_problem(doc, (0.0, 1.0); compiler)
            prob.f!(similar(prob.u0), prob.u0, prob.p, 0.0)
            nothing
        catch e
            e
        end
        @test err isa EarthSciAST.TreeWalkError
        @test err !== nothing && err.code == "E_TREEWALK_CONSTARRAY_OOB"
    end
end

# The fixtures whose conforming outcome is the fault (CONFORMANCE_SPEC §5.19.4):
# the recurrence manifest's `expected_fault` entries.
const _RS_MANIFEST = JSON3.read(
    read(joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "recurrence", "manifest.json"), String)
)
const _RS_FAULT_FIXTURES = Set(
    basename(String(fx.path)) for fx in _RS_MANIFEST.fixtures
        if haskey(fx, :expected_fault)
)
_rs_is_fault(path) = basename(path) in _RS_FAULT_FIXTURES

# `doc` (a parsed fixture) with a scalar state `u` added that reads one cell of
# the recurrence `var`, so a right-hand side is built and its per-call fill level
# runs the sweep. The fixture's own assertions are about the state-free
# document, so they are dropped.
function _rs_with_state(doc::AbstractDict, var::String, rank::Int)
    doc = deepcopy(doc)
    name = only(keys(doc["models"]))
    m = doc["models"][name]
    m["variables"]["u"] = Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 1.0)
    push!(
        m["equations"], Dict{String, Any}(
            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["u"], "wrt" => "t"),
            "rhs" => jop(
                "+", jop("*", -0.5, "u"),
                jop("*", 1.0e-3, jidx(var, fill(1, rank)...))
            )
        )
    )
    delete!(m, "tests")
    return doc
end

_rs_faq(sym, set, body; kw...) =
    Dict{String, Any}(
    "op" => "faq", "args" => Any[], "output_idx" => [sym],
    "ranges" => Dict{String, Any}(sym => Dict("from" => set)),
    "expr" => body, kw...
)

# A dynamic document: state `u` over `cells`, a recurrence `R` over the state
# (a two-lag body with a clamp, and a banded fold `Q` over `R`), and `D(u)`
# reading both, so the per-call fill level is the route the solver sees.
function _rs_dynamic(n::Int)
    R = _rs_faq(
        "k", "cells", jop(
            "ifelse", jop("<=", "k", 2), jidx("u", "k"),
            jop(
                "+", jop("*", "b", jop("max", jidx("R", jop("-", "k", 1)), 0.0)),
                jop("sin", jidx("u", "k")),
                jop("*", -0.25, jidx("R", jop("-", "k", 2)))
            )
        )
    )
    Q = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => ["k"],
        "reduce" => "+",
        "ranges" => Dict{String, Any}("k" => Dict("from" => "cells"), "a" => [0, 3]),
        "filter" => jop("<=", "a", jop("-", "k", 1)),
        "expr" => jop(
            "ifelse", jop("==", "a", 0), jidx("R", "k"),
            jop(
                "*", -0.5, jop(
                    "*", jidx("Q", jop("-", "k", "a")),
                    jop("/", 1.0, jop("+", "a", 1.0))
                )
            )
        )
    )
    lhs = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => ["i"],
        "ranges" => Dict{String, Any}("i" => Dict("from" => "cells")),
        "expr" => Dict{String, Any}(
            "op" => "D", "args" => Any[jidx("u", "i")],
            "wrt" => "t"
        )
    )
    rhs = _rs_faq(
        "i", "cells", jop(
            "-", jop("*", -0.1, jidx("Q", "i")),
            jidx("u", "i")
        )
    )
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "RecurDyn"),
        "index_sets" => Dict("cells" => Dict("kind" => "interval", "size" => n)),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict(
                        "type" => "unknown", "shape" => ["cells"], "units" => "1",
                        "default" => 0.5
                    ),
                    "R" => Dict("type" => "unknown", "shape" => ["cells"], "units" => "1"),
                    "Q" => Dict("type" => "unknown", "shape" => ["cells"], "units" => "1"),
                    "b" => Dict("type" => "parameter", "units" => "1", "default" => 0.6)
                ),
                "equations" => Any[
                    Dict("lhs" => "R", "rhs" => R), Dict("lhs" => "Q", "rhs" => Q),
                    Dict("lhs" => lhs, "rhs" => rhs),
                ]
            )
        )
    )
end

# A static one-variable recurrence with the given body over `steps`.
function _rs_static(body; n::Int = 4, extra = Dict{String, Any}())
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "RecurProbe"),
        "index_sets" => Dict("steps" => Dict("kind" => "interval", "size" => n)),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "s" => merge(
                        Dict{String, Any}(
                            "type" => "unknown",
                            "shape" => ["steps"], "units" => "1"
                        ), extra
                    )
                ),
                "equations" => Any[Dict("lhs" => "s", "rhs" => body)]
            )
        )
    )
end

_rs_tier(prob, name) = only(
    r.tier for r in _RS.compiler_report(prob).rules
        if r.rule == name && r.kind === :observed &&
        !(r.tier in _RS._OUTPUT_TIERS)
)

function _rs_steady_allocs(prob, u)
    du = similar(u)
    prob.f!(du, u, prob.p, 0.0)
    prob.f!(du, u, prob.p, 0.0)
    return @allocated prob.f!(du, u, prob.p, 0.0)
end

# The state Jacobian of the Problem's right-hand side, a column per call at
# one-partial dual numbers of a single type, so the walker compiles once for it.
function _rs_jacobian(prob, u)
    D = ForwardDiff.Dual{Nothing, Float64, 1}
    function column(j)
        dy = zeros(D, length(u))
        prob.f!(dy, D[ForwardDiff.Dual{Nothing}(u[i], Float64(i == j)) for i in eachindex(u)], prob.p, 0.0)
        return ForwardDiff.partials.(dy, 1)
    end
    return reduce(hcat, [column(j) for j in eachindex(u)])
end

@testset "Causal self-reference: the ordered sweep (§4.3.1.1)" begin
    @testset "shared fixture $(basename(path)) under $(c)" for path in _RS_FIXTURES,
            c in (:native, :interpreter)
        results = _require_fixture(path) ? run_inline_tests(path; compiler = c) : nothing
        results === nothing || @test !isempty(results)
        if results === nothing
        elseif _rs_is_fault(path)
            # §5.19.4: the read before the axis is a fault on every assertion,
            # never the laundered value the document pins.
            @test all(r -> !r.passed && r.actual === nothing, results)
            @test all(r -> occursin("E_TREEWALK_RECUR_UNAVAILABLE", r.message), results)
        elseif occursin("float32", basename(path))
            # §5.19.3a: a binary32 fold is refused, never carried in binary64.
            # The build refuses the binary32 variable itself (§5.18.2) before the
            # recurrence is reached.
            @test all(r -> !r.passed, results)
            @test all(
                r -> occursin("float32_unsupported", r.message) &&
                    occursin("Float32", r.message), results
            )
        else
            for r in results
                @test r.passed
            end
        end
    end

    @testset "native and interpreter agree bit for bit on every fixture field" begin
        for path in _RS_FIXTURES
            (occursin("float32", basename(path)) || _rs_is_fault(path)) && continue
            file = load_path(path)
            name, model = only(file.models)
            shaped = [
                k for (k, v) in model.variables
                    if v.shape !== nothing && !isempty(v.shape)
            ]
            fields = Dict{Symbol, Vector{Array{Float64}}}()
            for c in (:native, :interpreter)
                prob = esm_problem(path, (0.0, 1.0); compiler = c)
                fields[c] = [observed_field(prob, k) for k in shaped]
                want = c === :native ? :recurrence_sweep : :interpreter
                # A recurrence group (esm-spec §4.3.1.2) is swept as ONE stacked
                # recurrence; its members are slices of it.
                grouped = reduce(union, _RS.recurrence_groups(model); init = Set{String}())
                for k in shaped
                    k in grouped && continue
                    @test _rs_tier(prob, "$name.$k") === want
                end
                if !isempty(grouped)
                    stacked = [
                        r.tier for r in _RS.compiler_report(prob).rules
                            if startswith(r.rule, "__esm_recurrence_group__") &&
                            r.kind === :observed && !(r.tier in _RS._OUTPUT_TIERS)
                    ]
                    @test !isempty(stacked) && all(==(want), stacked)
                end
            end
            @test map(_rs_bits, fields[:native]) == map(_rs_bits, fields[:interpreter])
        end
    end

    @testset "pointwise join preserves signed zero in both recurrence compilers" begin
        path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "differential", "shaped", "join_both_outputs.esm"
        )
        doc = JSON3.read(read(path, String), Dict{String, Any})
        model = doc["models"]["Probe"]
        model["variables"]["seed"] = Dict("type" => "parameter", "units" => "1", "default" => 0.0)
        delete!(model, "tests")
        equations = Dict(eq["lhs"] => eq["rhs"] for eq in model["equations"])
        equations["left_group"]["value"] = fill(10, 4)
        equations["left_bucket"]["value"] = fill(1, 4)
        equations["right_bucket"]["value"] = fill(1, 3)
        equations["matches"]["expr"] = jop(
            "ifelse", jop("==", "l", 1), jop("-", "seed"),
            jidx("matches", jop("-", "l", 1), "r")
        )
        expected = _rs_bits(repeat([-0.0 0.0 -0.0], 4, 1))
        for compiler in (:native, :interpreter)
            prob = esm_problem(doc, (0.0, 1.0); compiler)
            @test _rs_bits(observed_field(prob, "matches")) == expected
        end
    end

    @testset "every route and both compilers agree on a state-dependent recurrence" begin
        doc = _rs_dynamic(48)
        u = [0.3 + 0.9 * sin(0.37 * i) for i in 1:48]
        got = Dict{Symbol, Any}()
        for c in (:native, :interpreter)
            prob = esm_problem(doc, (0.0, 1.0); compiler = c)
            @test _rs_tier(prob, "M.R") === (c === :native ? :recurrence_sweep : :interpreter)
            @test _rs_tier(prob, "M.Q") === (c === :native ? :recurrence_sweep : :interpreter)
            du = similar(u)
            prob.f!(du, u, prob.p, 0.0)
            # The output-time route, at the same state.
            R = observed_field(prob, "R"; u = u, t = 0.0)
            Q = observed_field(prob, "Q"; u = u, t = 0.0)
            # The per-call fill level is what `du` read (§5.19.3b): cross-route
            # agreement is asserted on VALUES, to the bit.
            @test _rs_bits(du) == _rs_bits((-0.1 .* Q) .- u)
            # And the sweep is the ascending fold, recomputed here by hand.
            Rref = zeros(48)
            for k in 1:48
                Rref[k] = k <= 2 ? u[k] :
                    0.6 * max(Rref[k - 1], 0.0) + sin(u[k]) + -0.25 * Rref[k - 2]
            end
            @test _rs_bits(R) == _rs_bits(Rref)
            got[c] = (du, R, Q)
        end
        @test _rs_bits(got[:native][1]) == _rs_bits(got[:interpreter][1])
        @test _rs_bits(got[:native][3]) == _rs_bits(got[:interpreter][3])
    end

    @testset "derivatives flow through the sweep" begin
        doc = _rs_dynamic(12)
        u = [0.2 + 0.1 * i for i in 1:12]
        Js = Dict{Symbol, Matrix{Float64}}()
        for c in (:native, :interpreter)
            prob = esm_problem(doc, (0.0, 1.0); compiler = c)
            Js[c] = _rs_jacobian(prob, u)
        end
        @test _rs_bits(vec(Js[:native])) == _rs_bits(vec(Js[:interpreter]))
        # A later cell depends on an earlier state through the recurrence.
        @test Js[:native][6, 1] != 0.0
        @test Js[:native][1, 6] == 0.0
    end

    if VERSION >= v"1.12"
        @testset "a steady right-hand-side call allocates nothing" begin
            doc = _rs_dynamic(64)
            u = [0.3 + 0.01 * i for i in 1:64]
            for c in (:native, :interpreter)
                prob = esm_problem(doc, (0.0, 1.0); compiler = c)
                @test _rs_steady_allocs(prob, u) == 0
            end
        end
    end

    @testset "native's sweep is one generated function at every size" begin
        # Every extent, base and stride is run-time data, so two sizes of one
        # document emit the same expression and compile it once.
        gens = Any[]
        for n in (16, 4096)
            insp = _RS.BuildInspection()
            prob = esm_problem(_rs_dynamic(n), (0.0, 1.0); compiler = :native, inspect = insp)
            ctx = _RS._obs_ctx(prob)
            prog = _RS._observed_program!(ctx, "M.R")
            sws = [sw for lv in prog.levels for sw in lv.sweeps]
            @test length(sws) == 1
            push!(gens, typeof(only(sws).gen))
        end
        @test gens[1] !== Nothing
        @test gens[1] === gens[2]
    end

    @testset "an unpublished or out-of-frame self-read is a fault, never a number" begin
        # `max(·, 0)` in the body would launder a NaN sentinel into a plausible
        # number (§5.19.4), so the unguarded read must raise.
        unguarded = _rs_static(
            _rs_faq(
                "k", "steps",
                jop("+", jop("max", jidx("s", jop("-", "k", 1)), 0.0), 1.0)
            )
        )
        # A straddling lag (§4.3.1.1 "Admitted lag") whose `a = 0` term is NOT
        # guarded away: it reads the cell being written.
        straddle = _rs_static(
            Dict{String, Any}(
                "op" => "faq", "args" => Any[],
                "output_idx" => ["k"], "reduce" => "+",
                "ranges" => Dict{String, Any}("k" => Dict("from" => "steps"), "a" => [0, 1]),
                "expr" => jop(
                    "ifelse", jop("<=", "k", 1), 1.0,
                    jidx("s", jop("-", "k", "a"))
                )
            )
        )
        for (doc, what) in (
                (unguarded, "outside the recurrence's frame"),
                (straddle, "has not been published"),
            )
            for c in (:native, :interpreter)
                prob = esm_problem(doc, (0.0, 1.0); compiler = c)
                err = try
                    du = similar(prob.u0)
                    prob.f!(du, prob.u0, prob.p, 0.0)
                    nothing
                catch e
                    e
                end
                @test err isa _RS.TreeWalkError
                @test err.code == "E_TREEWALK_RECUR_UNAVAILABLE"
                @test occursin(what, err.detail)
                err2 = try
                    observed_field(prob, "s")
                    nothing
                catch e
                    e
                end
                @test err2 isa _RS.TreeWalkError
                @test err2.code == "E_TREEWALK_RECUR_UNAVAILABLE"
            end
            results = run_inline_tests(
                load_string(
                    JSON3.write(
                        merge(
                            doc,
                            Dict(
                                "models" => Dict(
                                    "M" => merge(
                                        doc["models"]["M"],
                                        Dict(
                                            "tests" => Any[
                                                Dict(
                                                    "id" => "t",
                                                    "time_span" => Dict("start" => 0.0, "end" => 0.0),
                                                    "assertions" => Any[
                                                        Dict(
                                                            "variable" => "s", "time" => 0.0,
                                                            "expected" => 1.0, "coords" => Dict("steps" => 2)
                                                        ),
                                                    ]
                                                ),
                                            ]
                                        )
                                    )
                                )
                            )
                        )
                    )
                )
            )
            @test length(results) == 1
            @test !results[1].passed
            @test occursin("E_TREEWALK_RECUR_UNAVAILABLE", results[1].message)
        end
    end

    @testset "a binary32 recurrence is refused by name under both compilers" begin
        doc = _rs_static(
            _rs_faq(
                "k", "steps", jop(
                    "ifelse", jop("<=", "k", 1), 0.1,
                    jop("+", jidx("s", jop("-", "k", 1)), 0.1)
                )
            );
            extra = Dict{String, Any}("element_type" => "Float32")
        )
        file = load_string(JSON3.write(doc))
        @test file.models["M"].variables["s"].element_type == "Float32"
        # The declaration survives a round trip.
        @test occursin("\"element_type\"", JSON3.write(_RS.serialize_esm_file(file)))
        for c in (:native, :interpreter)
            err = try
                esm_problem(doc, (0.0, 1.0); compiler = c)
                nothing
            catch e
                e
            end
            @test err isa _RS.TreeWalkError
            @test err.code == _RS.ERROR_CODES.FLOAT32_UNSUPPORTED
            @test occursin("Float32", err.detail)
        end
    end

    @testset "build inspection reports what the shared manifest pins" begin
        # The same four facts Rust's build inspection reports, pinned once in
        # tests/conformance/recurrence/manifest.json for both bindings.
        n = 0
        for fx in _RS_MANIFEST.fixtures
            haskey(fx, :inspection) || continue
            path = joinpath(TESTUTILS_REPO_ROOT, "tests", String(fx.path))
            for c in (:native, :interpreter)
                insp = _RS.BuildInspection()
                esm_problem(path, (0.0, 1.0); compiler = c, inspect = insp)
                got = sort!(
                    [
                        (last(split(r.var, '.')), r.axis, r.max_lag, r.lag_proven)
                            for r in insp.recurrences
                    ]
                )
                want = sort!(
                    [
                        (String(w.var), String(w.axis), Int(w.max_lag), Bool(w.lag_proven))
                            for w in fx.inspection
                    ]
                )
                @test got == want
                @test all(r -> 1 <= r.slices <= r.cells, insp.recurrences)
            end
            n += 1
        end
        @test n >= 10
    end

    @testset "a recorded build raises the sweep's own refusal" begin
        # A forward self-read is not well founded. Built as the out-of-place
        # product, the sweep's own refusal (the rule, by name) comes first;
        # recording the build's products (as every build does) must not swap
        # in the axis analysis's code.
        file = load_string(
            JSON3.write(
                _rs_static(
                    _rs_faq(
                        "k", "steps", jop(
                            "ifelse", jop(">=", "k", 4), 0.1,
                            jop("+", jidx("s", jop("+", "k", 1)), 0.1)
                        )
                    )
                )
            )
        )
        err = try
            _RS.Internal.build(file; form = :oop)
            nothing
        catch e
            e
        end
        @test err isa _RS.TreeWalkError
        @test err.code == _RS.ERROR_CODES.COMPILER_REFUSED_RULE
    end

    @testset "build inspection reports the sweep's own extents" begin
        # Rank 1 over `{"from": "cells"}` ranges, two recurrences.
        insp = _RS.BuildInspection()
        esm_problem(_rs_dynamic(7), (0.0, 1.0); inspect = insp)
        @test [(last(split(r.var, '.')), r.slices, r.cells) for r in insp.recurrences] ==
            [("Q", 7, 7), ("R", 7, 7)]
        # Rank 2, folding along its second axis: 6 positions of 64 cells each.
        path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "fixtures", "recurrence",
            "10_recurrence_slice_batch.esm"
        )
        insp = _RS.BuildInspection()
        esm_problem(path, (0.0, 1.0); inspect = insp)
        r = only(insp.recurrences)
        @test (r.axis, r.slices, r.cells) == ("k", 6, 384)
    end

    @testset "max_lag bounds the bounded reads; lag_proven says whether that is all" begin
        # `k - 1` has a static lag; `k - m` (a parameter) has none.
        doc = _rs_static(
            _rs_faq(
                "k", "steps", jop(
                    "ifelse", jop("<=", "k", 1), 0.1,
                    jop(
                        "+", jidx("s", jop("-", "k", 1)),
                        jop("*", 0.5, jidx("s", jop("-", "k", "m")))
                    )
                )
            )
        )
        doc["models"]["M"]["variables"]["m"] =
            Dict{String, Any}("type" => "parameter", "units" => "1", "default" => 1.0)
        insp = _RS.BuildInspection()
        esm_problem(_rs_with_state(doc, "s", 1), (0.0, 1.0); inspect = insp)
        r = only(insp.recurrences)
        @test (r.max_lag, r.lag_proven) == (1, false)
    end

    @testset "a lane program refuses a recurrence along a lane set once, as a lane read" begin
        prog = rhs_program(esm_problem(_rs_dynamic(6), (0.0, 1.0)))
        err = try
            lanes(prog, :cells, ["cells"])
            nothing
        catch e
            e
        end
        @test err isa _RS.TreeWalkError
        @test err.code == _RS.ERROR_CODES.COMPILER_REFUSED_RULE
        @test occursin("leaves the cell", err.detail)
        @test !occursin("decomposed", err.detail)
    end

    @testset "the slice fixture agrees on every route, to its pinned bits" begin
        # Fixture 10 is rank 2 and folds along its SECOND axis, over 64 cells
        # per slice; a fused multiply-add would change the last bit at 128 of
        # its 384 cells. Each route is checked against the document's own
        # pinned values, not merely against the other routes.
        path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "fixtures", "recurrence",
            "10_recurrence_slice_batch.esm"
        )
        raw = JSON3.read(read(path, String), Dict{String, Any})
        tests = raw["models"]["RecurrenceSliceBatch"]["tests"]
        pinned = [
            (Int(a["coords"]["cells"]), Int(a["coords"]["steps"]), Float64(a["expected"]))
                for t in tests for a in t["assertions"]
        ]
        dyn = _rs_with_state(raw, "V", 2)
        fields = Dict{Symbol, Vector{Float64}}()
        for c in (:native, :interpreter)
            # The build-time route: the state-free document.
            V0 = observed_field(esm_problem(path, (0.0, 1.0); compiler = c), "V")
            @test size(V0) == (64, 6)
            # The per-call route: a right-hand side that reads the recurrence.
            prob = esm_problem(dyn, (0.0, 1.0); compiler = c)
            @test _rs_tier(prob, "RecurrenceSliceBatch.V") ===
                (c === :native ? :recurrence_sweep : :interpreter)
            du = similar(prob.u0)
            prob.f!(du, prob.u0, prob.p, 0.0)
            V1 = observed_field(prob, "V"; u = prob.u0, t = 0.0)
            @test size(V1) == (64, 6)
            for (j, k, v) in pinned
                @test _rs_bits([V0[j, k]]) == _rs_bits([v])
                @test _rs_bits([V1[j, k]]) == _rs_bits([v])
            end
            @test _rs_bits(du) == _rs_bits([-0.5 * prob.u0[1] + 1.0e-3 * V1[1, 1]])
            fields[c] = vec(V1)
        end
        @test _rs_bits(fields[:native]) == _rs_bits(fields[:interpreter])
    end

    @testset "a Thomas solve through three chained recurrences differentiates" begin
        # tests/conformance/compiled_rhs/fixtures/recurrence_thomas_rhs.esm:
        # D(x) = -A⁻¹x by forward elimination and a back substitution written
        # as an ascending recurrence on the reversed axis. Linear, so the
        # Jacobian is -A⁻¹ exactly.
        path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "conformance", "compiled_rhs", "fixtures",
            "recurrence_thomas_rhs.esm"
        )
        n = 6
        A = zeros(n, n)
        for k in 1:n
            A[k, k] = 4.0 + 0.5 * k
            k > 1 && (A[k, k - 1] = -1.0)
            k < n && (A[k, k + 1] = -1.5)
        end
        x = [0.3 + 0.2 * sin(1.7 * i) for i in 1:n]
        Js = Dict{Symbol, Matrix{Float64}}()
        for c in (:native, :interpreter)
            prob = esm_problem(path, (0.0, 1.0); compiler = c)
            f(y, u) = prob.f!(y, u, prob.p, 0.0)
            du = zeros(n)
            f(du, x)
            @test du ≈ -(A \ x) rtol = 1.0e-13
            J = _rs_jacobian(prob, x)
            # Central differences, column by column.
            h = 1.0e-6
            Jfd = zeros(n, n)
            for i in 1:n
                xp = copy(x); xp[i] += h
                xm = copy(x); xm[i] -= h
                yp = zeros(n); ym = zeros(n)
                f(yp, xp); f(ym, xm)
                Jfd[:, i] = (yp .- ym) ./ (2h)
            end
            @test isapprox(J, Jfd; rtol = 1.0e-8)
            @test isapprox(J, -inv(A); rtol = 1.0e-12)
            Js[c] = J
        end
        @test _rs_bits(vec(Js[:native])) == _rs_bits(vec(Js[:interpreter]))
    end

    @testset "a range-restricted program sweeps the block it holds" begin
        # A column recurrence R[i,k] along the uncut axis z, over 8 columns cut
        # along x: each tile sweeps only the columns it needs, and its owned
        # rows equal the whole-domain program's to the bit. Along the cut axis
        # the sweep would need every earlier position, so it is refused.
        nx, nz = 8, 5
        function coldoc(along_x::Bool)
            rr = Dict("i" => Dict("from" => "x"), "k" => Dict("from" => "z"))
            body = along_x ?
                jop(
                    "ifelse", jop("<=", "i", 1), jidx("u", 1, "k"),
                    jop(
                        "+", jop("*", 0.5, jidx("R", jop("-", "i", 1), "k")),
                        jidx("u", "i", "k")
                    )
                ) :
                jop(
                    "ifelse", jop("<=", "k", 1), jidx("u", "i", 1),
                    jop(
                        "+", jop("*", 0.5, jidx("R", "i", jop("-", "k", 1))),
                        jidx("u", "i", "k")
                    )
                )
            faq2(e) = Dict{String, Any}(
                "op" => "faq", "args" => Any[], "output_idx" => ["i", "k"],
                "ranges" => rr, "expr" => e
            )
            return Dict{String, Any}(
                "esm" => "2.0.0", "metadata" => Dict("name" => "RecurTile"),
                "index_sets" => Dict(
                    "x" => Dict("kind" => "interval", "size" => nx),
                    "z" => Dict("kind" => "interval", "size" => nz)
                ),
                "models" => Dict(
                    "M" => Dict(
                        "variables" => Dict(
                            "u" => Dict(
                                "type" => "unknown", "shape" => ["x", "z"],
                                "units" => "1", "default" => 1.0
                            ),
                            "R" => Dict("type" => "unknown", "shape" => ["x", "z"], "units" => "1")
                        ),
                        "equations" => Any[
                            Dict("lhs" => "R", "rhs" => faq2(body)),
                            Dict(
                                "lhs" => faq2(
                                    Dict{String, Any}(
                                        "op" => "D", "args" => Any[jidx("u", "i", "k")],
                                        "wrt" => "t"
                                    )
                                ),
                                "rhs" => faq2(jop("-", jidx("R", "i", "k")))
                            ),
                        ]
                    )
                )
            )
        end
        dec = Decomposition(axes = ["x" => (period = nothing,)])
        u = [0.5 + 0.37 * sin(j) for j in 1:(nx * nz)]
        prob = esm_problem(coldoc(false), (0.0, 1.0))
        prog = rhs_program(prob)
        G = fill(NaN, nx * nz)
        rhs!(G, prog, rhs_workspace(prog), u, Float64[], prob.p, 0.0, default_forcing_set(prog))
        du = similar(u)
        prob.f!(du, u, prob.p, 0.0)
        @test _rs_bits(G) == _rs_bits(du)
        for (ow, st) in ((3:5, 2:6), (1:4, 1:5), (6:8, 5:8))
            t = restrict(prog, dec; owned = ("x" => ow,), storage = ("x" => st,))
            b = only(tile_layout(t).u)
            uS = fill(NaN, tile_layout(t).n_u)
            for c in CartesianIndices(Tuple(b.storage))
                uS[_RS._tile_slot(b, Tuple(c))] = u[(c[2] - 1) * nx + c[1]]
            end
            duS = fill(NaN, length(uS))
            rhs!(duS, t, rhs_workspace(t), uS, Float64[], prob.p, 0.0, default_forcing_set(t))
            @test all(
                c -> _rs_bits([duS[_RS._tile_slot(b, Tuple(c))]]) ==
                    _rs_bits([G[(c[2] - 1) * nx + c[1]]]),
                CartesianIndices(Tuple(b.owned))
            )
        end
        xprog = rhs_program(esm_problem(coldoc(true), (0.0, 1.0)))
        for f in (
                () -> halo(xprog, dec),
                () -> restrict(xprog, dec; owned = ("x" => 3:5,), storage = ("x" => 2:6,)),
            )
            err = try
                f()
                nothing
            catch e
                e
            end
            @test err isa _RS.SimulateError
            @test err.code == _RS.ERROR_CODES.RANGE_GLOBAL_LOCALITY
            @test occursin("causal recurrence", err.msg)
        end
    end

    @testset "the out-of-place product refuses a recurrence by name" begin
        path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "fixtures", "recurrence",
            "01_recurrence_doubling.esm"
        )
        err = try
            _RS.Internal.build(path; form = :oop)
            nothing
        catch e
            e
        end
        @test err isa _RS.TreeWalkError
        @test err.code == _RS.ERROR_CODES.COMPILER_REFUSED_RULE
        @test occursin("refuses 'RecurrenceDoubling.s'", err.detail)
        @test occursin("out-of-place", err.detail)
        # The rule is a field, not something a caller parses out of the text.
        @test err.rule == "RecurrenceDoubling.s"
    end
end
