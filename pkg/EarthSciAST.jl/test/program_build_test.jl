# `esm_problem(…; program_build = true)`: the Problem's right-hand side is its
# whole-model program, lowered once, and `rhs_program` returns that program.
# Its evaluations are the ones a program built the default way gives.

using Test
include("testutils.jl")
using Random
using EarthSciAST
using DiffEqCallbacks, SciMLBase     # the discrete providers' refresh callback
import OrdinaryDiffEqTsit5 as ODE

# A 2-D diffusion `u` forced by a gridded `F` (a live buffer), and a 0-d `y`
# driven by one cell of `F` and a parameter.
function _pbt_doc(nx::Int, ny::Int)
    u(i, j) = jidx("u", i, j)
    lap = jop(
        "+", u(jop("-", "i", 1), "j"), u(jop("+", "i", 1), "j"),
        u("i", jop("-", "j", 1)), u("i", jop("+", "j", 1)),
        jop("*", -4, u("i", "j"))
    )
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
        "ranges" => Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y")),
        "expr" => e
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pbt"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => nx),
            "y" => Dict("kind" => "interval", "size" => ny)
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x", "y"], "default" => 1.0),
                    "y" => Dict("type" => "unknown", "default" => 0.5),
                    "F" => Dict("type" => "parameter", "shape" => ["x", "y"]),
                    "k" => Dict("type" => "parameter", "default" => 0.25)
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => faq(Dict("op" => "D", "args" => Any[u("i", "j")], "wrt" => "t")),
                        "rhs" => faq(
                            jop(
                                "+", jop("*", "k", lap),
                                jop("*", jidx("F", "i", "j"), jop("exp", jop("*", -1, "t")))
                            )
                        )
                    ),
                    Dict(
                        "lhs" => jop("D", "y"),
                        "rhs" => jop("-", jop("*", "k", jidx("F", 2, 3)), "y")
                    ),
                ]
            )
        )
    )
end

_pbt_bits(x) = reinterpret(UInt64, x)

@testset "whole programs retain setup and initialization dependencies" begin
    cases = [
        ("valid", "faq", "join_on_data_columns.esm"),
        ("valid", "faq", "join_on_self_join.esm"),
        ("valid", "faq", "join_on_self_join_syms.esm"),
        ("conformance", "native_model_shapes", "fixtures", "join_on_computed_key_dynamic.esm"),
        ("conformance", "native_model_shapes", "fixtures", "join_on_parameter_key_dynamic.esm"),
        ("conformance", "scaling", "fixtures", "join_keyed", "join_keyed_N100.esm"),
        ("conformance", "scaling", "fixtures", "ragged_contraction", "ragged_contraction_N100.esm"),
        ("conformance", "value_invention_geometry", "fixtures", "edge_enumeration_ode.esm"),
        ("conformance", "pde_inline_array_overrides", "fixtures", "column_array_overrides.esm"),
        ("conformance", "pde_inline_array_overrides", "fixtures", "slab_array_overrides_rank2.esm"),
    ]
    @testset "$(last(parts)) with $compiler" for parts in cases, compiler in (:native, :interpreter)
        path = joinpath(TESTUTILS_REPO_ROOT, "tests", parts...)
        prob = esm_problem(path, (0.0, 1.0); compiler)
        prog = rhs_program(prob)
        expected = similar(prob.u0)
        got = similar(prob.u0)
        prob.f!(expected, prob.u0, prob.p, 0.0)
        rhs!(
            got, prog, rhs_workspace(prog), prob.u0, Float64[], parameter_vector(prog),
            0.0, default_forcing_set(prog)
        )
        @test isequal(got, expected)
    end
end

