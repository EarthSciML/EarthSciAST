# Conformance: an `ic` right-hand side is evaluated once, at the start of the
# run t0 = tspan[1], in the start-of-run scope (esm-spec §11.4.2;
# tests/conformance/ic_at_start/manifest.json). Each case builds its fixture
# with the case's tspan, p, providers and sample_time and checks the state a
# solve starts from, element by element by flattened name; a refusal case
# checks that construction raises the case's error code.

using Test
using JSON3
using EarthSciAST
using DiffEqCallbacks            # the refresh callback of a discrete provider
using SciMLBase
using OrdinaryDiffEqTsit5

const ICS = EarthSciAST

const _ICS_DIR = joinpath(
    @__DIR__, "..", "..", "..", "tests", "conformance", "ic_at_start"
)

# One field, `base + slope * t` elementwise; the provider format of
# tests/conformance/provider_forcing.
struct _ICSProvider
    key::String
    times::Vector{Float64}
    shape::Vector{Int}
    base::Any
    slope::Float64
end

function _ics_value(p::_ICSProvider, t::Real)
    isempty(p.shape) && return [Float64(p.base) + p.slope * t]
    a = Array{Float64}(undef, p.shape...)
    for I in CartesianIndices(a)
        v = p.base
        for i in Tuple(I)
            v = v[i]
        end
        a[I] = Float64(v) + p.slope * t
    end
    return a
end

ICS.provider_refresh_times(p::_ICSProvider) = p.times
ICS.provider_sample(p::_ICSProvider, t::Real; selection = nothing) =
    Dict{String, Any}(p.key => _ics_value(p, t))

function _ics_problem(c; tspan = (Float64(c.tspan[1]), Float64(c.tspan[2])))
    provs = Dict{String, Any}(
        String(p.key) => _ICSProvider(
            String(p.key), Float64[x for x in p.refresh_times],
            Int[x for x in p.shape], copy(p.base), Float64(p.slope)
        ) for p in c.providers
    )
    kw = Dict{Symbol, Any}(:compiler => :native)
    isempty(provs) || (kw[:providers] = provs)
    pv = get(c, :p, nothing)
    (pv === nothing || isempty(pv)) ||
        (kw[:p] = Dict{String, Any}(String(k) => v for (k, v) in pairs(pv)))
    get(c, :sample_time, nothing) === nothing || (kw[:sample_time] = Float64(c.sample_time))
    return ICS.esm_problem(joinpath(_ICS_DIR, String(c.fixture)), tspan; kw...)
end

# Every element of `u` against the case's expected map, and the map covers the
# whole state.
function _ics_check_state(u, var_map, expected, rtol, atol)
    @test Set(String(k) for k in keys(expected)) == Set(String(k) for k in keys(var_map))
    for (k, v) in pairs(expected)
        i = var_map[String(k)]
        @test isapprox(u[i], Float64(v); rtol = rtol, atol = atol)
    end
    return nothing
end

@testset "ic_at_start conformance" begin
    M = JSON3.read(read(joinpath(_ICS_DIR, "manifest.json"), String))
    rtol, atol = Float64(M.tolerances.rtol), Float64(M.tolerances.atol)
    for c in M.cases
        @testset "$(c.id)" begin
            if get(c, :error_code, nothing) !== nothing
                err = try
                    _ics_problem(c)
                    nothing
                catch e
                    e
                end
                @test err !== nothing
                err === nothing || @test occursin(String(c.error_code), sprint(showerror, err))
                continue
            end
            prob = _ics_problem(c)
            tspan = (Float64(c.tspan[1]), Float64(c.tspan[2]))
            @test prob.tspan == tspan
            _ics_check_state(prob.u0, prob.var_map, c.expected, rtol, atol)
            # The state a solve starts from, saved at tspan[1].
            sol = SciMLBase.solve(
                prob, Tsit5(); saveat = [tspan[1]], abstol = 1.0e-12, reltol = 1.0e-12
            )
            @test SciMLBase.successful_retcode(sol)
            j = findfirst(==(tspan[1]), sol.t)
            @test j !== nothing
            j === nothing || _ics_check_state(sol.u[j], prob.var_map, c.expected, rtol, atol)
        end
    end
end

