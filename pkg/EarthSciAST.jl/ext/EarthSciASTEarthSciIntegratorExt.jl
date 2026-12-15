"""
    EarthSciASTEarthSciIntegratorExt

Runs [`run_inline_tests`](@ref) on EarthSciIntegrator when the caller passes
`alg = EarthSciIntegratorAlg()`, and [`run_inline_analyses`](@ref). Loaded when
EarthSciIntegrator is in the session. EarthSciIntegrator itself depends on
EarthSciAST, so this extension loads once both are.

The runner builds each test's (or analysis run's) `EsmProblem` as it does for
any `alg`, and asks this extension for the states at the assertion times (an
analysis's time grid) through `EarthSciAST._integrate_test`. Everything else
(observeds, `coords`, `reduce`, tolerances, plot data) is evaluated by the
runner from those states, by the path a SciML solution's states take.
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
    z0 = _algebraic_starts(prob)
    # A test over a zero-length span asserts on its initial state, which is
    # the one `esm_problem` resolved: there is nothing to integrate.
    if zero_span
        initial = copy(prob.u0)
        for (i, value) in z0
            value === nothing || (initial[i] = value)
        end
        return _SampledStates([Float64(t0)], [initial], :Success)
    end
    overrides = _parameter_overrides(r)
    p_scalar = _scalar_parameter_overrides(overrides)
    work = mktempdir()
    scratch = String[]
    try
        raw = _raw_document(r)
        external = _run_config_path(r.file)
        config = external === nothing ? nothing : _read_test_config(r, external)
        # Numeric overrides can ride the run's parameter vector when the
        # variable already has a default. Arrays, build-time parameters and
        # values needed to build the initial run must be in the document.
        bake = Dict{String, Any}()
        for (k, v) in overrides
            var = _variable_entry(raw, r.model_name, String(k))
            class = get(prob.param_classes, k, :numeric)
            if !haskey(p_scalar, k) || class in (:structural, :const_folded) ||
                    (var !== nothing && get(var, "default", nothing) === nothing)
                bake[k] = v
            end
        end
        for (k, v) in r.initial_conditions
            var = _variable_entry(raw, r.model_name, String(k))
            var === nothing || get(var, "default", nothing) !== nothing || (bake[String(k)] = v)
        end
        run, pp = _plan_for(r, raw, bake, config, tspan, times, joinpath(work, "1"), scratch)
        # A document with no operator to advance (every state has dx/dt = 0)
        # has no plan EarthSciIntegrator will run; each state keeps its
        # initial value, once checked to be right.
        run === nothing && return _constant_states(prob, times)
        unmatched = [
            k for k in keys(p_scalar) if !haskey(bake, k) && _parameter_index(pp.prob.pnames, k) === nothing
        ]
        if !isempty(unmatched)
            # Pass 2: a parameter the plan does not read from its parameter
            # vector (folded into a derived document, structural, or read by
            # no operator) is read from the document, so write it in too.
            for k in unmatched
                bake[k] = overrides[k]
            end
            run, pp = _plan_for(r, raw, bake, config, tspan, times, joinpath(work, "2"), scratch)
            run === nothing && return _constant_states(prob, times)
        end
        dofs = _state_dofs(prob, pp)
        _check_unwritten_states(prob, pp, dofs)
        # The test's initial state, as `esm_problem` resolved it: its
        # `initial_conditions`, the caller's seeds, and every default. The
        # algebraic warm starts come from the strip/expose layout; leave a
        # missing warm start at the planner's chosen value.
        for (i, j) in enumerate(dofs)
            value = get(z0, i, prob.u0[i])
            j > 0 && value !== nothing && (run.u0[j] = value)
        end
        for (k, v) in p_scalar
            haskey(bake, k) && continue
            i = _parameter_index(pp.prob.pnames, k)
            i === nothing && throw(
                SimulateError(
                    "EarthSciIntegratorAlg: the rebuilt plan has no parameter slot for $k",
                    ERROR_CODES.INVALID_ARGUMENT
                )
            )
            run.p[i] = v
        end
        try
            ESI.forward!(run)
        catch err
            empty!(run.outputs)
            empty!(run.pending_outputs)
            # A configuration the integrator refuses once it starts (an
            # operator it cannot compile) is a refusal of the run, as a
            # planner refusal is (esm-spec §6.7.6); only the integration
            # failing is the run's own failure.
            err isa Union{InterruptException, ESI.ConfigError, ESI.PlannerRefusal} && rethrow()
            return _SampledStates(Float64[], Vector{Float64}[], :Failure, sprint(showerror, err))
        end
        if run.retcode != "Success"
            empty!(run.outputs)
            empty!(run.pending_outputs)
            return _SampledStates(Float64[], Vector{Float64}[], Symbol(run.retcode), run.failure)
        end
        ts = Float64[t for (t, _) in run.outputs]
        # An element the plan does not hold keeps its initial value, which
        # `_check_unwritten_states` has checked is right.
        us = Vector{Float64}[
            Float64[j > 0 ? u[j] : prob.u0[i] for (i, j) in enumerate(dofs)] for (_, u) in run.outputs
        ]
        empty!(run.outputs)
        empty!(run.pending_outputs)
        return _SampledStates(ts, us, :Success, "", run.pcur !== nothing)
    finally
        foreach(f -> rm(f; force = true), scratch)
        rm(work; recursive = true, force = true)
    end
end

function _algebraic_starts(prob::EsmProblem)
    starts = Dict{Int, Union{Nothing, Float64}}()
    prob.stripped === nothing && return starts
    for block in prob.stripped.z_layout, (i, cell) in enumerate(CartesianIndices(Tuple(block.shape)))
        name = isempty(block.shape) ? block.name : EarthSciAST._cell_key(block.name, Tuple(cell))
        slot = get(prob.var_map, name, 0)
        slot > 0 || continue
        value = prob.stripped.z0[block.offset + i - 1]
        starts[slot] = value === nothing || !isfinite(value) ? nothing : value
    end
    return starts
end

# The states of a run that advances nothing: `prob`'s initial state at its
# start and at each of `times`.
function _constant_states(prob::EsmProblem, times)
    _check_unwritten_states(prob, nothing, zeros(Int, length(prob.u0)))
    ts = vcat(Float64(prob.tspan[1]), times)
    return _SampledStates(ts, [copy(prob.u0) for _ in ts], :Success)
end

# Check the equations themselves before returning initial values for omitted
# states. A derivative that vanishes at the start may change later.
function _check_unwritten_states(prob::EsmProblem, pp, dofs)
    written = Set{String}()
    for (_, op) in (pp === nothing ? () : get(pp.plan, "operators", Dict()))
        union!(written, String.(get(op, "writes", String[])))
    end
    dynamic = Set{String}()
    if prob.stripped !== nothing
        union!(dynamic, (block.name for block in prob.stripped.z_layout))
    end
    for eq in only(values(prob.run_file.models)).equations
        role, name = EarthSciAST._lhs_role(eq.lhs)
        if role === :implicit
            EarthSciAST._referenced_var_names(eq.lhs, dynamic)
            EarthSciAST._referenced_var_names(eq.rhs, dynamic)
        elseif role === :definition || (role === :derivative && !EarthSciAST._is_zero_expr(eq.rhs))
            push!(dynamic, name)
        end
    end
    for (name, i) in prob.var_map
        1 <= i <= length(dofs) || continue
        stem = first(split(name, '['; limit = 2))
        dofs[i] > 0 && stem in written && continue
        stem in dynamic && throw(
            SimulateError(
                "EarthSciIntegratorAlg: nothing in EarthSciIntegrator's plan advances the state " *
                    "$name, which has an equation that may change it",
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

# Use the simulator's canonical names for its parameter classes and for
# locating authored defaults. Preserve keys only known to the runtime.
function _parameter_overrides(r::_InlineTestSolve)
    aliases = EarthSciAST._resolve_merged_renames(r.problem.merged_renames, r.parameter_overrides)
    table = EarthSciAST.NameTable(keys(r.problem.param_classes))
    overrides, unknown, ambiguous, collisions = EarthSciAST.canonicalize_keys(Any, table, aliases)
    if !isempty(ambiguous) || !isempty(collisions)
        return aliases
    end
    for k in unknown
        overrides[k] = aliases[k]
    end
    return overrides
end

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

# The planned run of `_write_run_plan`. The runs of one analysis share a plan
# (`r.plans`, an `EarthSciAST._RunPlans`) when they plan the same document
# with the same values written in, under the same run configuration, interval
# and output times: only the parameter vector and initial state differ, and
# each run sets both before it runs. Plans stay on disk until the analysis
# finishes. Only the most recently used runtime stays loaded.
function _plan_for(r::_InlineTestSolve, raw, bake, config, tspan, times, dir, scratch)
    if r.plans === nothing
        model = _write_run_plan(r, raw, bake, config, tspan, dir, scratch)
        return model === nothing ? (nothing, nothing) : _build_run(dir, model, times)
    end
    written = JSON3.write([[k, _row_major(v)] for (k, v) in sort!(collect(bake); by = first)])
    key = (written, config === nothing ? nothing : config.path, tspan, times, r.reltol, r.abstol)
    entry = get!(r.plans.entries, key) do
        home = mktempdir()
        files = String[]
        push!(r.plans.cleanup, () -> (foreach(f -> rm(f; force = true), files); rm(home; recursive = true, force = true)))
        plan_dir = joinpath(home, "plan")
        model = _write_run_plan(r, raw, bake, config, tspan, plan_dir, files)
        return (; plan_dir, model)
    end
    entry.model === nothing && return nothing, nothing
    loaded = r.plans.loaded[]
    if loaded === nothing || loaded.key != key
        loaded = (; key, run = _build_run(entry.plan_dir, entry.model, times))
        r.plans.loaded[] = loaded
    end
    return loaded.run
end

# Plan and build the run of test `r` over `tspan` in `dir`, writing the
# overrides `bake` into a temporary copy of the document when there are any
# or the test or its sanitized run config needs a document of its own.
# Files written outside `dir` are pushed
# to `scratch`, for the caller to remove once the run is over. Returns the
# model path, or `nothing` if there is no operator or run configuration.
function _write_run_plan(r::_InlineTestSolve, raw, bake, config, tspan, dir, scratch)
    mkpath(dir)
    model = r.source === nothing ? nothing : abspath(r.source)
    external = config === nothing ? nothing : config.path
    if model === nothing || !isempty(bake) || _needs_document(r) || (config !== nothing && config.needs_copy)
        model, external = _scratch_documents(r, raw, bake, config, dir, scratch)
    end
    draft = if external === nothing
        _default_plan(r, model, tspan, dir)
    else
        if config.override_tolerances && config.cfg["schedule"] == "auto"
            generated = ESI.plan(external; tspan)
            splitting = generated.ctx.model.file.solver.splitting
            cfg = deepcopy(config.cfg)
            cfg["model"] = model
            cfg["schedule"] = ESI.auto_schedule(generated.ctx.ops, splitting)
            _schedule_tolerances!(cfg["schedule"], r)
            _write_json(external, cfg)
        end
        ESI.plan(external; tspan)
    end
    draft === nothing && return nothing
    ESI.write_plan(draft, dir)
    return model
end

function _build_run(dir, model, times)
    try
        return ESI.build_plan_run(dir; saveat = times, model)
    catch err
        err isa ESI.ConfigError && endswith(
            err.msg, "and the schedule root is not a leaf that substeps to land on it (run-config §4.2, §8 rule 9)"
        ) || rethrow()
        # Fixed-step composition roots can only report macro boundaries.
        # Keep the authored boundaries and split the intervals containing
        # assertions. Avoid inserting invocations of discrete schedule nodes.
        run, pp = ESI.build_plan_run(dir; saveat = Float64[], model)
        any(n -> n isa Union{ESI.EveryNode, ESI.MapNode}, ESI.allnodes(run.root)) && rethrow()
        run.tstops = sort!(unique!(vcat(run.tstops, times)))
        # Use the runtime's landing tolerance for nearly aligned grid
        # points before inserting the remaining off-grid ones.
        bounds, reasons = ESI.macro_bounds(run.tspan..., run.macro_dt, run.tstops)
        reason_at = Dict(zip(bounds[2:end], reasons))
        run.bounds = sort!(unique!(vcat(bounds, times)))
        run.reasons = [get(reason_at, t, "tstop") for t in run.bounds[2:end]]
        run.output_times = times
        return run, pp
    end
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

function _read_test_config(r::_InlineTestSolve, external)
    cfg = EarthSciAST._to_native_json(JSON3.read(read(external, String)))
    model = cfg isa AbstractDict ? get(cfg, "model", nothing) : nothing
    model isa AbstractString || throw(
        SimulateError("EarthSciIntegratorAlg: run configuration $external has no model path", ERROR_CODES.INVALID_ARGUMENT)
    )
    configured = normpath(joinpath(dirname(external), model))
    if !isfile(configured) || !(
            r.source === nothing ?
                EarthSciAST.serialize_esm_file(EarthSciAST.load_path(configured)) == EarthSciAST.serialize_esm_file(r.file) :
                realpath(configured) == realpath(r.source)
        )
        throw(
            SimulateError(
                "EarthSciIntegratorAlg: run configuration $external names a different model ($model)",
                ERROR_CODES.INVALID_ARGUMENT
            )
        )
    end
    # An inline test owns its diagnostics: its assertion times are sampled in
    # memory and it writes no configured sinks, restart files or checkpoints.
    omitted = ("output", "restart", "adjoint")
    needs_copy = any(key -> haskey(cfg, key), omitted)
    # Even when two paths name the same file, its relative references are
    # anchored at the directory of the source that the test loaded.
    needs_copy |= r.source !== nothing && dirname(configured) != dirname(abspath(r.source))
    foreach(key -> pop!(cfg, key, nothing), omitted)
    step = get(cfg, "step", nothing)
    if step isa AbstractDict && get(step, "hit", nothing) isa AbstractVector && "restart" in step["hit"]
        filter!(!=("restart"), step["hit"])
        needs_copy = true
    end
    override_tolerances = r.plans !== nothing && (r.reltol !== nothing || r.abstol !== nothing)
    if override_tolerances
        _schedule_tolerances!(cfg["schedule"], r)
        needs_copy = true
    end
    return (; path = external, cfg, needs_copy, override_tolerances)
end

function _schedule_tolerances!(node, r::_InlineTestSolve)
    node isa AbstractDict || return
    if haskey(node, "leaf") || haskey(node, "coupled")
        control = get!(node, "control", Dict{String, Any}())
        r.reltol === nothing || (control["reltol"] = r.reltol)
        r.abstol === nothing || (control["abstol"] = r.abstol)
    end
    for kind in ("sequence", "strang"), child in get(node, kind, ())
        _schedule_tolerances!(child, r)
    end
    for kind in ("subcycle", "every")
        haskey(node, kind) && _schedule_tolerances!(node[kind], r)
    end
    return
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
# at the runner's integration tolerances (the planner's when it has none).
# Discover operators through the planner's first passes because an automatic
# schedule refuses algebraic operators. No full plan is needed when there are no operators.
function _default_plan(r::_InlineTestSolve, model, tspan, dir)
    config(schedule) = Dict{String, Any}(
        "esm_integrator" => string(ESI.SPEC_VERSION), "model" => model,
        "schedule" => schedule,
        "step" => Dict{String, Any}("dt" => tspan[2] - tspan[1], "hit" => ["forcing_refresh"])
    )
    auto = _write_json(joinpath(dir, "auto.run.json"), config("auto"))
    inputs = ESI.read_inputs(auto)
    ESI.check_scope(inputs.flat, inputs.file)
    ESI.check_reserved_names(inputs.file)
    ctx = ESI.plan_context(inputs, ESI.DiffBackend(); tspan)
    ctx.terms = ESI.build_terms(ctx.model)
    ESI.mark_used_forcing!(ctx.model, ctx.terms)
    ESI.term_localities!(ctx, ctx.terms)
    ops = ESI.select_operators(ctx.model, ctx.terms, ctx.config)
    isempty(ops) && return nothing
    coupled = any(ESI.is_algebraic, values(ops))
    node = Dict{String, Any}(
        (coupled ? "coupled" : "leaf") => sort!(collect(String, keys(ops))), "alg" => "auto"
    )
    # Tolerances the runner leaves unset are the planner's own.
    control = Dict{String, Any}(k => v for (k, v) in ("reltol" => r.reltol, "abstol" => r.abstol) if v !== nothing)
    isempty(control) || (node["control"] = control)
    path = joinpath(dir, "test.run.json")
    try
        return ESI.plan(_write_json(path, config(node)); tspan)
    catch err
        err isa ESI.PlannerRefusal && err.code == "auto_stiffness_reads_forcing" || rethrow()
        # The planner cannot infer stiffness from synthetic forcing values.
        # Use a named adaptive method, including one that can advance a DAE.
        node["alg"] = coupled ? "TRBDF2" : "Tsit5"
        return ESI.plan(_write_json(path, config(node)); tspan)
    end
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

# Write the raw document with `bake` written in as defaults. Copies that
# need a run configuration resolve their references at the source and keep
# both files in the plan's scratch directory.
function _scratch_documents(r::_InlineTestSolve, raw, bake, config, dir, scratch)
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
    home = if !isempty(r.test.expression_template_imports)
        abspath(r.base_path)
    else
        src === nothing ? dir : dirname(abspath(src))
    end
    if config !== nothing
        file = EarthSciAST.load_document(raw; base_path = src === nothing ? r.base_path : home)
        coupling = EarthSciAST.expand_coupling_imports(file)
        raw = EarthSciAST.serialize_esm_file(EarthSciAST.reconstruct(file; coupling))
        model = joinpath(dir, "model.esm")
        rc = joinpath(dir, "external.run.json")
        cfg = copy(config.cfg)
        cfg["model"] = model
        raw["solver"]["external"] = rc
        _write_json(rc, cfg)
        _write_json(model, raw)
        return model, rc
    end
    model = joinpath(home, stem * ".esm")
    push!(scratch, model)
    _write_json(model, raw)
    return model, nothing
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
    candidates = isempty(path) ? [[String(owner)]] : [path, vcat([String(owner)], path)]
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