@testset "program_build" begin
    nx, ny = 7, 5
    F = reshape(collect(range(0.5, 2.0; length = nx * ny)), nx, ny)
    for c in (:native, :interpreter)
        @testset "$c" begin
            base = esm_problem(
                _pbt_doc(nx, ny), (0.0, 1.0); compiler = c,
                param_arrays = Dict("M.F" => copy(F))
            )
            shared = esm_problem(
                _pbt_doc(nx, ny), (0.0, 1.0); compiler = c,
                param_arrays = Dict("M.F" => copy(F)), program_build = true
            )
            prog0 = rhs_program(base)
            prog = rhs_program(shared)
            # The Problem holds its program: no second build.
            @test rhs_program(shared) === prog
            @test shared.f! === prog.f!

            @test shared.u0 == base.u0
            @test Dict(shared.var_map) == Dict(base.var_map)
            @test n_states(prog) == n_states(prog0)
            @test state_layout(prog) == state_layout(prog0)
            @test tile_layout(prog).n_aux == tile_layout(prog0).n_aux
            @test [s.name for s in parameters(prog)] == [s.name for s in parameters(prog0)]
            @test [(s.name, s.kind, s.shape) for s in forcing_slots(prog)] ==
                [(s.name, s.kind, s.shape) for s in forcing_slots(prog0)]

            rng = Xoshiro(7)
            n = n_states(prog)
            aux = zeros(tile_layout(prog).n_aux)
            ws, ws0 = rhs_workspace(prog), rhs_workspace(prog0)
            fs, fs0 = default_forcing_set(prog), default_forcing_set(prog0)
            pv, pv0 = parameter_vector(prog), parameter_vector(prog0)
            @test pv == pv0
            for t in (0.0, 0.3)
                u = 0.5 .+ rand(rng, n)
                du, du0 = zeros(n), zeros(n)
                rhs!(du, prog, ws, u, aux, pv, t, fs)
                rhs!(du0, prog0, ws0, u, aux, pv0, t, fs0)
                @test _pbt_bits.(du) == _pbt_bits.(du0)
                # The Problem's own `f!` evaluates the same right-hand side.
                dp, dp0 = zeros(n), zeros(n)
                shared.f!(dp, u, shared.p, t)
                base.f!(dp0, u, base.p, t)
                @test _pbt_bits.(dp) == _pbt_bits.(dp0)
            end
            if c === :native
                u = 0.5 .+ rand(rng, n)
                du = zeros(n)
                rhs!(du, prog, ws, u, aux, pv, 0.1, fs)
                @test (@allocated rhs!(du, prog, ws, u, aux, pv, 0.1, fs)) == 0
            end
            # A derived program still builds from the shared one's seed.
            sel = select(prog)
            sel0 = select(prog0)
            u = 0.5 .+ rand(rng, n)
            du, du0 = zeros(n), zeros(n)
            rhs!(du, sel, rhs_workspace(sel), u, aux, pv, 0.2, default_forcing_set(sel))
            rhs!(du0, sel0, rhs_workspace(sel0), u, aux, pv0, 0.2, default_forcing_set(sel0))
            @test _pbt_bits.(du) == _pbt_bits.(du0)
        end
    end
end

# A discrete provider: one field per refresh tick, counting its samples.
mutable struct _PbtDiscrete
    times::Vector{Float64}
    fields::Dict{Float64, Vector{Float64}}
    n::Int
end
EarthSciAST.provider_refresh_times(p::_PbtDiscrete) = p.times
EarthSciAST.provider_sample(p::_PbtDiscrete, t::Real; selection = nothing) =
    (p.n += 1; p.fields[Float64(t)])

# A const provider, counting its samples.
mutable struct _PbtConst
    arr::Vector{Float64}
    n::Int
end
EarthSciAST.provider_refresh_times(::_PbtConst) = Float64[]
EarthSciAST.provider_sample(p::_PbtConst, ::Real; selection = nothing) = (p.n += 1; p.arr)

@testset "program_build: remake, sinks and re-lowerings" begin
    nx, ny = 7, 5
    F = reshape(collect(range(0.5, 2.0; length = nx * ny)), nx, ny)
    base = esm_problem(_pbt_doc(nx, ny), (0.0, 1.0); param_arrays = Dict("M.F" => copy(F)))
    shared = esm_problem(
        _pbt_doc(nx, ny), (0.0, 1.0); param_arrays = Dict("M.F" => copy(F)),
        program_build = true
    )
    @test shared.param_classes == base.param_classes
    @test shared.param_classes["M.k"] === :numeric
    prog = rhs_program(shared)

    # A re-lowering of the Problem's program writes into none of the Problem's
    # build sinks: a class it records stays as it was.
    @test EarthSciAST._relower_options(prog.front[3], EarthSciAST._problem_plan(prog)).param_classes === nothing
    @test EarthSciAST._relower_options(prog.front[3], EarthSciAST._problem_plan(prog)).products === nothing
    classes = copy(shared.param_classes)
    shared.param_classes["M.k"] = :pbt_sentinel
    # (`halo`, `restrict` and `lanes` re-lower through `_relower`; this model's
    # 0-d `y` has global locality, so it is re-lowered directly.)
    EarthSciAST._relower(
        prog, EarthSciAST._CaptureSpec(Ref{Any}(nothing), EarthSciAST._ProgramMemo())
    )
    @test shared.param_classes["M.k"] === :pbt_sentinel
    shared.param_classes["M.k"] = classes["M.k"]
    @test shared.param_classes == classes

    # `remake` takes the same overrides as on a default Problem, and the
    # program of the remade Problem, evaluated at its `p`, is its `f!`.
    rb, rs = EarthSciAST.remake(base; p = Dict("M.k" => 0.7)),
        EarthSciAST.remake(shared; p = Dict("M.k" => 0.7))
    @test rs.p == rb.p
    @test_throws Exception EarthSciAST.remake(shared; p = Dict("M.F" => 1.0))
    @test_throws Exception EarthSciAST.remake(base; p = Dict("M.F" => 1.0))
    n = n_states(prog)
    u = collect(range(0.6, 1.4; length = n))
    for r in (rb, rs)
        pr = rhs_program(r)
        @test parameters(pr) == parameters(prog)
        du, g = zeros(n), zeros(n)
        rhs!(du, pr, rhs_workspace(pr), u, Float64[], r.p, 0.3, default_forcing_set(pr))
        r.f!(g, u, r.p, 0.3)
        @test _pbt_bits.(du) == _pbt_bits.(g)
    end
    gb, gs = zeros(n), zeros(n)
    rb.f!(gb, u, rb.p, 0.3)
    rs.f!(gs, u, rs.p, 0.3)
    @test _pbt_bits.(gs) == _pbt_bits.(gb)

    # A program build has no discrete-cadence cut to fill a materializer with;
    # the refusal comes before the input is read.
    err = try
        esm_problem(
            "/nonexistent/pbt.esm", (0.0, 1.0); program_build = true,
            materialize_out = EarthSciAST.DiscreteMaterializer()
        )
        nothing
    catch e
        e
    end
    @test err isa SimulateError && occursin("materialize_out", sprint(showerror, err))
