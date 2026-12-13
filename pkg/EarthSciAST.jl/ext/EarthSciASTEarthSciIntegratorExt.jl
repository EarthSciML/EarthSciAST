"""
    EarthSciASTEarthSciIntegratorExt

Runs [`run_inline_tests`](@ref) on EarthSciIntegrator when the caller passes
`alg = EarthSciIntegratorAlg()`. Loaded when EarthSciIntegrator is in the
session. EarthSciIntegrator itself depends on EarthSciAST, so this extension
loads once both are.

The runner builds each test's `EsmProblem` as it does for any `alg`, and asks
this extension for the states at the assertion times
(`EarthSciAST._integrate_test`). Everything else (observeds, `coords`,
`reduce`, tolerances) is evaluated by the runner from those states, by the path
a SciML solution's states take.
"""
module EarthSciASTEarthSciIntegratorExt

using EarthSciAST: EarthSciAST, EarthSciIntegratorAlg, EsmProblem, SimulateError,
    ERROR_CODES, _InlineTestSolve, _SampledStates
import EarthSciIntegrator as ESI
import JSON3

function EarthSciAST._earthsci_integrator_solve(::EarthSciIntegratorAlg, r::_InlineTestSolve)
    prob = r.problem
    t0, t1 = prob.tspan
    zero_span = !(t1 > t0)
    tspan = (Float64(t0), Float64(t1))
    # The run always reports its start; the other assertion times are its
    # output times. One past the span is left for the runner to refuse.
    times = Float64[x for x in r.saveat if tspan[1] < x <= tspan[2]]
    # A test over a zero-length span asserts on its initial state, which is
    # the one `esm_problem` resolved: there is nothing to integrate.
    zero_span && return _SampledStates([Float64(t0)], [copy(prob.u0)], :Success)
    p_scalar = _scalar_parameter_overrides(r.parameter_overrides)
    work = mktempdir()
    scratch = String[]
    try
        raw = _raw_document(r)
        # Pass 1: every scalar parameter override goes through the run's
        # parameter vector; the rest (inline array data) is written into a
        # copy of the document as the variable's default. So is a test's
        # initial condition for an unknown the document gives no default,
        # without which EarthSciIntegrator's build has no starting value; the
        # run starts from the problem's initial state either way.
        bake = Dict{String, Any}(k => v for (k, v) in r.parameter_overrides if !haskey(p_scalar, k))
        for (k, v) in r.initial_conditions
            var = _variable_entry(raw, r.model_name, String(k))
            var === nothing || haskey(var, "default") || (bake[String(k)] = v)
        end
        run, pp = _planned_run(r, raw, bake, tspan, times, joinpath(work, "1"), scratch)
        # A document with no operator to advance (every state has dx/dt = 0)
        # has no plan EarthSciIntegrator will run; each state keeps its
        # initial value, once checked to be right.
        run === nothing && return _constant_states(prob, times)
        unmatched = [k for k in keys(p_scalar) if _parameter_index(pp.prob.pnames, k) === nothing]
        if !isempty(unmatched)
            # Pass 2: a parameter the plan does not read from its parameter
            # vector (folded into a derived document, structural, or read by
            # no operator) is read from the document, so write it in too.
            for k in unmatched
                bake[k] = r.parameter_overrides[k]
            end
            run, pp = _planned_run(r, raw, bake, tspan, times, joinpath(work, "2"), scratch)
        end
        dofs = _state_dofs(prob, pp)
        _check_unwritten_states(prob, pp, dofs)
        # The test's initial state, as `esm_problem` resolved it: its
        # `initial_conditions`, the caller's seeds, and every default.
        for (i, j) in enumerate(dofs)
            j > 0 && (run.u0[j] = prob.u0[i])
        end
        for (k, v) in p_scalar
            haskey(bake, k) && continue
            run.p[_parameter_index(pp.prob.pnames, k)] = v
        end
        try
            ESI.forward!(run)
        catch err
            err isa InterruptException && rethrow()
            return _SampledStates(Float64[], Vector{Float64}[], :Failure, sprint(showerror, err))
        end
        run.retcode == "Success" ||
            return _SampledStates(Float64[], Vector{Float64}[], Symbol(run.retcode), run.failure)
        ts = Float64[t for (t, _) in run.outputs]
        # An element the plan does not hold keeps its initial value, which
        # `_check_unwritten_states` has checked is right.
        us = Vector{Float64}[
            Float64[j > 0 ? u[j] : prob.u0[i] for (i, j) in enumerate(dofs)] for (_, u) in run.outputs
        ]
        return _SampledStates(ts, us, :Success)
    finally
        foreach(f -> rm(f; force = true), scratch)
        rm(work; recursive = true, force = true)
    end
end

# The states of a run that advances nothing: `prob`'s initial state at its
# start and at each of `times`.
function _constant_states(prob::EsmProblem, times)
    _check_unwritten_states(prob, nothing, zeros(Int, length(prob.u0)))
    ts = vcat(Float64(prob.tspan[1]), times)
    return _SampledStates(ts, [copy(prob.u0) for _ in ts], :Success)
end