# `remake` with a new `tspan` moves the start of the run, so the `ic`
# right-hand sides are evaluated at the new start (esm-libraries-spec §2.5.5).
@testset "ic_at_start: remake with a new tspan" begin
    M = JSON3.read(read(joinpath(_ICS_DIR, "manifest.json"), String))
    byid = Dict(String(c.id) => c for c in M.cases)
    rtol, atol = Float64(M.tolerances.rtol), Float64(M.tolerances.atol)
    # Built at one start, remade to another case's start: the remade problem
    # starts from that case's expected state.
    for (from, to) in (
            ("t_at_zero_start", "t_at_nonzero_start"),
            ("t_at_nonzero_start", "t_at_zero_start"),
            ("data_fed_discrete_zero_start", "data_fed_discrete_at_start"),
        )
        a, b = byid[from], byid[to]
        prob = _ics_problem(a; tspan = (Float64(a.tspan[1]), Float64(a.tspan[2])))
        tb = (Float64(b.tspan[1]), Float64(b.tspan[2]))
        # The data-fed case's providers refresh at 2.0 in `from`, at 8.0 in
        # `to`; the values at a start are the same function of t either way.
        prob2 = ICS.remake(prob; tspan = tb)
        @test prob2.tspan == tb
        _ics_check_state(prob2.u0, prob2.var_map, b.expected, rtol, atol)
        # The original is untouched.
        _ics_check_state(prob.u0, prob.var_map, a.expected, rtol, atol)
        sol = SciMLBase.solve(prob2, Tsit5(); saveat = [tb[1]], abstol = 1.0e-12, reltol = 1.0e-12)
        j = findfirst(==(tb[1]), sol.t)
        @test j !== nothing
        j === nothing || _ics_check_state(sol.u[j], prob2.var_map, b.expected, rtol, atol)
        # A caller's `u0` on the remake still wins over the re-evaluated `ic`.
        k = first(sort!(collect(String(x) for x in keys(b.expected))))
        prob3 = ICS.remake(prob; tspan = tb, u0 = Dict(k => 123.0))
        @test prob3.u0[prob3.var_map[k]] == 123.0
    end
    # A remake that keeps the start keeps the initial state.
    c = byid["t_at_nonzero_start"]
    prob = _ics_problem(c)
    prob2 = ICS.remake(prob; tspan = (Float64(c.tspan[1]), 20.0))
    @test prob2.u0 == prob.u0
end

# Whether `x` reaches a value of type `T` through its fields, a container's
# elements, or a closure's captures.
function _ics_reaches(x, ::Type{T}, seen = IdDict{Any, Nothing}()) where {T}
    x isa T && return true
    (
        x isa Module || x isa Type || x isa AbstractString || x isa Symbol ||
            isbits(x)
    ) && return false
    haskey(seen, x) && return false
    seen[x] = nothing
    if x isa AbstractArray
        isbitstype(eltype(x)) && return false
        return any(i -> isassigned(x, i) && _ics_reaches(x[i], T, seen), eachindex(x))
    elseif x isa AbstractDict
        return any(kv -> _ics_reaches(kv[1], T, seen) || _ics_reaches(kv[2], T, seen), x)
    end
    for f in fieldnames(typeof(x))
        isdefined(x, f) && _ics_reaches(getfield(x, f), T, seen) && return true
    end
    return false
end

# A Problem whose initial state moves with its start keeps what re-seeding it
# needs, not the build environment it was taken from: the model is not
# reachable from it, and of the build's arrays it holds only the ones an `ic`
# reads.
@testset "ic_at_start: the re-seed keeps only what it reads" begin
    M = JSON3.read(read(joinpath(_ICS_DIR, "manifest.json"), String))
    byid = Dict(String(c.id) => c for c in M.cases)
    for id in ("t_at_nonzero_start", "data_fed_discrete_at_start")
        prob = _ics_problem(byid[id])
        @test prob.ic_restart !== nothing
        @test !_ics_reaches(prob.ic_restart, ICS.Model)
        reseed = getfield(prob.ic_restart.seed, :reseed)
        @test reseed isa ICS._IcReseed
        reads = Set{String}()
        for (_, r) in reseed.plan.field_ics
            union!(reads, ICS._referenced_var_names(r))
        end
        @test issubset(keys(reseed.const_arrays), reads)
    end
end

# A discrete provider that records the times it is sampled at.
struct _ICSCounting
    inner::_ICSProvider
    times::Vector{Float64}
end
ICS.provider_refresh_times(p::_ICSCounting) = ICS.provider_refresh_times(p.inner)
function ICS.provider_sample(p::_ICSCounting, t::Real; selection = nothing)
    push!(p.times, Float64(t))
    return ICS.provider_sample(p.inner, t)
end