end

@testset "program_build: providers" begin
    fixture = joinpath(@__DIR__, "fixtures", "refresh", "coupled_forced.esm")
    mk() = Dict{String, Any}(
        "src" => _PbtDiscrete(
            [1.0, 2.0],
            Dict(0.0 => [1.0, 1.0, 1.0], 1.0 => [2.0, 2.0, 2.0], 2.0 => [3.0, 3.0, 3.0]), 0
        ),
        "scale" => _PbtConst([1.0, 2.0, 3.0], 0)
    )
    pv0, pv = mk(), mk()
    base = esm_problem(fixture, (0.0, 3.0); providers = pv0)
    shared = esm_problem(fixture, (0.0, 3.0); providers = pv, program_build = true)
    prog = rhs_program(shared)
    # Each provider is sampled once, at construction: the program is built
    # from those samples.
    @test pv["scale"].n == 1
    @test pv["src"].n == 1
    @test rhs_program(shared) === prog
    fs0 = default_forcing_set(rhs_program(base))
    @test default_forcing_set(prog).bufs == fs0.bufs
    @test any(==([1.0, 1.0, 1.0]), fs0.bufs)

    # A refresh writes the live buffers in place (here the re-seed of a run
    # starting at t = 1); `rhs_program` then holds the forcing as it is now,
    # as a default-built Problem's does.
    EarthSciAST._prepare_run!(base, 1.0)
    EarthSciAST._prepare_run!(shared, 1.0)
    prog1, prog01 = rhs_program(shared), rhs_program(base)
    fs1 = default_forcing_set(prog1)
    @test prog1 !== prog
    @test prog1.f! === shared.f!
    @test fs1.bufs == default_forcing_set(prog01).bufs
    @test any(==([2.0, 2.0, 2.0]), fs1.bufs)
    @test default_forcing_set(prog).bufs == fs0.bufs
    @test rhs_program(shared) === prog1
    @test default_forcing_set(select(prog1)) === fs1

    n = n_states(prog1)
    u = collect(range(0.1, 1.0; length = n))
    aux = zeros(tile_layout(prog1).n_aux)
    du, du0, dp = zeros(n), zeros(n), zeros(n)
    rhs!(du, prog1, rhs_workspace(prog1), u, aux, parameter_vector(prog1), 1.5, fs1)
    rhs!(
        du0, prog01, rhs_workspace(prog01), u, aux, parameter_vector(prog01), 1.5,
        default_forcing_set(prog01)
    )
    @test _pbt_bits.(du) == _pbt_bits.(du0)
    shared.f!(dp, u, shared.p, 1.5)
    @test _pbt_bits.(dp) == _pbt_bits.(du)
    ws = rhs_workspace(prog1)
    pvec = parameter_vector(prog1)
    rhs!(du, prog1, ws, u, aux, pvec, 1.5, fs1)
    @test (@allocated rhs!(du, prog1, ws, u, aux, pvec, 1.5, fs1)) == 0
end

# Externally fed parameters (a scalar `s`, a shaped `E`) with observeds over
# them: a program reads both from live buffers, the default build folds them.
function _pbt_fed_doc(n::Int)
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "x")), "expr" => e
    )
    fed(fv) = Dict("kind" => "data", "source" => "met", "from" => Dict("file_variable" => fv))
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pbt_fed"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => n)),
        "data_sources" => Dict(
            "met" => Dict("kind" => "grid", "source" => Dict("url_template" => "file:///met.nc"))
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0),
                    "y" => Dict("type" => "unknown", "default" => 0.0),
                    "s" => Dict(
                        "type" => "parameter", "shape" => Any[], "default" => 2.0,
                        "update" => fed("s")
                    ),
                    "E" => Dict(
                        "type" => "parameter", "shape" => ["x"], "default" => 0.5,
                        "update" => fed("E")
                    ),
                    "k" => Dict("type" => "parameter", "default" => 0.25),
                    "o" => Dict("type" => "unknown"),
                    "g" => Dict("type" => "unknown", "shape" => ["x"])
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => faq(Dict("op" => "D", "args" => Any[jidx("u", "i")], "wrt" => "t")),
                        "rhs" => faq(
                            jop(
                                "-", jop("*", "s", jidx("E", "i")),
                                jop("*", "k", jidx("u", "i"))
                            )
                        )
                    ),
                    Dict("lhs" => jop("D", "y"), "rhs" => jop("*", "o", "k")),
                    Dict("lhs" => "o", "rhs" => jop("+", jop("*", "s", "k"), "y")),
                    Dict(
                        "lhs" => faq(jidx("g", "i")),
                        "rhs" => faq(jop("*", "s", jidx("E", "i")))
                    ),
                ]
            )
        )
    )
end