# A state no operator of the plan writes, or that the plan does not hold at
# all, stays at its initial value in the run. That is right only when its right-hand side is zero; when the problem
# says otherwise, the plan has missed an equation, and its numbers would be
# wrong rather than absent. Refuse instead, checked at the initial state.
function _check_unwritten_states(prob::EsmProblem, pp, dofs)
    written = Set{String}()
    for (_, op) in (pp === nothing ? () : get(pp.plan, "operators", Dict()))
        union!(written, String.(get(op, "writes", String[])))
    end
    du = zeros(length(prob.u0))
    evaluated = false
    for (name, i) in prob.var_map
        1 <= i <= length(dofs) || continue
        stem = String(first(split(String(name), '[')))
        dofs[i] > 0 && stem in written && continue
        if !evaluated
            prob.f!(du, copy(prob.u0), prob.p, prob.tspan[1])
            evaluated = true
        end
        du[i] == 0 || throw(
            SimulateError(
                "EarthSciIntegratorAlg: nothing in EarthSciIntegrator's plan advances the state " *
                    "$name, whose right-hand side is $(du[i]) at the start; the plan has missed its equation",
                ERROR_CODES.INVALID_ARGUMENT
            )
        )
    end
    return nothing
end

# A document of its own is needed when EarthSciIntegrator, which reads the
# model from a file, cannot read the test's from the source: there is no
# source, or the test injects a discretization (esm-spec §9.7.10), or an
# override has to be written in.
_needs_document(r::_InlineTestSolve) =
    r.source === nothing || !isempty(r.test.expression_template_imports)

# The overrides that can go into a run's parameter vector: scalars.
function _scalar_parameter_overrides(overrides)
    out = Dict{String, Float64}()
    for (k, v) in overrides
        v isa Real && (out[String(k)] = Float64(v))
    end
    return out
end

# The slot of parameter `k` in the run's parameter vector: its own name, or
# the one name that qualifies it (`M.k` for `k`).
function _parameter_index(pnames, k::AbstractString)
    i = findfirst(==(k), pnames)
    i === nothing || return i
    hits = findall(n -> endswith(n, "." * k), pnames)
    return length(hits) == 1 ? only(hits) : nothing
end

# Plan and build the run of test `r` over `tspan` in `dir`, writing the
# overrides `bake` into a temporary copy of the document when there are any or
# the test needs a document of its own. Files written outside `dir` are pushed
# to `scratch`, for the caller to remove once the run is over. `(nothing,
# nothing)` when the document has no operator to advance and names no run
# configuration.
function _planned_run(r::_InlineTestSolve, raw, bake, tspan, times, dir, scratch)
    mkpath(dir)
    model = r.source === nothing ? nothing : abspath(r.source)
    external = _run_config_path(r.file)
    if model === nothing || !isempty(bake) || _needs_document(r)
        model, external = _scratch_documents(r, raw, bake, external, dir, scratch)
    end
    draft = external === nothing ? _default_plan(r, model, tspan, dir) :
        ESI.plan(external; tspan)
    draft === nothing && return nothing, nothing
    ESI.write_plan(draft, dir)
    return ESI.build_plan_run(dir; saveat = times, model)
end

# The run configuration the document's `solver.external` names (esm-spec
# §2.2.6), as a local path, or `nothing`.
function _run_config_path(file)
    loc = EarthSciAST.solver_external_location(file)
    loc === nothing && return nothing
    startswith(loc, "file://") || throw(
        SimulateError(
            "EarthSciIntegratorAlg: solver.external names $loc; EarthSciIntegrator reads a run configuration from a local file",
            ERROR_CODES.INVALID_ARGUMENT
        )
    )
    path = _percent_decode(chopprefix(loc, "file://"))
    # `file:///C:/…`: a drive path keeps no leading slash.
    occursin(r"^/[A-Za-z]:/", path) && (path = path[2:end])
    isfile(path) || throw(
        SimulateError(
            "EarthSciIntegratorAlg: the run configuration solver.external names, $path, does not exist",
            ERROR_CODES.INVALID_ARGUMENT
        )
    )
    return path
end

function _percent_decode(s::AbstractString)
    io = IOBuffer()
    bytes = codeunits(s)
    i = 1
    while i <= length(bytes)
        if bytes[i] == UInt8('%') && i + 2 <= length(bytes)
            write(io, parse(UInt8, String(bytes[(i + 1):(i + 2)]); base = 16))
            i += 3
        else
            write(io, bytes[i])
            i += 1
        end
    end
    return String(take!(io))
end