# esm-libraries-spec §2.5.2: with `sample_time` off the start, only the
# providers in an `ic`'s read cone are sampled again at `tspan[1]`.
@testset "ic_at_start: only the providers an ic reads are sampled at the start" begin
    M = JSON3.read(read(joinpath(_ICS_DIR, "manifest.json"), String))
    c = only(x for x in M.cases if x.id == "data_fed_discrete_sample_time_differs")
    counting(p) = _ICSCounting(
        _ICSProvider(
            String(p.key), Float64[x for x in p.refresh_times], Int[x for x in p.shape],
            copy(p.base), Float64(p.slope)
        ), Float64[]
    )
    provs = Dict{String, Any}(String(p.key) => counting(p) for p in c.providers)
    doc = JSON3.read(read(joinpath(_ICS_DIR, String(c.fixture)), String), Dict{String, Any})
    # `s` starts at a constant: nothing an `ic` reads reaches `q` any more.
    for eq in doc["models"]["H"]["equations"]
        eq["lhs"] == Dict("op" => "ic", "args" => ["s"]) && (eq["rhs"] = 1.0)
    end
    ICS.esm_problem(doc, (5.0, 9.0); compiler = :native, providers = provs, sample_time = 0.0)
    @test 5.0 in provs["H.F"].times
    @test provs["H.q"].times == [0.0]
end

# A provider whose only readable record is the one at `t = 8`.
struct _ICSLate end
ICS.provider_refresh_times(::_ICSLate) = [8.0]
function ICS.provider_sample(::_ICSLate, t::Real; selection = nothing)
    t < 8.0 && error("unreadable record")
    return Dict{String, Any}("H.q" => [4.0])
end

# `q` fed by a provider that cannot read the start of the run (`t0 = 5`,
# `sample_time = 8`), and `x`, `y` seeded by `equations` (with `ic(z) = 5`
# alongside), under `strip`.
function _ics_late_problem(equations, strip)
    D(v) = Dict{String, Any}("lhs" => Dict("op" => "D", "args" => [v], "wrt" => "t"), "rhs" => 0)
    doc = Dict{String, Any}(
        "esm" => "2.6.0", "metadata" => Dict("name" => "late_provider"),
        "data_sources" => Dict(
            "met" => Dict("kind" => "grid", "source" => Dict("url_template" => "file:///met.nc"))
        ),
        "models" => Dict(
            "H" => Dict(
                "variables" => Dict(
                    "q" => Dict(
                        "type" => "parameter", "default" => 3.0,
                        "update" => Dict(
                            "kind" => "data", "source" => "met",
                            "from" => Dict("file_variable" => "q")
                        )
                    ),
                    "x" => Dict("type" => "unknown", "default" => 1.0),
                    "y" => Dict("type" => "unknown", "default" => 2.0),
                    "z" => Dict("type" => "unknown", "default" => 0.0)
                ),
                "equations" => Any[
                    D("x"), D("y"), D("z"),
                    Dict("lhs" => Dict("op" => "ic", "args" => ["z"]), "rhs" => 5),
                    equations...,
                ]
            )
        )
    )
    return ICS.esm_problem(
        doc, (5.0, 9.0); compiler = :native, providers = Dict{String, Any}("H.q" => _ICSLate()),
        sample_time = 8.0, strip = strip
    )
end

const _ICS_X_FROM_Y = Dict(
    "lhs" => Dict("op" => "ic", "args" => ["x"]),
    "rhs" => Dict("op" => "+", "args" => [Dict("op" => "ic", "args" => ["y"]), "q"])
)

# esm-spec §11.4.3: the implicit part of the initialization system handed to
# the caller (`strip = ["initialization"]`) is not evaluated, so the start of
# the run needs no record of the `q` it reads: the unknowns start from their
# defaults.
@testset "ic_at_start: a stripped initialization reads no provider" begin
    y_from_x = Dict(
        "lhs" => Dict("op" => "ic", "args" => ["y"]),
        "rhs" => Dict("op" => "-", "args" => [10, Dict("op" => "ic", "args" => ["x"])])
    )
    prob = _ics_late_problem([_ICS_X_FROM_Y, y_from_x], ["initialization"])
    @test Dict(k => prob.u0[prob.var_map[k]] for k in ("H.x", "H.y", "H.z")) ==
        Dict("H.x" => 1.0, "H.y" => 2.0, "H.z" => 5.0)
    # No initialization equation at all, and no `ic` reads `q`.
    prob = _ics_late_problem([], ())
    @test prob.u0[prob.var_map["H.z"]] == 5.0
end

# esm-spec §11.4.2: an initialization step the build evaluates reads `q` at
# the start of the run, so the unreadable record there is reported.
@testset "ic_at_start: an evaluated initialization step reads its provider at the start" begin
    err = try
        _ics_late_problem([_ICS_X_FROM_Y], ())
        nothing
    catch e
        e
    end
    @test err !== nothing && occursin("unreadable record", sprint(showerror, err))
end