@testset "program_build: observed fields over fed parameters" begin
    n = 4
    for c in (:native, :interpreter)
        @testset "$c" begin
            base = esm_problem(_pbt_fed_doc(n), (0.0, 1.0); compiler = c)
            shared = esm_problem(_pbt_fed_doc(n), (0.0, 1.0); compiler = c, program_build = true)
            # The documented difference: a fed parameter is a live buffer of
            # the program, so it is not in `p` and is `:forcing`.
            @test keys(shared.p) == (Symbol("M.k"),)
            @test shared.param_classes["M.s"] === :forcing
            @test shared.param_classes["M.k"] === base.param_classes["M.k"]
            u = [0.3, 0.5, 0.7, 0.9, 1.1]
            @test observed_field(shared, "M.g") == observed_field(base, "M.g")
            for name in ("M.o", "M.g")
                @test observed_field(shared, name; u = u, t = 0.2) ==
                    observed_field(base, name; u = u, t = 0.2)
            end
            rb = EarthSciAST.remake(base; p = Dict("M.k" => 0.7))
            rs = EarthSciAST.remake(shared; p = Dict("M.k" => 0.7))
            @test observed_field(rs, "M.o"; u = u, t = 0.2) ==
                observed_field(rb, "M.o"; u = u, t = 0.2)
            @test shared.n_equations == base.n_equations
        end
    end
end

# A field `ic` whose right-hand side reads an observed that no equation of
# motion reads: the whole-model program's selection keeps that observed, so
# the program build evaluates the `ic` as the default build does
# (esm-spec §11.4.2). Bare and `faq` spellings.
function _pbt_ic_observed_doc(faq_ic::Bool)
    ic_rhs = faq_ic ? Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
            "ranges" => Dict("i" => Dict("from" => "lev"), "j" => Dict("from" => "bin")),
            "expr" => Dict("op" => "index", "args" => Any["aw0", "i"])
        ) : "aw0"
    return Dict{String, Any}(
        "esm" => "2.5.0",
        "metadata" => Dict("name" => "m"),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => 2),
            "bin" => Dict("kind" => "interval", "size" => 3)
        ),
        "models" => Dict(
            "K" => Dict(
                "variables" => Dict(
                    "aw" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                    "aw0" => Dict("type" => "unknown", "shape" => ["lev"]),
                    "rh" => Dict("type" => "parameter", "shape" => ["lev"], "default" => [90.0, 80.0])
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["aw"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
                            "ranges" => Dict("i" => Dict("from" => "lev"), "j" => Dict("from" => "bin")),
                            "expr" => Dict("op" => "-", "args" => Any[Dict("op" => "index", "args" => Any["aw", "i", "j"])])
                        )
                    ),
                    Dict("lhs" => Dict("op" => "ic", "args" => ["aw"]), "rhs" => ic_rhs),
                    Dict(
                        "lhs" => "aw0",
                        "rhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                            "ranges" => Dict("i" => Dict("from" => "lev")),
                            "expr" => Dict("op" => "*", "args" => Any[0.01, Dict("op" => "index", "args" => Any["rh", "i"])])
                        )
                    ),
                ]
            )
        )
    )
end

@testset "program_build: a field ic that reads an observed" begin
    for faq_ic in (false, true)
        base = esm_problem(_pbt_ic_observed_doc(faq_ic), (0.0, 1.0); compiler = :native)
        shared = esm_problem(_pbt_ic_observed_doc(faq_ic), (0.0, 1.0); compiler = :native, program_build = true)
        @test shared.u0 == base.u0 == [0.9, 0.8, 0.9, 0.8, 0.9, 0.8]
    end
end

# The same with `aw0` filed as a state, as a system built outside `flatten`
# may file a name a bare equation defines (EarthSciIntegrator's derived
# documents): with no `D` equation it is an observed all the same, so the
# selection does not refuse the `ic` as reading a state.
@testset "program_build: a field ic that reads an algebraically defined state" begin
    flat = EarthSciAST.flatten(EarthSciAST.load_document(_pbt_ic_observed_doc(false)))
    obs = copy(flat.observed_variables)
    states = copy(flat.state_variables)
    states["K.aw0"] = pop!(obs, "K.aw0")
    filed = EarthSciAST.FlattenedSystem(flat; state_variables = states, observed_variables = obs)
    shared = esm_problem(filed, (0.0, 1.0); compiler = :native, program_build = true)
    @test shared.u0 == [0.9, 0.8, 0.9, 0.8, 0.9, 0.8]
    # The classification the selection reads is the one `compiler = :mtk`
    # refuses by (`_refuse_flat_ic_trajectory_reads`), so that compiler does
    # not refuse an initialization equation reading `aw0` either.
    # ModelingToolkit is not loaded here; the refusal is the function its
    # compiler calls.
    E = EarthSciAST
    init = E.Equation[E.Equation(E.OpExpr("ic", E.ASTExpr[E.VarExpr("K.aw")]), E.VarExpr("K.aw0"))]
    @test E._algebraic_states(filed) == Set(["K.aw0"])
    @test E._refuse_flat_ic_trajectory_reads(E.FlattenedSystem(filed; initialization_equations = init)) === nothing
    # A derivative of `aw0` in a form no pass names keeps it a state, so the
    # equation reading it is refused as reading a trajectory.
    odd = E.OpExpr("*", E.ASTExpr[E.NumExpr(2.0), E.OpExpr("D", E.ASTExpr[E.VarExpr("K.aw0")]; wrt = "t")])
    diffed = E.FlattenedSystem(
        filed; equations = E.Equation[filed.equations; E.Equation(odd, E.NumExpr(0.0))],
        equation_contributions = [
            filed.equation_contributions; [[E.Contribution(E.NumExpr(0.0), E.TermOrigin[])]]
        ],
        initialization_equations = init
    )
    @test isempty(E._algebraic_states(diffed))
    @test_throws E.SimulateError E._refuse_flat_ic_trajectory_reads(diffed)