# The plan of a document with no `solver.external`, Rust's: one adaptive leaf
# over every operator, or one `coupled` node when some operator is algebraic,
# at the runner's integration tolerances. The first pass asks the planner's
# own default schedule for the operators' names and kinds; `nothing` when
# there are none.
function _default_plan(r::_InlineTestSolve, model, tspan, dir)
    config(schedule) = Dict{String, Any}(
        "esm_integrator" => string(ESI.SPEC_VERSION), "model" => model,
        "schedule" => schedule, "step" => Dict{String, Any}("dt" => tspan[2] - tspan[1])
    )
    auto = _write_json(joinpath(dir, "auto.run.json"), config("auto"))
    draft = ESI.plan(auto; tspan)
    ops = draft.ctx.ops
    isempty(ops) && return nothing
    coupled = any(ESI.is_algebraic, values(ops))
    node = Dict{String, Any}(
        (coupled ? "coupled" : "leaf") => sort!(collect(String, keys(ops))),
        "alg" => "auto",
        "control" => Dict{String, Any}("reltol" => r.reltol, "abstol" => r.abstol)
    )
    return ESI.plan(_write_json(joinpath(dir, "test.run.json"), config(node)); tspan)
end

# The document test `r` runs, as the JSON EarthSciIntegrator will read: the
# source as written, with the test's discretization injected (esm-spec
# §9.7.10) when it has one; the loaded document when there is no source.
function _raw_document(r::_InlineTestSolve)
    src = r.source
    isempty(r.test.expression_template_imports) || return EarthSciAST._ephemeral_injected_document(
        r.file, src, r.model_name, r.test.expression_template_imports
    )
    src === nothing && return EarthSciAST.serialize_esm_file(r.file)
    return EarthSciAST._to_native_json(EarthSciAST._parse_document_text(read(src, String), src))
end

# Write the raw document `raw` with `bake` written in as defaults, beside its
# source (so its relative references resolve), and, when the document names a
# run configuration, a copy of that beside it naming the new document. Returns
# the two paths (`nothing` for the second when there is no run configuration)
# and records them in `scratch` for removal.
function _scratch_documents(r::_InlineTestSolve, raw, bake, external, dir, scratch)
    src = r.source
    raw = deepcopy(raw)
    for (k, v) in bake
        var = _variable_entry(raw, r.model_name, String(k))
        var === nothing && throw(
            SimulateError(
                "EarthSciIntegratorAlg: cannot apply the override '$k' to EarthSciIntegrator's " *
                    "run: it is not in the run's parameter vector and names no variable of the document",
                ERROR_CODES.INVALID_ARGUMENT
            )
        )
        var["default"] = _row_major(v)
    end
    stem = ".esm-integrator-test-$(getpid())-$(basename(dir))-$(basename(tempname()))"
    home = src === nothing ? dir : dirname(abspath(src))
    model = joinpath(home, stem * ".esm")
    rc = nothing
    if external !== nothing
        rc = joinpath(dirname(external), stem * ".run.json")
        cfg = JSON3.read(read(external, String), Dict{String, Any})
        cfg["model"] = model
        raw["solver"]["external"] = relpath(rc, home)
        push!(scratch, _write_json(rc, cfg))
    end
    push!(scratch, _write_json(model, raw))
    return model, rc
end

_write_json(path, data) = (write(path, JSON3.write(data)); path)

# The entry of the variable `key` names in the raw document `doc`: `x` or
# `sub.x` under component `owner`, or `C.x` under top-level component `C`;
# `nothing` when there is none.
function _variable_entry(doc, owner::AbstractString, key::AbstractString)
    occursin('[', key) && return nothing
    parts = split(key, '.')
    name = String(last(parts))
    path = String.(parts[1:(end - 1)])
    candidates = [vcat([String(owner)], path)]
    isempty(path) || push!(candidates, path)
    for comp_path in candidates, (block, slots) in (
                ("models", ("variables",)), ("reaction_systems", ("species", "parameters")),
            )
        node = get(get(doc, block, Dict()), comp_path[1], nothing)
        for sub in comp_path[2:end]
            node isa AbstractDict || break
            node = get(get(node, "subsystems", Dict()), sub, nothing)
        end
        node isa AbstractDict || continue
        for slot in slots
            var = get(get(node, slot, Dict()), name, nothing)
            var isa AbstractDict && return var
        end
    end
    return nothing
end

# Inline array data back in the authored row-major nesting (the runner holds
# it as a dense array, esm-spec §6.6.2); a scalar as it is.
_row_major(v) = v
_row_major(v::AbstractVector) = collect(v)
_row_major(v::AbstractArray) = [_row_major(selectdim(v, 1, i)) for i in axes(v, 1)]

# The DOF of the integrator's state that each element of `prob`'s state is,
# matched by element name (both name an element `x` or `x[i,j]`), in the
# problem's layout; 0 for an element the plan does not hold (a state no
# equation changes, such as a species no reaction touches). Every element the
# plan holds must be one of the problem's.
function _state_dofs(prob::EsmProblem, pp)
    at = Dict{String, Int}(n => j for (j, n) in enumerate(pp.layout.names))
    dofs = zeros(Int, length(prob.u0))
    for (name, i) in prob.var_map
        1 <= i <= length(dofs) || continue
        dofs[i] = get(at, String(name), 0)
    end
    held = count(>(0), dofs)
    held == length(at) || throw(
        SimulateError(
            "EarthSciIntegratorAlg: EarthSciIntegrator's plan has $(length(at)) state elements, " *
                "of which $held are the problem's; its results cannot be matched to the problem's",
            ERROR_CODES.INVALID_ARGUMENT
        )
    )
    return dofs
end

end # module