end

# A field `ic(aw) ~ aw0` whose observed `aw0 = rh * c` over `lev` is written
# elementwise (no `faq`), over parameters (EarthSciAST#841): `aw` over
# `lev × bin` (the start repeats along `bin`) or over `lev`, `aw0`'s own shape,
# at any sizes, size-1 index sets included. `elementwise = false` writes `aw0`
# as the `faq` it denotes, the control.
function _pbt_ic_elementwise_doc(nlev::Int, nbin::Int, rh::Vector{Float64}; with_bin::Bool, elementwise::Bool = true)
    shape = with_bin ? Any["lev", "bin"] : Any["lev"]
    idx = with_bin ? Any["i", "j"] : Any["i"]
    ranges = with_bin ? Dict("i" => Dict("from" => "lev"), "j" => Dict("from" => "bin")) :
        Dict("i" => Dict("from" => "lev"))
    aw0 = elementwise ? jop("*", "rh", "c") : Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
            "ranges" => Dict("i" => Dict("from" => "lev")),
            "expr" => jop("*", Dict("op" => "index", "args" => Any["rh", "i"]), "c")
        )
    return Dict{String, Any}(
        "esm" => "2.5.0",
        "metadata" => Dict("name" => "m"),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => nlev),
            "bin" => Dict("kind" => "interval", "size" => nbin)
        ),
        "models" => Dict(
            "K" => Dict(
                "variables" => Dict(
                    "aw" => Dict("type" => "unknown", "shape" => shape),
                    "aw0" => Dict("type" => "unknown", "shape" => ["lev"]),
                    "rh" => Dict("type" => "parameter", "shape" => ["lev"], "default" => rh),
                    "c" => Dict("type" => "parameter", "default" => 0.01)
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["aw"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => idx, "ranges" => ranges,
                            "expr" => jop("-", Dict("op" => "index", "args" => Any["aw", idx...]))
                        )
                    ),
                    Dict("lhs" => Dict("op" => "ic", "args" => ["aw"]), "rhs" => "aw0"),
                    Dict("lhs" => "aw0", "rhs" => aw0),
                ]
            )
        )
    )
end

@testset "a field ic that reads an elementwise observed (EarthSciAST#841)" begin
    for (nlev, nbin) in ((1, 1), (2, 3), (3, 2)), with_bin in (true, false)
        rh = nlev == 1 ? [36.5] : collect(90.0 .- 10.0 .* (0:(nlev - 1)))
        expected = repeat(rh .* 0.01, with_bin ? nbin : 1)
        for program_build in (false, true), elementwise in (true, false)
            prob = esm_problem(
                _pbt_ic_elementwise_doc(nlev, nbin, rh; with_bin, elementwise), (0.0, 1.0);
                compiler = :native, program_build = program_build
            )
            @test prob.u0 == expected
        end
    end
    # An elementwise observed that reads a state is no start-of-run value.
    doc = _pbt_ic_elementwise_doc(2, 3, [90.0, 80.0]; with_bin = true)
    m = doc["models"]["K"]
    m["variables"]["s"] = Dict("type" => "unknown", "default" => 1.0)
    push!(m["equations"], Dict("lhs" => jop("D", "s"; wrt = "t"), "rhs" => 0.0))
    m["equations"][3]["rhs"] = jop("*", "rh", "s")
    for program_build in (false, true)
        err = try
            esm_problem(doc, (0.0, 1.0); compiler = :native, program_build = program_build)
            nothing
        catch e
            e
        end
        @test err isa EarthSciAST.EarthSciASTError && occursin("ic_reads_state", sprint(showerror, err))
    end
end

# `_pbt_ic_elementwise_doc` with `ic(aw) ~ ic`, `aw` defaulting to `-1`, and an
# array observed over `lev` per `name => rhs` of `extra`.
function _pbt_ic_elementwise_doc_with(nlev, nbin, rh; with_bin, ic, extra = Pair{String, Any}[])
    doc = _pbt_ic_elementwise_doc(nlev, nbin, rh; with_bin)
    m = doc["models"]["K"]
    m["variables"]["aw"]["default"] = -1.0
    m["equations"][2]["rhs"] = ic
    for (name, rhs) in extra
        m["variables"][name] = Dict("type" => "unknown", "shape" => ["lev"])
        push!(m["equations"], Dict("lhs" => name, "rhs" => rhs))
    end
    return doc
end

# A `faq` `ic` over some of `aw`'s cells: `i` in `[1, 2]` of `lev` (and all of
# `bin`), reading `name[i]`; or, with `filter`, all of `lev` but `i < 3`.
function _pbt_partial_ic(name; with_bin, filter = false)
    idx = with_bin ? Any["i", "j"] : Any["i"]
    ri = filter ? Dict("from" => "lev") : Any[1, 2]
    ranges = with_bin ? Dict("i" => ri, "j" => Dict("from" => "bin")) : Dict("i" => ri)
    ic = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => idx, "ranges" => ranges,
        "expr" => Dict("op" => "index", "args" => Any[name, "i"])
    )
    filter && (ic["filter"] = jop("<", "i", 3))
    return ic
end

# Every `ic` reads an observed by name from the start-of-run scope (esm-spec
# §11.4.2), whichever path seeds it: a partial-range or filtered `faq` `ic`
# goes to the initialization-equation seed, a full-field one to the field
# fold. `aw0 = rh * c` and `aw1 = aw0 * 2` are elementwise; `aw0` written as
# the `faq` it denotes is the control.
@testset "an ic reads elementwise observeds by name, partial and chained (EarthSciAST#841)" begin
    rh = [90.0, 80.0, 70.0]
    aw1 = "aw1" => jop("*", "aw0", 2.0)
    faq_aw0 = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
        "ranges" => Dict("i" => Dict("from" => "lev")),
        "expr" => jop("*", Dict("op" => "index", "args" => Any["rh", "i"]), "c")
    )
    start(doc; kw...) = (
        program_build -> esm_problem(
            doc, (0.0, 1.0); compiler = :native, program_build = program_build, kw...
        ).u0
    ).((false, true))
    for with_bin in (true, false)
        reps = with_bin ? 2 : 1
        # A partial range, reading `aw0`, `aw1`, and the `faq`-written `aw0`.
        for (name, f, faq) in (("aw0", r -> r * 0.01, false), ("aw1", r -> r * 0.01 * 2.0, false), ("aw0", r -> r * 0.01, true))
            doc = _pbt_ic_elementwise_doc_with(
                3, 2, rh; with_bin, ic = _pbt_partial_ic(name; with_bin), extra = [aw1]
            )
            faq && (doc["models"]["K"]["equations"][3]["rhs"] = faq_aw0)
            @test all(==(repeat([f(rh[1]), f(rh[2]), -1.0], reps)), start(doc))
        end
        # A two-level chain, at every size.
        for (nlev, nbin) in ((1, 1), (2, 3), (3, 2))
            r = rh[1:nlev]
            doc = _pbt_ic_elementwise_doc_with(nlev, nbin, r; with_bin, ic = "aw1", extra = [aw1])
            @test all(==(repeat(r .* 0.01 .* 2.0, with_bin ? nbin : 1)), start(doc))
        end
    end
    # A filter: the cells it excludes take the semiring's 0.
    doc = _pbt_ic_elementwise_doc_with(
        3, 2, rh; with_bin = false, ic = _pbt_partial_ic("aw0"; with_bin = false, filter = true)
    )
    @test all(==([rh[1] * 0.01, rh[2] * 0.01, 0.0]), start(doc))
    # `rh` fed live (`param_arrays`, no inline default): `aw0` and `aw1` are
    # live-tainted, and the start reads `rh`'s value at the start of the run.
    live = [50.0, 40.0, 30.0]
    for ic in ("aw1", _pbt_partial_ic("aw1"; with_bin = false))
        doc = _pbt_ic_elementwise_doc_with(3, 2, rh; with_bin = false, ic, extra = [aw1])
        delete!(doc["models"]["K"]["variables"]["rh"], "default")
        want = live .* 0.01 .* 2.0
        ic isa String || (want[3] = -1.0)
        @test all(==(want), start(doc; param_arrays = Dict("K.rh" => copy(live))))
    end
    # `aw0` built once at setup from a constant reduction table
    # `tbl[i] = Σ_k W[i, k]`: `aw0 = tbl * c` is elementwise over a setup array.
    W = [1.0 2.0; 3.0 4.0; 5.0 6.0]
    doc = _pbt_ic_elementwise_doc_with(
        3, 2, rh; with_bin = false, ic = "aw1", extra = [
            aw1, "tbl" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
                "ranges" => Dict("i" => Dict("from" => "lev")),
                "expr" => Dict(
                    "op" => "faq", "args" => Any[], "output_idx" => Any[],
                    "ranges" => Dict("k" => Dict("from" => "bin")),
                    "expr" => Dict("op" => "index", "args" => Any["W", "i", "k"])
                )
            ),
        ]
    )
    m = doc["models"]["K"]
    m["variables"]["W"] = Dict("type" => "parameter", "shape" => ["lev", "bin"])
    m["equations"][3]["rhs"] = jop("*", "tbl", "c")
    @test all(==(vec(sum(W; dims = 2)) .* 0.01 .* 2.0), start(doc; const_arrays = Dict("K.W" => W)))
    # An array observed whose definition is not elementwise is evaluated as
    # written, not lifted cell by cell: `aw0 = transpose(M)`.
    doc = _pbt_ic_elementwise_doc(3, 2, rh; with_bin = true)
    m = doc["models"]["K"]
    m["variables"]["M"] = Dict("type" => "parameter", "shape" => ["bin", "lev"])
    m["variables"]["aw0"]["shape"] = ["lev", "bin"]
    m["equations"][3]["rhs"] = jop("transpose", "M")
    M = [1.0 2.0 3.0; 4.0 5.0 6.0]
    @test all(==(vec(permutedims(M))), start(doc; const_arrays = Dict("K.M" => M)))
end

# The same for a scalar state whose start reads the observed `x0` only through
# a template body (`:template`) or an initialization equation that is not an
# explicit `ic` (`:init`); `:state` has `x0` read the state `y`, which the
# selection refuses as the start of the run does.
function _pbt_ic_scalar_doc(kind::Symbol)
    vars = Dict{String, Any}(
        "x" => Dict("type" => "unknown"),
        "x0" => Dict("type" => "unknown"),
        "k" => Dict("type" => "parameter", "default" => 90.0)
    )
    eqs = Any[Dict("lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"), "rhs" => jop("-", "x"))]
    x0_rhs = jop("*", 0.01, "k")
    model = Dict{String, Any}("variables" => vars, "equations" => eqs)
    if kind === :template
        model["expression_templates"] = Dict(
            "start" => Dict("params" => ["s"], "body" => jop("*", "s", "x0"))
        )
        push!(
            eqs, Dict(
                "lhs" => Dict("op" => "ic", "args" => ["x"]),
                "rhs" => Dict(
                    "op" => "apply_expression_template", "name" => "start",
                    "bindings" => Dict("s" => 1.0), "args" => Any[]
                )
            )
        )
    else
        # `y` starts at 1: the `ic(y)` read makes `:init`'s equation for `x`
        # an initialization equation in solved form, not an explicit `ic`.
        vars["y"] = Dict("type" => "unknown")
        push!(eqs, Dict("lhs" => Dict("op" => "D", "args" => ["y"], "wrt" => "t"), "rhs" => jop("-", "y")))
        push!(eqs, Dict("lhs" => Dict("op" => "ic", "args" => ["y"]), "rhs" => 1.0))
        x_rhs = kind === :init ? jop("*", "x0", Dict("op" => "ic", "args" => ["y"])) : "x0"
        push!(eqs, Dict("lhs" => Dict("op" => "ic", "args" => ["x"]), "rhs" => x_rhs))
        kind === :state && (x0_rhs = jop("*", 0.01, "y"))
    end
    push!(eqs, Dict("lhs" => "x0", "rhs" => x0_rhs))
    return Dict{String, Any}(
        "esm" => "2.5.0", "metadata" => Dict("name" => "m"), "models" => Dict("K" => model)
    )
end

@testset "program_build: a scalar start that reads an observed indirectly" begin
    for kind in (:template, :init)
        base = esm_problem(_pbt_ic_scalar_doc(kind), (0.0, 1.0); compiler = :native)
        shared = esm_problem(_pbt_ic_scalar_doc(kind), (0.0, 1.0); compiler = :native, program_build = true)
        @test shared.u0 == base.u0
        @test 0.9 in base.u0
    end
    err = try
        esm_problem(_pbt_ic_scalar_doc(:state), (0.0, 1.0); compiler = :native, program_build = true)
        nothing
    catch e
        e
    end
    @test err isa EarthSciAST.EarthSciASTError && occursin("ic_reads_state", sprint(showerror, err))
end

# Counting const providers, and gated ones that serve a selection.
mutable struct _PbtGated
    full::Array{Float64, 3}
    calls::Vector{Symbol}
end
EarthSciAST.provider_refresh_times(::_PbtGated) = Float64[]
EarthSciAST.provider_supports_selection(::_PbtGated) = true
function EarthSciAST.provider_sample(m::_PbtGated, ::Real; selection = nothing)
    selection === nothing && (push!(m.calls, :whole); return m.full)
    push!(m.calls, :selection)
    return m.full[selection[1]:selection[1], selection[2], selection[3]]
end

@testset "program_build: pushdown_rewrite" begin
    fixture = joinpath(
        @__DIR__, "..", "..", "..", "tests", "conformance", "pushdown", "fixtures", "pushdown_l1.esm"
    )
    grid, nrcv = 9, 4
    W, Sv, Ev, Nv = zeros(grid), zeros(grid), zeros(grid), zeros(grid)
    for row in 1:3, col in 1:3
        k = (row - 1) * 3 + col
        W[k] = (col - 1) * 2.0
        Ev[k] = col * 2.0
        Sv[k] = (row - 1) * 2.0
        Nv[k] = row * 2.0
    end
    ca = Dict{String, Any}("src_W" => W, "src_S" => Sv, "src_E" => Ev, "src_N" => Nv)
    lon = [-97.0, -96.9, -96.95, -97.05, -96.98]
    lat = [40.0, 40.01, 39.99, 40.02, 40.0]
    function providers()
        c(a) = _PbtConst(a, 0)
        p = Dict{String, Any}(
            "ISRM.TotalPop" => c([1.0, 2, 3, 4]), "ISRM.MortalityRate" => c([5.0, 6, 7, 8]),
            "ISRM.emis_lon" => c(lon), "ISRM.emis_lat" => c(lat),
            "ISRM.emis_annual" => c([1.0, 2, 3, 4, 5]),
            "ISRM.is_VOC" => c([1.0, 0, 1, 0, 0]), "ISRM.is_NOx" => c([0.0, 1, 0, 0, 0]),
            "ISRM.is_NH3" => c([0.0, 0, 0, 0, 1]), "ISRM.is_SOx" => c(zeros(5)),
            "ISRM.is_PM25" => c([0.0, 0, 0, 1, 0])
        )
        for (i, v) in enumerate(["SOA", "pNO3", "pNH4", "pSO4", "PrimaryPM25"])
            full = [1.0e-3 * (l + 10 * s + 100 * r + 1000 * i) for l in 1:3, s in 1:grid, r in 1:nrcv]
            p["ISRM.SR_$v"] = _PbtGated(full, Symbol[])
        end
        return p
    end
    pv0, pv = providers(), providers()
    base = esm_problem(fixture, (0.0, 1.0); providers = pv0, const_arrays = ca, pushdown_rewrite = true)
    shared = esm_problem(
        fixture, (0.0, 1.0); providers = pv, const_arrays = ca, pushdown_rewrite = true,
        program_build = true
    )
    for name in ("E_VOC", "conc_SOA", "TotalPM25", "deathsK")
        @test isequal(observed_field(shared, name), observed_field(base, name))
    end
    prog = rhs_program(shared)
    @test forcing_slots(prog) == forcing_slots(rhs_program(base))
    # A program is built from the prepared run the Problem's build compiled,
    # so a program built later neither rewrites again nor samples a provider.
    @test base.build.seed isa EarthSciAST._ProgramSeed
    @test base.build.seed.prep isa EarthSciAST.PreparedRun
    # Each const provider is sampled once, at construction, and each gated one
    # fetches its selection once: the program is built from those samples.
    @test all(p.n == 1 for p in values(pv) if p isa _PbtConst)
    @test all(p.calls == [:selection] for p in values(pv) if p isa _PbtGated)
end

# A forcing-only contraction `g` of a forcing `F` (no state, no `t`): in a
# program build, a forcing-cadence observed.
function _pbt_contraction_doc(n::Int)
    faq(e; ranges = Dict("i" => Dict("from" => "x"))) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => ranges,
        "expr" => e
    )
    d = jop("-", "k", "i")
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pbt_contraction"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => n)),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => Dict("type" => "unknown", "shape" => ["x"], "default" => 0.0),
                    "g" => Dict("type" => "unknown", "shape" => ["x"])
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => "g",
                        "rhs" => faq(
                            jop("/", jidx("F", "k"), jop("+", 1.0, jop("*", d, d)));
                            ranges = Dict("i" => Dict("from" => "x"), "k" => Dict("from" => "x"))
                        )
                    ),
                    Dict(
                        "lhs" => faq(Dict("op" => "D", "args" => Any[jidx("u", "i")], "wrt" => "t")),
                        "rhs" => faq(jidx("g", "i"))
                    ),
                ]
            )
        )
    )
end

# The Problem's own refresh callback announces to the epoch its program
# right-hand side reads. With provider-only forcing every write is announced,
# so a forcing-only observed is kept across a new `t` and refilled when the
# callback fires; a caller's `param_arrays`, which may be written without an
# announcement, keep it refilled at every new `t`.
@testset "program_build: forcing-only observeds and the refresh callback" begin
    n = 4
    doc = _pbt_contraction_doc(n)
    prov = _PbtDiscrete([1.0], Dict(0.0 => fill(1.0, n), 1.0 => fill(3.0, n)), 0)
    prob = esm_problem(doc, (0.0, 2.0); providers = Dict("F" => prov), program_build = true)
    products = prob.build.products
    @test products.stats.n_mat_forcing_levels == 1
    @test prob.dm.epoch === products.forcing_epoch
    @test products.forcing_epoch.announced
    F = only(values(prob.param_buffers))
    u0 = copy(prob.u0)
    du = similar(u0)
    prob.f!(du, u0, prob.p, 0.5)
    d0 = copy(du)
    @test all(>(0), d0)
    # No refresh: a new `t` reuses g. A write nobody announced (only to
    # observe that reuse) is not seen.
    F .= 7.0
    prob.f!(du, u0, prob.p, 0.75)
    @test du == d0
    F .= 1.0
    # The provider callback fires at its anchor, t = 1: g is refilled from
    # the new forcing.
    ode = ODE.ODEProblem(prob.f!, u0, (0.0, 2.0), prob.p)
    sol = ODE.solve(ode, ODE.Tsit5(); callback = prob.callback, tstops = prob.tstops)
    @test sol.retcode == SciMLBase.ReturnCode.Success
    @test F == fill(3.0, n)
    prob.f!(du, u0, prob.p, 2.5)
    @test du ≈ 3 .* d0

    # A caller's buffer: not declared announced, so a new `t` refills g.
    Fc = fill(1.0, n)
    probc = esm_problem(doc, (0.0, 2.0); param_arrays = Dict("F" => Fc), program_build = true)
    @test !probc.build.products.forcing_epoch.announced
    probc.f!(du, u0, probc.p, 0.5)
    @test du == d0
    Fc .= 3.0
    probc.f!(du, u0, probc.p, 0.75)
    @test du ≈ 3 .* d0
end
