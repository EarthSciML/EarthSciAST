# tree_walk/build_classify.jl — equation pre-lowering, the build-owned variable classification
# (geometry, inline, materialized and const array observeds), the variable
# partition, and the observed / derivative split with its slot plan.

# ============================================================
# 2b. Build-pipeline stages
# ============================================================
# Each helper below is one stage of `_build_evaluator_impl`, extracted with
# explicit inputs/outputs so the impl body reads as a pipeline. Function names
# follow the stage banners in the impl; bodies are the original blocks.

# ---- Stage: observed synthesis + equation pre-lowering ----
# Three model-level rewrites, in order:
#  1. SYNTHESIS (universal): observed variables may be defined by their
#     `expression` field rather than an explicit equation; synthesize an
#     observed equation `name = expression` for each so-defined observed
#     (skipping any an equation already defines) so they flow through the same
#     ISR-resolution / observed-substitution pipeline as equation-defined
#     observeds. This is the transitive-inlining path that lets a DEEP
#     algebraic chain — e.g. the flattened Rothermel fire-physics chain of a
#     run file — resolve through `_build_evaluator`
#     with NO caller pre-inlining (`_resolve_observed` collapses the chain to a
#     fixed point). Synthesis only adds equations for observeds lacking one,
#     so an equation-defined model is unchanged by it.
#     Indexed observed definitions have already been normalized at build entry.
#  2. ELEMENTWISE ARRAY-OBSERVED FOLD (WS4): fold every array-shaped observed
#     whose lowered defining RHS is elementwise (a level-set's `U_n`, `S_n`, …)
#     into its readers, so a discretization-agnostic PDE leaf can be authored
#     with readable intermediate array fields rather than one inlined `D(ψ,t)`
#     RHS. Producer-defined array observeds (`psi_x`, `grad_mag`) survive for
#     `_array_inline_vars`. Must run BEFORE the whole-array lift so the state
#     equation carries the folded RHS.
#  3. WHOLE-ARRAY DECLARED-SHAPE DERIVATIVE LIFT: a whole-array
#     `D(state) = <array rhs>` over a declared shape is lifted into the
#     per-cell `faq` form the derivative partition consumes (see
#     `_lift_wholearray_deriv_equations`). Spatial-operator zeroing over a
#     structurally-0-D field is done EARLIER, in flatten, so a raw
#     spatial `D` reaching the
#     compiler directly (a hand-built Model, never discretized) still
#     hard-errors as the pipeline-violation guard requires. No-op for a model
#     without a whole-array D.
# Returns `(equations, folded_array_obs)`.
function _prepare_model_equations(
        model::Model; index_sets = nothing, live_array_names = (),
        initial_conditions = Dict{String, Float64}(),
        derived_extents = _EMPTY_DERIVED_EXTENTS, derived_set_extents = _EMPTY_DERIVED_EXTENTS
    )
    # esm 1.0.0: an observed unknown's defining right-hand side IS an equation
    # (esm-spec §6.3), so there is no variable-level `expression` left to
    # synthesize an equation from — the list is already complete.
    equations = model.equations
    equations, folded_array_obs, live_alias_fold = _fold_elementwise_array_observeds(
        equations, model; index_sets, live_array_names, initial_conditions, derived_extents, derived_set_extents
    )
    let var_shapes = Dict{String, Vector{String}}()
        for (n, v) in model.variables
            v.shape === nothing && continue
            var_shapes[n] = String[String(s) for s in v.shape]
        end
        arrayvars = Set{String}(n for (n, v) in model.variables if _is_array_shape(v.shape))
        equations = _lift_wholearray_deriv_equations(equations, var_shapes, arrayvars)
    end
    if live_alias_fold !== nothing
        (; substitutions, producers) = live_alias_fold
        equations = map(equations) do eq
            eq.lhs isa OpExpr && eq.lhs.op == "ic" && return eq
            rhs = isempty(producers) ? eq.rhs : _gather_producers(eq.rhs, producers, model)
            rhs = _substitute_shared(rhs, substitutions)
            return rhs === eq.rhs ? eq : Equation(eq.lhs, rhs; _comment = eq._comment)
        end
    end
    return equations, folded_array_obs
end

# ---- Stage: geometry variable discovery ----
# Classify the geometry-related observeds of the model:
#  * `setup_vars` / `defs` — build-once ARRAY observeds (per-pair overlap
#    areas, A_ij, constant reduction tables), materialized at setup and
#    excluded from the ODE partition / observed substitution — build-once
#    functions of the const inputs.
#  * `inline_vars` — live-field geometry observeds: array observeds
#    that are NOT build-once setup vars because they read a live `param_arrays`
#    buffer (the conservative-regrid output F_tgt = A_ij ⊗ F_src / A_j is the
#    motivating case). The interpreter INLINES them into the array-state RHS
#    that consumes them, so the build-time `index(faq,…)` reducer collapses
#    `index(F_tgt, j)` to F_tgt's body; the compiled builds fill each into a
#    per-call buffer instead (`_move_geometry_inline_vars!`). Empty
#    (byte-identical) for files whose geometry outputs are all const-fed
#    (they stay setup vars).
# `has_setup_geometry` gates the setup-vars discovery / materialization.
function _discover_geometry_vars(
        model::Model, equations::Vector{Equation}, g::_DefGraph,
        param_arrays::AbstractDict, vi_vars::Set{String}; index_sets = nothing
    )
    has_geometry_seed = _model_has_setup_join_reduction(equations)
    pre_state_names = setdiff(Set{String}(solver_unknowns(model)), vi_vars)
    has_setup_geometry = has_geometry_seed ||
        _model_has_setup_const_reduction(
        model, g, index_sets,
        union!(copy(pre_state_names), (String(k) for k in keys(param_arrays)))
    )
    setup_vars = Set{String}()
    defs = Dict{String, ASTExpr}()
    inline_vars = Set{String}()
    reclassified = Set{String}()
    if has_setup_geometry
        live_param_names = Set{String}(String(k) for k in keys(param_arrays))
        setup_vars, defs, live_tainted =
            _geometry_setup_vars(
            model, g, pre_state_names, live_param_names; index_sets = index_sets
        )
        # GEOMETRY-DERIVED restriction. `live_tainted` is a DOCUMENT-WIDE set:
        # every var transitively reading a live `param_arrays` buffer. The
        # inlining below is meant for the geometry LIVE-FIELD outputs only — the
        # `F_tgt = A_ij ⊗ F_src / A_j` shape that mixes setup-const weights with a
        # live source field and so cannot be materialized at setup. Live taint
        # ALONE does not identify those: in a flattened multi-model document
        # nearly every array observed is live-tainted, because `flatten` merges
        # all models and the met forcing reaches all of them.
        #
        # Without this restriction ONE overlap-area regrid — in ONE model
        # — inlined every live array observed of every UNRELATED model into its
        # readers. Adding an NEI regrid to reseact.esm swept in ~500 observeds
        # across DryDepositionGas / FastJX / WetDeposition / Transport3D,
        # including the whole RHS of the air-mass continuity equation
        # (`divh_fix`, `Mz`, `dPSdt`, `dp`), which would route host equations
        # into the array-equation compiler and its per-cell tier. Geometry in one
        # model must not change how another model's equations compile.
        #
        # Derived = reads a geometry setup var, transitively. The
        # regrid's own outputs still qualify (they read `A_ij`), so the motivating
        # met→fire coupling edge is unchanged.
        #
        # Constant reduction tables alone (`_is_setup_const_reduction`) are
        # not geometry: they inline no live reader. A document's `join`
        # reduction (`has_geometry_seed`, `_is_setup_join_reduction`) need not
        # be a setup var at all — a state-dependent one is not — so the seeds
        # are the setup vars of the geometry itself (`_setup_geometry`), not
        # the tables. Otherwise a table turned every live observed reading it
        # into a live-field geometry observed: a derivative document's
        # chain-rule terms under a guard were then spliced into one another,
        # dozens deep, until the build was killed.
        geometry = _setup_geometry(setup_vars, g, model, index_sets)
        geom_derived = _readers_of(g, geometry)
        table_readers = has_geometry_seed ? _readers_of(g, setdiff(setup_vars, geometry)) : Set{String}()
        obs_here = Set{String}(observed_unknowns(model))
        for (name, v) in model.variables
            (
                has_geometry_seed && name in obs_here && _is_array_shape(v.shape) &&
                    !(name in setup_vars) &&
                    name in live_tainted && (name in geom_derived || name in table_readers) && haskey(defs, name) &&
                    defs[name] isa OpExpr
            ) || continue
            if name in geom_derived || _has_gated_aggregate(defs[name])
                push!(inline_vars, name)
            else
                push!(reclassified, name)
            end
        end
    end
    return (;
        has_setup_geometry, setup_vars, defs, inline_vars, reclassified,
    )
end

# The setup vars of `setup` that are geometry: the setup `join` reductions
# (`_is_setup_join_reduction`: a gated aggregate, or an ungated one with
# reductions nested two deep), the setup vars computed from them, and the
# ones they read that are not constant reduction tables (the bin buffers a
# `join` gates on). A constant reduction table (`_is_setup_const_reduction`)
# and what is computed from tables alone are not geometry.
function _setup_geometry(setup::Set{String}, g::_DefGraph, model::Model, index_sets)
    geometry = Set{String}(n for n in setup if _is_setup_join_reduction(g.defs[n]))
    isempty(geometry) && return geometry
    scalar_params = Set{String}(
        n for (n, v) in model.variables if v.type == ParameterVariable && !_is_array_shape(v.shape)
    )
    tables = Set{String}()
    pending = Dict{String, Int}()
    for n in setup
        n in geometry && continue
        if _is_setup_const_reduction(g.defs[n], index_sets, scalar_params)
            push!(tables, n)
        else
            pending[n] = count(r -> r in setup, g.reads[n])
        end
    end
    # A derived table has at least one setup dependency, and every setup
    # dependency is a table. Literal inputs and coefficients are outside `setup`.
    frontier = collect(tables)
    while !isempty(frontier)
        n = pop!(frontier)
        for r in get(g.readers, n, ())
            haskey(pending, r) || continue
            pending[r] -= 1
            pending[r] == 0 || continue
            push!(tables, r)
            push!(frontier, r)
        end
    end
    frontier = collect(geometry)
    while !isempty(frontier)
        n = pop!(frontier)
        for r in g.reads[n]
            (r in setup && !(r in geometry) && !(r in tables)) || continue
            push!(geometry, r)
            push!(frontier, r)
        end
        for r in get(g.readers, n, ())
            (r in setup && !(r in geometry)) || continue
            push!(geometry, r)
            push!(frontier, r)
        end
    end
    return geometry
end

# A newly reclassified producer can fill cells a lazy reader never reaches.
# Prove the common dense elementwise case and propagate unproven reads to their
# consumers. Setup tables have already been evaluated independently of guards.
function _unsafe_guarded_fills(
        candidates, setup, g, model, index_sets, derived_extents, const_arrays, param_arrays
    )
    sets = index_sets === nothing ? Dict{String, IndexSet}() : index_sets
    function dense_range(spec)
        spec isa AbstractVector && length(spec) != 2 && return nothing
        return _cell_static_range(spec, sets, derived_extents)
    end
    function axes_of(name)
        a = get(param_arrays, name, get(const_arrays, name, nothing))
        a === nothing || return a isa Array ? axes(a) : nothing
        v = get(model.variables, name, nothing)
        (v !== nothing && v.shape !== nothing) || return nothing
        shape_axes = map(s -> dense_range(IndexSetRef(s)), v.shape)
        def = get(g.defs, name, nothing)
        if def !== nothing
            def isa OpExpr && _is_array_faq(def) && def.ranges !== nothing || return nothing
            length(shape_axes) == length(def.output_idx) || return nothing
            all(zip(shape_axes, def.output_idx)) do (axis, k)
                k isa AbstractString && axis !== nothing && axis == dense_range(get(def.ranges, k, nothing))
            end || return nothing
        end
        return shape_axes
    end
    fill_safety = IdDict{OpExpr, Bool}()
    function safe_fill(e)
        e isa OpExpr || return false
        return get!(fill_safety, e) do
            check_fill(e)
        end
    end
    function check_fill(e)
        _is_array_faq(e) && e.ranges !== nothing || return false
        (
            e.filter === nothing && e.join === nothing && e.join_gates === nothing &&
                e.distinct !== true && e.reduce === nothing && e.semiring === nothing &&
                length(e.output_idx) == length(e.ranges) &&
                all(k -> k isa AbstractString && haskey(e.ranges, k), e.output_idx) &&
                allunique(e.output_idx)
        ) || return false
        ranges = Dict(k => dense_range(r) for (k, r) in e.ranges)
        all(r -> r isa AbstractUnitRange && first(r) == 1, values(ranges)) || return false
        memo = IdDict{OpExpr, Bool}()
        function safe(x)
            x isa Union{NumExpr, IntExpr} && return true
            x isa VarExpr && return haskey(ranges, x.name)
            x isa OpExpr || return false
            return get!(memo, x) do
                safe_op(x)
            end
        end
        function safe_op(x)
            _tpl_structless(x) || return false
            if x.op == "index"
                length(x.args) >= 2 || return false
                target = x.args[1]
                ax = if target isa VarExpr && !haskey(ranges, target.name)
                    axes_of(target.name)
                elseif safe_fill(target)
                    # Shape promotion can wrap an inline-ranged FAQ in a
                    # second FAQ that gathers it on the synthetic axes.
                    map(k -> dense_range(target.ranges[k]), target.output_idx)
                else
                    nothing
                end
                (ax !== nothing && length(ax) == length(x.args) - 1) || return false
                return all(zip(ax, @view(x.args[2:end]))) do (axis, sub)
                    axis === nothing && return false
                    sub isa IntExpr && return sub.value in axis
                    sub isa VarExpr && haskey(ranges, sub.name) || return false
                    r = ranges[sub.name]
                    return isempty(r) || (first(r) in axis && last(r) in axis)
                end
            end
            if x.op == "^"
                length(x.args) == 2 || return false
                power = x.args[2]
                return power isa IntExpr && power.value >= 0 && safe(x.args[1])
            end
            return x.op in ("+", "-", "*", "/", "abs", "exp", "min", "max", "ifelse", "<", "<=", ">", ">=", "==", "!=") &&
                all(safe, x.args)
        end
        return e.expr_body !== nothing && safe(e.expr_body)
    end
    seen = Set{String}()
    unsafe = Set{String}()
    frontier = collect(candidates)
    while !isempty(frontier)
        n = pop!(frontier)
        (n in seen || n in setup || !haskey(g.defs, n)) && continue
        push!(seen, n)
        safe_fill(g.defs[n]) || push!(unsafe, n)
        append!(frontier, g.reads[n])
    end
    return union!(_readers_of(g, unsafe), unsafe)
end

# ---- Stage: live-field geometry observeds → the materialized path ----
# A live-field geometry observed (`inline_vars` above) is, in the compiled
# builds, handed to the promoted-array-observed set, so it gets a buffer filled
# once per right-hand-side call (`_collect_materialized_array_obs`) whose fill
# compiles its definition on its own (live source gathers included), and its
# readers gather that buffer.
#
# Spliced into its readers instead, its whole body is paid once per reader
# cell, and a chain of them nests multiplicatively. "Live-field geometry" is a
# transitive property (reads a live buffer and, through any chain, a geometry
# setup array), so in a flattened document it also takes in observeds far from
# the regrid: a derivative document's cotangent of a column sum, read inside a
# scalar reduction over the grid, unrolled that column sum into the
# reduction's loop body at every point, a generated function too large for
# Julia to infer in reasonable time. Observeds reached through lazy branches
# stay inline so a fill cannot evaluate cells that their readers skip.
#
# A GATED one (its definition holds a `join` or `filter` aggregate, as the
# `conservative_overlap_apply_gated` regrid over a live source field does)
# cannot be spliced at all: the `index(obs, j)` beta-reduction declines an
# aggregate with a join or filter (`index(aggregate) with join/filter`). So one
# that is read but does not get a buffer is refused by name and with the reason
# (`_refuse_unmaterialized_gated`) rather than with the reader's error; an
# ungated one that gets no buffer keeps the inline path of every unbuffered
# promoted array observed. `esm_problem` usually cuts the state-free ones into
# per-refresh caches before this (the discrete-cadence split); an
# `rhs_program` build has no such cut (its forcing is an argument of every
# call). The interpreter also buffers a joined producer when a sweep reads it
# unconditionally at each cell of its frame. The sweep resolves its indices
# symbolically, where an inline joined aggregate cannot resolve its gates.
#
# Returns the gated names moved.
_has_gated_aggregate(e::ASTExpr) = _any_subexpr_once(e) do x
    x isa OpExpr && (x.join !== nothing || x.join_gates !== nothing || x.filter !== nothing)
end

function _move_geometry_inline_vars!(
        geom_inline_vars::Set{String}, array_inline_vars::Set{String},
        equations::Vector{Equation}, graph::_DefGraph, model::Model, recur_vars::Set{String},
        guarded::Set{String}
    )
    gated = Set{String}()
    isempty(geom_inline_vars) && return gated
    if _array_obs_inline_forced()
        isempty(recur_vars) && return gated
        for r in recur_vars
            def = graph.defs[r]
            def isa OpExpr && _is_faq_op(def.op) || continue
            outputs = _output_idx_strings(def)
            shape = model.variables[r].shape
            length(outputs) == length(shape) || continue
            sweep_axes = Dict(zip(outputs, shape))
            _foreach_recur_unconditional(def) do e
                e isa OpExpr && e.op == "index" && length(e.args) >= 2 || return
                operand = e.args[1]
                operand isa VarExpr || return
                name = operand.name
                (name in geom_inline_vars && !(name in recur_vars)) || return
                producer = graph.defs[name]
                producer isa OpExpr && (producer.join !== nothing || producer.join_gates !== nothing) || return
                # Both buffers require dense frames. Matching distinct sweep axes
                # to the producer's declared index sets covers its whole frame.
                subs = @view e.args[2:end]
                producer_shape = model.variables[name].shape
                length(subs) == length(producer_shape) || return
                covers = all(zip(subs, producer_shape)) do (s, a)
                    s isa VarExpr && get(sweep_axes, s.name, nothing) == a
                end
                covers && allunique((s::VarExpr).name for s in subs) && push!(gated, name)
            end
        end
        setdiff!(geom_inline_vars, gated)
        union!(array_inline_vars, gated)
        return gated
    end
    for eq in equations
        eq.lhs isa VarExpr || continue
        name = (eq.lhs::VarExpr).name
        name in geom_inline_vars || continue
        if _has_gated_aggregate(eq.rhs)
            push!(gated, name)
        elseif name in guarded
            continue
        end
        delete!(geom_inline_vars, name)
        push!(array_inline_vars, name)
    end
    return gated
end

function _guarded_geometry_reads(equations, graph::_DefGraph, model::Model)
    guarded = Set{String}()
    names = Set(keys(graph.defs))
    seen = _ObsSeen()
    mark(e) = _obs_mark_refs!(e, names, guarded, seen)
    visited = IdDict{OpExpr, Nothing}()
    for eq in Iterators.flatten((equations, model.initialization_equations))
        _foreach_subexpr_once(eq.rhs, visited) do e
            e isa OpExpr || return
            for (i, arg) in enumerate(e.args)
                _op_arg_conditional(e.op, i) && mark(arg)
            end
            if e.expr_body !== nothing &&
                    (e.filter !== nothing || e.join !== nothing || e.join_gates !== nothing)
                mark(e.expr_body)
            end
            e.values === nothing || foreach(mark, e.values)
        end
    end
    # A dependency of a guarded observed can also be reached under the guard.
    frontier = collect(guarded)
    while !isempty(frontier)
        for name in graph.reads[pop!(frontier)]
            (name in names && !(name in guarded)) || continue
            push!(guarded, name)
            push!(frontier, name)
        end
    end
    return guarded
end

# Raise for the first (in name order) of the gated live-field geometry
# observeds in `skipped` (name => why its buffer was not made).
function _refuse_unmaterialized_gated(skipped::AbstractDict{String, String})
    isempty(skipped) && return
    name = minimum(keys(skipped))
    throw(
        TreeWalkError(
            "E_TREEWALK_GATED_OBSERVED",
            "array observed '$(name)' is a `join`/`filter` aggregate over a live " *
                "forcing field, which this build can only evaluate into a buffer " *
                "filled once per right-hand-side call (it cannot be spliced into " *
                "its readers), but it gets no buffer: $(skipped[name])"
        )
    )
end

# ---- Stage: promoted array observeds (shape-promotion inlining) ----
# An array-shaped observed defined by a `faq` is inlined into its readers
# via the same index beta-reduction as a live-field geometry observed
# (`index(obs, i…)` collapses to the faq body) — it carries no ODE
# partition slot. This generalizes the geometry `inline_vars` to the
# non-geometry case, so a `promote_downstream_shapes`-lifted physics chain
# (scalar authored, array after promotion) runs with no per-cell runner logic.
# Excludes anything the geometry path already owns. Empty (byte-identical) for
# a system with no array observeds.
#
# The on-disk `faq` spelling (schema v0.8.0) and `makearray` qualify the
# same way when they PRODUCE an array (non-empty `output_idx` / regions): a
# general array-shaped observed authored as an aggregate map — an edge-indexed
# flux field, a ragged-contraction rule output like the MPAS `div(flux)`
# lowering — is exactly the promoted-faq case, just spelled with the
# public op name. A SCALAR reduction (empty `output_idx`) is not an array
# producer and keeps the scalar-observed path.
# A bare transpose also qualifies for per-cell gathers when the build cannot
# fold it into a const array.
function _collect_array_inline_vars(
        model::Model, equations::Vector{Equation},
        geom_setup_vars::Set{String}, geom_inline_vars::Set{String}
    )
    array_inline_vars = Set{String}()
    observed_here = Set{String}(observed_unknowns(model))
    for eq in equations
        eq.lhs isa VarExpr || continue
        name = (eq.lhs::VarExpr).name
        (
            name in geom_setup_vars || name in geom_inline_vars
        ) && continue
        haskey(model.variables, name) || continue
        v = model.variables[name]
        (name in observed_here && _is_array_shape(v.shape)) || continue
        (
            eq.rhs isa OpExpr && (
                (eq.rhs::OpExpr).op in ("faq", "transpose") ||
                    _is_array_producer(eq.rhs)
            )
        ) || continue
        push!(array_inline_vars, name)
    end
    return array_inline_vars
end

# ---- Stage: FACTORED array observeds (the array analogue of the scalar slot) ----
#
# STOP INLINING ARRAY OBSERVEDS INTO EVERY READER. `_collect_array_inline_vars`
# above hands the whole class to the `index(obs, i…)` beta-reduction, which
# splices the observed's WHOLE defining body into each gather site. A
# discretization stencil gathers its operand at many points (a PPM rule reads it
# at 7 offsets, across ~7 `makearray` regions), so ONE array observed is
# duplicated ~50× per reader, and a chain of array observeds nests
# MULTIPLICATIVELY — the build allocates until it is killed before the solve
# starts.
#
# A materialized array observed is instead evaluated ONCE PER RHS CALL into a
# dense buffer, in dependency order, and every reader GATHERS that buffer. The
# buffer lives in the same flat vector as the state (slots `n_states+1…`), so a
# reader's `index(obs, i…)` resolves through the SAME `array_var_info`/`var_map`
# path a state array's gather does: no new node kind, no new access descriptor,
# full affine/stencil coverage, and — because the read compiles to `_NK_STATE` —
# the cadence classifier (const_tier.jl) calls it DYNAMIC for free, which is what
# it must be for a state-dependent field. It is also eltype-generic, so an
# AD-driven `f!` (`Dual` state or `Dual` parameters) differentiates THROUGH the
# buffer instead of truncating it to Float64 (the reason the discrete-cadence
# `pgather` cache — a state-FREE field — could not be reused here).
#
# WHAT STAYS INLINED (every one of these keeps its own path, untouched):
#   * geometry `inline_vars` / setup vars / `const`-op + bare-alias array
#     observeds — none of them is
#     in `array_inline_vars` to begin with;
#   * the discrete-cadence and const-cadence cadence cuts (they are removed from
#     `array_inline_vars` BEFORE this selection runs, so a per-refresh cache is
#     never also a per-call buffer), plus anything a discrete-cadence fill reads
#     (its fill kernel runs outside the RHS, where the buffer is not filled);
#   * an observed whose declared shape does not resolve to concrete extents, or
#     whose defining aggregate's own output ranges are not the dense `1…n` the
#     buffer layout addresses;
#   * observeds in `compiler=:interpreter` outside a sweep's unconditional
#     dependencies. Both build forms materialize on the same terms — see the
#     `mat_array_vars` note in `_build_lower_and_classify`.
#
# GHOST CELLS. A materialized observed is a first-class array field of its
# declared shape, so a gather OUTSIDE that shape reads the ghost literal 0.0 —
# identical to the rule for an array STATE, and to a `makearray`-defined
# observed's own "no region covers ⇒ 0" default.
_array_obs_inline_forced() = _compiler_plan_now().name === :interpreter

# Inspect the cell expression, preserving the lazy paths the per-cell
# interpreter follows. Nested contractions and regions can skip terms.
function _foreach_recur_unconditional(f, body::ASTExpr)
    if body isa OpExpr && _is_faq_op(body.op)
        (body.filter === nothing && body.join === nothing && body.join_gates === nothing) ||
            return nothing
        body = body.expr_body
    end
    seen = Base.IdSet{OpExpr}()
    function visit(e)
        if e isa VarExpr
            f(e)
        elseif e isa OpExpr && !(e in seen)
            push!(seen, e)
            _is_self_indexed_op(e.op) && e.op != "index" && return nothing
            f(e)
            for (i, arg) in enumerate(e.args)
                _cse_arg_conditional(e.op, i) || visit(arg)
            end
        end
        return nothing
    end
    visit(body)
    return nothing
end

# The producer buffers the interpreter can fill for the given roots. A
# dependency read solely under a guard stays an expression in its reader.
function _recur_unconditional_reach(defs, roots)
    live = Set{String}()
    frontier = String[n for n in roots]
    while !isempty(frontier)
        n = pop!(frontier)
        n in live && continue
        push!(live, n)
        if haskey(defs, n)
            _foreach_recur_unconditional(defs[n]) do e
                e isa VarExpr && push!(frontier, e.name)
            end
        end
    end
    return live
end

# Non-observed equations seed RHS reachability. Builds that own an initial
# state also seed from explicit `ic` and initialization system equations.
function _array_obs_root_equations(model, equations, include_initialization)
    active = (
        eq for eq in equations if !(eq.lhs isa VarExpr) &&
            (include_initialization || !_is_ic_node(eq.lhs))
    )
    return Iterators.flatten((active, include_initialization ? model.initialization_equations : ()))
end

# A call that receives a whole array needs its producer to have a buffer when
# the consumer is reachable from the RHS (or the initial-state build).
function _whole_array_call_observeds(root_equations, graph::_DefGraph, roots, candidates)
    required = Set{String}()
    calls = _call_table()
    (calls === nothing || isempty(candidates)) && return required
    seen = IdDict{OpExpr, Nothing}()
    function inspect(body)
        return _foreach_subexpr_once(body, seen) do e
            _tpl_is_call(e) && e.bindings !== nothing || return
            slots = _call_array_slots(calls.tt, e)
            slots === nothing && return
            for (k, v) in e.bindings
                if v isa VarExpr && v.name in candidates && _tpl_binding_sentinel(k) in slots
                    push!(required, v.name)
                end
            end
        end
    end
    frontier = String[n for n in roots]
    for eq in root_equations
        inspect(eq.rhs)
        append!(frontier, _referenced_var_names(eq.lhs))
        append!(frontier, _referenced_var_names(eq.rhs))
    end
    live = Set{String}()
    while !isempty(frontier)
        name = pop!(frontier)
        (name in live || !haskey(graph.defs, name)) && continue
        push!(live, name)
        inspect(graph.defs[name])
        append!(frontier, graph.reads[name])
    end
    return required
end

# A whole-array argument can be filled eagerly by the interpreter when its
# producer is a numeric FAQ over fixed integer ranges with only state gathers.
# State gathers have zero ghosts. Parameter and observed reads can fail in
# cells the template never reads, so leave those producers at their read sites.
function _eager_interpreter_call_array(producer, state_ranks, tt::_TplTable)
    producer isa OpExpr && _is_faq_op(producer.op) || return false
    producer.ranges !== nothing && producer.expr_body !== nothing || return false
    (
        producer.filter === nothing && producer.join === nothing &&
            producer.join_gates === nothing && producer.distinct !== true &&
            producer.semiring === nothing && producer.reduce in (nothing, "+", "*")
    ) || return false
    all(values(producer.ranges)) do range
        range isa IndexSetRef && return _tpl_iset_extent(tt, range) !== nothing
        return range isa AbstractVector && length(range) == 2 && _is_const_int_range(range)
    end || return false
    indices = keys(producer.ranges)
    isindex(e) = e isa IntExpr || (e isa VarExpr && e.name in indices)
    function safe(e)
        (e isa NumExpr || isindex(e)) && return true
        e isa OpExpr && _tpl_structless(e) || return false
        if e.op == "index"
            length(e.args) >= 2 || return false
            target = e.args[1]
            return target isa VarExpr && !(target.name in indices) &&
                get(state_ranks, target.name, 0) == length(e.args) - 1 &&
                all(isindex, @view(e.args[2:end]))
        end
        if e.op == "^"
            # Also safe with ieee_math disabled.
            length(e.args) == 2 || return false
            power = e.args[2]
            return power isa IntExpr && power.value >= 0 && safe(e.args[1])
        end
        return e.op in ("+", "-", "*", "exp") && all(safe, e.args)
    end
    return safe(producer.expr_body)
end

# Candidate set: the promoted array observeds (post cadence cut) that are not
# read by a discrete-cadence fill. `discrete_defs_refs` is the set of names
# reachable from the discrete fills through the observed definitions.
#
# `why`, when given, receives a reason for each candidate that is READ but not
# materialized (an unread one costs nothing inlined and is not recorded).
function _collect_materialized_array_obs(
        model::Model, equations::Vector{Equation},
        array_inline_vars::Set{String}, discrete_vars::Set{String};
        why::Union{Nothing, Dict{String, String}} = nothing,
        roots = (), include_initialization::Bool = true
    )
    inline = _array_obs_inline_forced()
    (isempty(array_inline_vars) || (inline && isempty(roots))) && return Set{String}()
    defs = Dict{String, ASTExpr}()
    for eq in equations
        eq.lhs isa VarExpr && (defs[(eq.lhs::VarExpr).name] = eq.rhs)
    end
    # Names a discrete-cadence fill can reach: its fill kernel runs at refresh
    # time (outside `f!`), where a per-call observed buffer holds stale values —
    # so anything it reads keeps the inline path.
    blocked = Set{String}()
    if !isempty(discrete_vars)
        frontier = String[n for n in discrete_vars]
        while !isempty(frontier)
            n = pop!(frontier)
            haskey(defs, n) || continue
            for r in _referenced_var_names(defs[n])
                r in blocked && continue
                push!(blocked, r); push!(frontier, r)
            end
        end
    end
    # LIVE names: everything the non-observed equations can reach through the
    # observed definitions. Builds that own an initial state also seed from
    # explicit `ic` and initialization system equations.
    # An observed NOTHING reads costs nothing while it is inlined — its body is
    # spliced into no reader — but a buffer would be refilled on every RHS call
    # forever. So an unread diagnostic array observed keeps the inline path.
    live = inline ? _recur_unconditional_reach(defs, roots) : Set{String}()
    if !inline
        frontier = String[n for n in roots]
        seed(e) = append!(frontier, collect(_referenced_var_names(e)))
        for eq in _array_obs_root_equations(model, equations, include_initialization)
            seed(eq.lhs); seed(eq.rhs)
        end
        while !isempty(frontier)
            n = pop!(frontier)
            n in live && continue
            push!(live, n)
            haskey(defs, n) && seed(defs[n])
        end
    end
    out = Set{String}()
    observed_here = Set{String}(observed_unknowns(model))
    for name in array_inline_vars
        name in live || continue
        if name in blocked
            why === nothing || (
                why[name] = "a discrete-cadence fill reads it, and that fill " *
                    "runs outside the right-hand side, where the buffer is not filled"
            )
            continue
        end
        v = get(model.variables, name, nothing)
        if !(v !== nothing && name in observed_here && _is_array_shape(v.shape))
            why === nothing || (why[name] = "it is not an array-shaped observed")
            continue
        end
        push!(out, name)
    end
    # STRUCTURAL positions (mirrors the scalar slot plan's `_obs_structural_refs!`):
    # a buffer read is a RUNTIME value, so an observed referenced where the build
    # needs a CONCRETE value — a gather SUBSCRIPT, an aggregate range bound, an
    # integral bound, a value-invention key — must stay
    # inlined. The gather TARGET itself is exempt: `index(obs, i…)` naming a
    # materialized observed is exactly the buffer read.
    if !isempty(out)
        dynamic = _state_time_observeds(defs, Set{String}(ode_states(model)), out)
        hits = Set{String}()
        seen = _ObsSeen()
        for eq in equations
            _array_obs_structural_refs!(eq.lhs, out, hits, seen)
            _array_obs_structural_refs!(eq.rhs, out, hits, seen)
        end
        # A state- or time-dependent observed read in a subscript is a
        # run-time gather either way, so only its other structural uses keep
        # it inlined.
        if !isempty(dynamic)
            setdiff!(hits, dynamic)
            seen = _ObsSeen()
            for eq in equations
                _array_obs_structural_refs!(
                    eq.lhs, dynamic, hits, seen;
                    runtime_subscripts = true
                )
                _array_obs_structural_refs!(
                    eq.rhs, dynamic, hits, seen;
                    runtime_subscripts = true
                )
            end
        end
        # esm 1.0.0: an observed's definition is an equation, so the loop above
        # has already seen every one of them.
        setdiff!(out, hits)
        if why !== nothing
            for name in hits
                why[name] = "it is read where the build needs a concrete value " *
                    "(a gather subscript, a range or integral bound, a key or a " *
                    "table axis), which a per-call buffer cannot supply"
            end
        end
    end
    return out
end

# The names in `cands` whose definition reads a continuous state or `t`,
# directly or through the other observeds in `defs`.
function _state_time_observeds(
        defs::AbstractDict, state_names::Set{String},
        cands::Set{String}
    )
    memo = Dict{String, Bool}()
    function dyn(n::String, stack::Set{String})
        haskey(memo, n) && return memo[n]
        (haskey(defs, n) && !(n in stack)) || return false
        push!(stack, n)
        d = defs[n]
        st, tm = _def_state_time_refs(d, state_names)
        r = st || tm || _anyof(m -> m != n && dyn(m, stack), _referenced_var_names(d))
        delete!(stack, n)
        memo[n] = r
        return r
    end
    return Set{String}(n for n in cands if dyn(n, Set{String}()))
end

# STRUCTURAL-POSITION scan for ARRAY observeds — `_obs_structural_refs!`
# (build_classify.jl) with one exemption: that walker flags EVERYTHING under an
# `index` gather, including the gather's own target, because a scalar
# observed's value must be build-time-known there. For an ARRAY observed the
# target IS the array being read, so a bare-name target that names a candidate
# is skipped while every SUBSCRIPT (and a computed target) still flags.
# Shares the (node, mode) visited-set discipline of `_obs_structural_refs!`.
function _array_obs_structural_refs!(
        e::ASTExpr, names::Set{String}, hits::Set{String},
        seen; runtime_subscripts::Bool = false
    )
    e isa OpExpr || return nothing
    bits = get(seen, e, 0x00)
    bits == 0x00 || return nothing   # spine-visited, or mark-all (its superset)
    seen[e] = _OBS_SEEN_SPINE
    if e.op == "index"
        # Only the SUBSCRIPTS are build-time-resolved (`_eval_const_int`, which
        # knows loop indices and const arrays). The gather TARGET is either the
        # array being read — a materialized observed's buffer, resolved by name —
        # or an inline array PRODUCER whose region/aggregate body is an ordinary
        # EXPRESSION position (`_resolve_index_of_{makearray,faq}` resolves
        # the selected value through `_resolve_indices`), so recurse into it
        # rather than flagging its whole subtree. With `runtime_subscripts`,
        # a subscript is scanned like any expression. The caller passes only
        # observeds whose values require a runtime gather, such as those that
        # read the state or `t` and recurrences read from a sweep buffer.
        for k in 2:length(e.args)
            runtime_subscripts ?
                _array_obs_structural_refs!(
                    e.args[k], names, hits, seen;
                    runtime_subscripts = true
                ) :
                _obs_mark_refs!(e.args[k], names, hits, seen)
        end
        isempty(e.args) ||
            _array_obs_structural_refs!(
            e.args[1], names, hits, seen;
            runtime_subscripts = runtime_subscripts
        )
        return nothing
    end
    if e.ranges !== nothing
        for (_, v) in e.ranges
            v isa AbstractVector || continue
            for b in v
                b isa ASTExpr && _obs_mark_refs!(b, names, hits, seen)
            end
        end
    end
    e.lower === nothing || _obs_mark_refs!(e.lower::ASTExpr, names, hits, seen)
    e.upper === nothing || _obs_mark_refs!(e.upper::ASTExpr, names, hits, seen)
    e.key === nothing || _obs_mark_refs!(e.key::ASTExpr, names, hits, seen)
    for a in _operands(e)
        _array_obs_structural_refs!(
            a, names, hits, seen;
            runtime_subscripts = runtime_subscripts
        )
    end
    e.expr_body === nothing ||
        _array_obs_structural_refs!(
        e.expr_body::ASTExpr, names, hits, seen;
        runtime_subscripts = runtime_subscripts
    )
    e.filter === nothing ||
        _array_obs_structural_refs!(
        e.filter::ASTExpr, names, hits, seen;
        runtime_subscripts = runtime_subscripts
    )
    if e.values !== nothing
        for v in e.values
            _array_obs_structural_refs!(
                v, names, hits, seen;
                runtime_subscripts = runtime_subscripts
            )
        end
    end
    return nothing
end

# The dense per-dimension extents of a materialized array observed's buffer.
#
# The DECLARED SHAPE is the authority whenever it resolves: it is what a reader's
# `index(obs, i…)` addresses, and therefore what the buffer's cell keys must
# match. A `faq` producer ALSO carries its own (already
# range-resolved) output ranges — those size the buffer when there is no
# resolvable declared shape, and when both are present they must AGREE. A
# disagreement means the producer does not actually cover the declared field —
# the corpus has one such observed, whose `output_idx` repeats a single loop
# name (`["gl", "gl"]`) so its "rank-2" output ranges are really one axis twice.
# Inlining tolerates that (the gather beta-reduces per reader); a buffer cannot,
# so decline and leave it inlined.
#
# Returns `nothing` — i.e. keep the inline path — when the extents do not
# resolve, disagree, are not a dense `1…n` per dimension (the layout the
# column-major cell keys address), or repeat an output-index name.
function _materialized_obs_dims(
        def::ASTExpr, shape, index_sets::AbstractDict,
        derived_extents::AbstractDict
    )
    declared = _declared_shape_extents(shape, index_sets, derived_extents)
    produced = nothing
    if def isa OpExpr && _is_faq_op((def::OpExpr).op)
        dop = def::OpExpr
        idx_names = _output_idx_strings(dop)
        if !isempty(idx_names)
            length(unique(idx_names)) == length(idx_names) || return nothing
            ranges = _ranges_dict(dop)
            dims = Int[]
            for n in idx_names
                haskey(ranges, n) || return nothing
                r = try
                    _expand_int_range(ranges[n])
                catch err
                    # A range this pass cannot read as a dense integer interval
                    # means "not a declared-dims producer" — decline. Running
                    # out of memory does not: declining here would hide that
                    # behind a shape the caller reports some other way.
                    _is_resource_error(err) && rethrow()
                    return nothing
                end
                (!isempty(r) && first(r) == 1 && _is_unit_run(r)) || return nothing
                push!(dims, length(r))
            end
            produced = dims
        end
    end
    if declared !== nothing && produced !== nothing
        declared == produced || return nothing
    end
    dims = declared === nothing ? produced : declared
    dims === nothing && return nothing
    # A `makearray` producer must be indexable at the declared rank (its regions
    # carry one `[lo, hi]` pair per dimension); a mismatch would only surface as
    # a gather-arity error deep in the fill compile, so decline here instead.
    if def isa OpExpr && (def::OpExpr).op == "makearray"
        regs = (def::OpExpr).regions
        (regs === nothing || isempty(regs) || length(regs[1]) != length(dims)) &&
            return nothing
    end
    return dims
end

# ---- Stage: const-op array observeds (in-file polygon rings / source fields) ----
# A `const`-op observed with an ARRAY shape (`src_poly[cell,vert,coord]`, a
# `F_src[cell]` field, an MPAS mesh subsystem's connectivity/geometry factors)
# is build-time literal data, not a scalar observed and not a state.
# Materialize each into the const-array registry (so a fused-leaf aggregate
# gathers `index(src_poly,i)` at setup and an ODE reads `index(F_src,i)`) and
# exclude it from the ODE partition. This holds with or without setup
# geometry (a geometry-free unstructured document's mesh data, esm-spec §4.6).
#
# When `register_coord_buffers` (setup geometry or value invention present):
# a build-time BINNING-COORDINATE observed (an inline reduce aggregate over
# geometry, e.g. `src_lon[i] = min_v src_poly[i,v,1]`) is derived once by the
# AbstractDict front-door and supplied to the typed build as a `const_arrays`
# entry (RFC §8.6.1 purity). Like a `const`-op ring stack it is build-time
# literal data feeding the broad phase, so materialize it into the const
# arrays and drop it from the ODE partition — not a scalar observed / state.
# Returns `(const_obs_vars, const_obs_arrays)`.
function _collect_const_obs_arrays(
        model::Model, const_arrays::AbstractDict,
        register_coord_buffers::Bool
    )
    const_obs_vars = Set{String}()
    const_obs_arrays = Dict{String, Array{Float64}}()
    obs_defs = observed_definitions(model)
    for (name, v) in model.variables
        defn = get(obs_defs, name, nothing)
        (
            defn !== nothing && _is_array_shape(v.shape) &&
                _is_const_op(defn)
        ) || continue
        const_obs_arrays[name] = _constant_array_values(_constant_operand(defn)::OpExpr)
        push!(const_obs_vars, name)
    end
    if register_coord_buffers
        for (name, v) in model.variables
            defn = get(obs_defs, name, nothing)
            (
                defn !== nothing && _is_array_shape(v.shape) &&
                    haskey(const_arrays, name) && !(name in const_obs_vars) &&
                    !_is_const_op(defn)
            ) || continue
            const_obs_arrays[name] = Array{Float64}(const_arrays[name])
            push!(const_obs_vars, name)
        end
    end
    return const_obs_vars, const_obs_arrays
end

# ---- Stage: bare-alias array observeds (keyed-factor re-exposure, §4.6) ----
# An array-shaped observed defined by a BARE reference to another array
# variable (`nEdgesOnCell := mesh.nEdgesOnCell` — the MPAS wiring contract:
# a mesh subsystem's const factors re-exposed under the bare names a grid's
# ragged index set and rule bodies resolve) is build-time data under a second
# name. Follow the alias chain to its const-backed array and register the
# alias as a const array too, excluded from the ODE partition. An alias names
# its operand's axes by index set (esm-spec §4.3.4), so values whose declared
# axes are a permutation of the alias's are permuted into the alias's order
# (`_alias_in_own_axes`). A `transpose` or integer-shape `reshape` of such an
# operand (esm-spec §4.3.5) is build-time data too and is folded the same way.
# Only chains ending at a `const`-op observed / caller `const_arrays` entry
# resolve. A transpose the build cannot fold uses per-cell gathers.
# Mutates `const_obs_arrays` and `const_obs_vars` and removes folded
# transposes from `array_inline_vars`.
function _register_bare_alias_arrays!(
        const_obs_arrays::Dict{String, Array{Float64}},
        const_obs_vars::Set{String},
        model::Model, equations::Vector{Equation};
        const_arrays::AbstractDict,
        geom_setup_vars::Set{String}, geom_inline_vars::Set{String},
        array_inline_vars::Set{String}
    )
    alias_defs = Dict{String, ASTExpr}()
    for eq in equations
        eq.lhs isa VarExpr && (alias_defs[(eq.lhs::VarExpr).name] = eq.rhs)
    end
    obs_defs = observed_definitions(model)
    declared(n) = (v = get(model.variables, n, nothing); v === nothing ? nothing : v.shape)
    # `(values, declared axes of the values)` of a const-backed expression, or
    # `nothing`. `depth` caps an alias cycle.
    function resolve(e::ASTExpr, depth::Int)
        depth > length(alias_defs) + 1 && return nothing
        if e isa VarExpr
            tgt = (e::VarExpr).name
            if haskey(const_obs_arrays, tgt)
                return const_obs_arrays[tgt], declared(tgt)
            elseif haskey(const_arrays, tgt)
                return Array{Float64}(const_arrays[tgt]), declared(tgt)
            elseif get(obs_defs, tgt, nothing) !== nothing && _is_const_op(obs_defs[tgt])
                return _constant_array_values(_constant_operand(obs_defs[tgt])::OpExpr), declared(tgt)
            end
            rhs = get(alias_defs, tgt, nothing)
            rhs === nothing && return nothing
            r = resolve(rhs, depth + 1)
            r === nothing && return nothing
            return _alias_in_own_axes(r[1], declared(tgt), r[2]), declared(tgt)
        elseif e isa OpExpr && (e::OpExpr).op in ("transpose", "reshape") &&
                length((e::OpExpr).args) == 1
            o = e::OpExpr
            r = resolve(o.args[1], depth + 1)
            r === nothing && return nothing
            x = r[1]
            if o.op == "transpose"
                return permutedims(x, _transpose_perm(o, ndims(x)) .+ 1), nothing
            end
            (o.shape === nothing || !all(d -> d isa Integer, o.shape)) && return nothing
            ext = Int[Int(d) for d in o.shape]
            prod(ext) == length(x) || return nothing
            return reshape(x, ext...), nothing
        end
        return nothing
    end
    for (name, v) in model.variables
        (haskey(obs_defs, name) && _is_array_shape(v.shape)) || continue
        (
            name in const_obs_vars || name in geom_setup_vars ||
                name in geom_inline_vars
        ) && continue
        rhs = get(alias_defs, name, nothing)
        (
            rhs isa VarExpr ||
                (rhs isa OpExpr && (rhs::OpExpr).op in ("transpose", "reshape"))
        ) || continue
        r = resolve(rhs, 0)
        r === nothing && continue
        const_obs_arrays[name] = _alias_in_own_axes(r[1], v.shape, r[2])
        push!(const_obs_vars, name)
        # A folded transpose is already available to every reader as a const array.
        delete!(array_inline_vars, name)
    end
    return nothing
end

# Values laid out in the declared axes `src` (index-set names), in the axis
# order `own` declares: `matrix: [cols, rows]` read as `permuted: [rows, cols]`
# is `permuted[r, c] = matrix[c, r]` (esm-spec §4.3.4, axis order is
# immaterial). Anything that is not one permutation of the same named axes
# keeps its layout.
function _alias_in_own_axes(arr::AbstractArray, own, src)
    (own === nothing || src === nothing) && return Array{Float64}(arr)
    own_axes, src_axes = String[string(a) for a in own], String[string(a) for a in src]
    (
        own_axes != src_axes && length(own_axes) == ndims(arr) && allunique(own_axes) &&
            sort(own_axes) == sort(src_axes)
    ) || return Array{Float64}(arr)
    return permutedims(arr, [findfirst(==(a), src_axes) for a in own_axes])
end

# ---- Stage: variable partition ----
# Split `model.variables` into the ODE partition: scalar parameter names
# (sorted), scalar observed names, state-variable names, and the scalar
# parameters whose value arrives as data. A variable a build mechanism owns
# (`_partition_owner`) carries no partition slot. An array-shaped parameter must
# be array-backed (const data or a live `param_arrays` buffer; the scalar `p`
# tuple stays homogeneous Float64); an array-shaped observed must be owned.
function _partition_variables(
        model::Model, cls::_VariableClasses;
        vi_vars::Set{String}, const_arrays::AbstractDict, param_arrays::AbstractDict
    )
    param_names = String[]
    observed_names = String[]
    state_var_names = Set{String}()
    # Scalar parameters whose value arrives as data (`_scalar_supplied_data`),
    # with their build-time value; they take no `p` slot.
    supplied_scalars = Dict{String, Float64}()
    # The unknown split is derived (esm-spec §6.3.1): an ODE state or an
    # algebraic unknown occupies a slot the solver integrates or solves; an
    # observed unknown is eliminable and gets the observed bucket.
    observed_here = Set{String}(observed_unknowns(model))
    unknown_state_names = Set{String}(solver_unknowns(model))
    for (name, v) in model.variables
        _partition_owner(cls, vi_vars, name) === nothing || continue
        if name in unknown_state_names
            push!(state_var_names, name)
        elseif v.type == ParameterVariable
            # EVERY parameter lowers the same way here — constant, sampled, or
            # discrete-cadence: it is a solver-side value the update machinery
            # may rewrite at a cadence boundary, never a differentiated slot.
            # Array-shaped ⇒ it must be backed by a live forcing buffer
            # (`param_arrays`) or const data; scalar ⇒ an ordinary scalar
            # parameter slot. The taint seed for the discrete-materialize cut is
            # `keys(param_arrays)` (the buffers actually supplied), so declaring
            # the update changes no cadence semantics — it only stops the name
            # from looking like a typo.
            if _is_array_shape(v.shape)
                # An array-shaped parameter is supported only when supplied as
                # const data (e.g. polygon vertex rings, or the connectivity /
                # coordinate factors
                # a value-invention key is computed from, §5.2) OR as a live
                # forcing buffer via `param_arrays` (a discrete-cadence loader
                # buffer). Either way it is array-backed, not a scalar
                # parameter, so it is NOT added to param_names.
                haskey(const_arrays, name) || haskey(param_arrays, name) ||
                    throw(_missing_data_error(name, v))
            else
                _refuse_array_data_for_scalar(name, v, const_arrays, param_arrays)
                a = _scalar_supplied_data(name, const_arrays, param_arrays)
                if a === nothing
                    push!(param_names, name)
                else
                    supplied_scalars[name] = Float64(first(a))
                end
            end
        elseif name in observed_here
            if _is_array_shape(v.shape)
                # Every supported array-shaped observed is owned (and skipped)
                # above.
                throw(TreeWalkError("E_TREEWALK_UNSUPPORTED_SHAPE", name))
            else
                push!(observed_names, name)
            end
        end
    end
    sort!(param_names)
    return param_names, observed_names, state_var_names, supplied_scalars
end

# ---- Stage: observed substitution / derivative-equation split ----
# Partition the surviving equations into derivative equations (scalar,
# indexed, and faq `D` forms) and the observed substitution map, then
# resolve observed-into-observed references in dependency order. A live-field
# geometry observed (F_tgt …) or a promoted array observed enters the
# substitution map as a faq value; `index(obs, j)` in a reader
# beta-reduces to its body via `_resolve_indices` (
# shape-promotion). Returns an `_ObservedSplit`; its `raw` map preserves the author-declared observed-into-observed references so the
# scalar-slot plan (`_plan_observed_slots`) can compile each observed once as a
# named prelude def instead of splicing the resolved chain into every reader.
function _split_observed_and_derivatives(
        equations::Vector{Equation}, observed_names::Vector{String},
        cls::_VariableClasses, mat_array_vars::AbstractSet{String},
        array_shaped_vars::AbstractSet{String}
    )
    geom_setup_vars = cls.geom_setup_vars
    geom_inline_vars = cls.geom_inline_vars
    array_inline_vars = cls.array_inline_vars
    observed_exprs = Dict{String, ASTExpr}()
    # FACTORED array observeds are pulled OUT of the substitution map: their
    # readers gather the buffer by name (`index(obs, i…)` → a slot read), so
    # inlining their bodies is exactly what the buffer exists to avoid.
    mat_defs = Dict{String, ASTExpr}()
    derivative_eqs = Equation[]
    for eq in equations
        if eq.lhs isa VarExpr && (eq.lhs::VarExpr).name in mat_array_vars
            mat_defs[(eq.lhs::VarExpr).name] = eq.rhs
            continue
        end
        if eq.lhs isa VarExpr && (eq.lhs::VarExpr).name in geom_setup_vars
            # A build-once setup array (per-pair area / A_ij / …) — materialized
            # into a const_array at setup (RFC §6.1); not a scalar observed and
            # produces no ODE.
            continue
        elseif _is_scalar_D_lhs(eq.lhs)
            push!(derivative_eqs, eq)
        elseif _is_indexed_D_lhs(eq.lhs) || _is_faq_D_lhs(eq.lhs)
            push!(derivative_eqs, eq)
        elseif isa(eq.lhs, VarExpr) && (
                eq.lhs.name in observed_names ||
                    eq.lhs.name in geom_inline_vars ||
                    eq.lhs.name in array_inline_vars
            )
            observed_exprs[eq.lhs.name] = eq.rhs
        elseif first(_lhs_role(eq.lhs)) === :implicit &&
                !_is_spatial_derivative(_lhs_unwrap(eq.lhs))
            # An implicit equation constrains its operands without defining any
            # of them; this evaluator has no algebraic solve (esm-spec §9.6.6).
            throw(
                TreeWalkError(
                    ERROR_CODES.UNSUPPORTED_CONSTRUCT,
                    "implicit equation `$(eq)` is not " *
                        "supported by the Julia tree-walk evaluator; refusing " *
                        "the build rather than running the model without it"
                )
            )
        elseif eq.lhs isa VarExpr
            # A bare LHS naming no observed: a parameter, or a state.
            throw(
                TreeWalkError(
                    "E_TREEWALK_UNSUPPORTED_EQUATION",
                    "equation `$(first(string(eq), 200))`: its left-hand side " *
                        "'$((eq.lhs::VarExpr).name)' " *
                        "is not an unknown this equation can define (esm-spec §6.3.1): an " *
                        "equation defines an unknown, and a parameter takes its value from " *
                        "its default, an override or a coupling"
                )
            )
        else
            # Any other unsupported equation form (a spatial derivative LHS).
            throw(
                TreeWalkError(
                    "E_TREEWALK_UNSUPPORTED_EQUATION",
                    _equation_tag(eq)
                )
            )
        end
    end
    # A CAUSAL SELF-REFERENCE is not a cycle (esm-spec §4.3.1.1), and it must
    # not reach `_resolve_observed` — which would find a self-edge and report
    # `E_TREEWALK_OBSERVED_CYCLE` for
    # a document the spec calls acyclic. A recurrence is materialized (its fill
    # is an ordered sweep, recurrence_sweep.jl), so it sits in `mat_defs`; one
    # left in the substitution map is one whose buffer could not be laid out,
    # and is refused here by name. A bare self-reference keeps the cycle
    # diagnosis it earns.
    _decline_unmaterialized_recurrences(observed_exprs, array_shaped_vars)
    return _ObservedSplit(
        derivative_eqs, _resolve_observed(observed_exprs), observed_exprs, mat_defs
    )
end

# Fail closed on a recurrence definition that did not become a materialized
# observed. Its cells are defined by one another, so there is no inlined form of
# it (CONFORMANCE_SPEC §5.19.2): without the buffer its sweep writes, it cannot
# be evaluated at all, and declining loudly is the only correct behaviour.
function _decline_unmaterialized_recurrences(
        observed_exprs::Dict{String, ASTExpr},
        array_shaped_vars
    )
    for name in sort!(collect(keys(observed_exprs)))
        # CANDIDACY, exactly as CONFORMANCE_SPEC §5.19.5 defines it: an
        # array-shaped unknown with at least one `index` self-read, well
        # founded or not. A scalar self-reference has no axis to fold along
        # and can never be a recurrence, so it keeps whatever diagnosis it
        # had — the self-edge exemption must not weaken cycle handling.
        name in array_shaped_vars || continue
        recurrence_self_reference_kind(name, observed_exprs[name]; templates = _build_templates()) === :indexed || continue
        throw(
            TreeWalkError(
                "E_TREEWALK_UNSUPPORTED_RECURRENCE",
                "'$name' is defined by a causal self-reference (esm-spec §4.3.1.1): its " *
                    "own right-hand side reads `index($name, …)`. This is a well-founded " *
                    "recurrence, NOT a dependency cycle, and it is evaluated by an ordered " *
                    "sweep into a buffer laid out over its frame — but this build could not " *
                    "lay one out: its defining `faq`'s output ranges are not the dense `1…n` " *
                    "box of its declared shape, or it is owned by a mechanism that builds it " *
                    "some other way (a setup-time geometry array, a discrete-cadence cache)."
            )
        )
    end
    return nothing
end

# ---- Stage: scalar-observed slot plan (named prelude defs) ----
#
# STOP INLINING SCALAR OBSERVEDS. The author-declared name of a scalar observed
# IS a sharing declaration — splicing its body into every reader erases the name
# and then several passes (scalar CSE plus the access-kernel invariant/per-cell CSE
# tiers) re-discover the
# sharing structurally. Instead each safe scalar observed compiles ONCE as a
# NAMED PRELUDE DEF (an ordinary `_NK_CACHED` slot in the scalar CSE prelude,
# evaluated in dependency order before the equations — see `_cse_compile_scalar`);
# every scalar-equation reader references the slot.
#
# WHAT STAYS INLINED (falls back to today's `_sub_preserving` splice, i.e. the
# entry is left in the `inline` map):
#   * ARRAY-valued observeds (faq/makearray producers, geometry live fields,
#     promoted array observeds) — the `index(obs, i)` beta-reduction path is
#     untouched by design;
#   * LEAF bodies (a bare variable/literal alias) — a slot would cost a store +
#     a read to replace a bare leaf read;
#   * STRUCTURAL references — an observed read where the build needs a concrete
#     value at build time (a gather subscript, a range bound; see
#     `_obs_structural_refs!`);
#   * GUARD-ONLY references — the prelude is unconditional while the scalar
#     walkers are lazy for `ifelse`/`and`/`or`, so an observed referenced ONLY
#     under guards must not be hoisted into unconditional evaluation (same rule
#     the CSE pass applies per-key; see `_count_obs_refs!`). The demotion is a
#     fixed point: a slot kept alive only by a demoted def's references is
#     demoted in turn, so every surviving slot has an unconditional evaluation
#     site in the pre-slot walk — hoisting it introduces no new throw/NaN.
#
# The ARRAY paths (faq kernels, stencil/affine builds, discrete-cadence
# fills) receive the full resolved map and inline every observed; a
# kernel's inlined copy of a slotted observed is later collapsed onto the
# observed's slot by `_share_kernel_invariants!` when the value numbers match.
#
# Returns `(; defs, inline, n_inlined)`:
#   defs      — dependency-ordered `name => body` pairs; each body is the RAW
#               observed RHS with only the non-slot observeds substituted (so
#               slot-to-slot references stay by-name and compile to slot reads);
#   inline    — the substitution map for SCALAR equations: `resolved_obs` minus
#               the slotted names (`nothing` ⇔ no slots, so the caller passes
#               `resolved_obs` through untouched — byte-identical build);
#   n_inlined — observed equations NOT slotted (array + leaf + demoted).
function _plan_observed_slots(
        derivative_eqs::Vector{Equation},
        raw_obs::Dict{String, ASTExpr},
        resolved_obs::Dict{String, ASTExpr},
        observed_names::Vector{String}
    )
    n_total = length(raw_obs)
    none = (; defs = Pair{String, ASTExpr}[], inline = nothing, n_inlined = n_total)
    isempty(raw_obs) && return none
    obs_scalar = Set{String}(String(n) for n in observed_names)
    # (1) Candidates: author-declared scalar observeds with an interior (OpExpr)
    # body whose resolved form is still scalar-valued.
    candidates = Set{String}()
    for (name, body) in raw_obs
        name in obs_scalar || continue
        body isa OpExpr || continue
        _is_array_producer(resolved_obs[name]) && continue
        push!(candidates, name)
    end
    isempty(candidates) && return none
    scalar_rhs = ASTExpr[
        eq.rhs for eq in derivative_eqs
            if _is_scalar_D_lhs(eq.lhs) || _is_indexed_D_lhs(eq.lhs)
    ]
    # (2) Structural demotion: a candidate read in a build-time position (in a
    # scalar reader or in another candidate's def) must stay inlined.
    hits = Set{String}()
    for rhs in scalar_rhs
        _obs_structural_refs!(rhs, candidates, hits)
    end
    for name in candidates
        _obs_structural_refs!(raw_obs[name], candidates, hits)
    end
    setdiff!(candidates, hits)
    # (3) Guard-safety fixed point over the SCALAR-path reference graph. A
    # demoted candidate's def is inlined via its RESOLVED body (which contains
    # no observed names), so its references simply drop out of the next round.
    while !isempty(candidates)
        tot = Dict{String, Int}()
        unc = Dict{String, Int}()
        for rhs in scalar_rhs
            _count_obs_refs!(rhs, candidates, tot, unc)
        end
        for name in candidates
            _count_obs_refs!(raw_obs[name], candidates, tot, unc)
        end
        demote = String[n for n in candidates if get(unc, n, 0) == 0]
        isempty(demote) && break
        setdiff!(candidates, demote)
    end
    isempty(candidates) && return none
    # (4) The scalar-path inline map (non-slot observeds only) and the
    # dependency-ordered defs. A def's references to non-slot observeds are
    # substituted with their RESOLVED bodies; references to other slots stay
    # by-name. Cycles are impossible here (`_resolve_observed` already threw),
    # but fail loudly rather than assume.
    inline = Dict{String, ASTExpr}(
        k => v for (k, v) in resolved_obs
            if !(k in candidates)
    )
    order = _dependency_order(
        sort!(collect(candidates)),
        n -> String[r for r in _referenced_var_names(raw_obs[n]) if r in candidates];
        on_cycle = done -> throw(
            TreeWalkError(
                "E_TREEWALK_OBSERVED_CYCLE",
                join(sort!(collect(setdiff(candidates, done))), ",")
            )
        )
    )
    defs = Pair{String, ASTExpr}[]
    for n in order
        body = raw_obs[n]
        isempty(inline) || (body = _sub_preserving(body, inline))
        push!(defs, n => body)
    end
    return (; defs, inline, n_inlined = n_total - length(defs))
end

# Collect free reads of observed names into one result set per definition.
# Visit the expression DAG parents first so a shared child can combine its
# incoming scopes. A name is shadowed there only if every incoming path binds it.
function _observed_dependencies(body::ASTExpr, obs::Dict{String, ASTExpr})
    if body isa VarExpr
        return haskey(obs, body.name) ? String[body.name] : String[]
    end
    body isa OpExpr || return String[]

    postorder = OpExpr[]
    seen = Base.IdSet{OpExpr}()
    function visit(e)
        e isa OpExpr || return nothing
        e in seen && return nothing
        push!(seen, e)
        foreach_child(visit, e)
        push!(postorder, e)
        return nothing
    end
    visit(body)

    refs = Set{String}()
    unbound = Set{String}()
    incoming = IdDict{OpExpr, Set{String}}(body => unbound)
    for e in Iterators.reverse(postorder)
        bound = pop!(incoming, e)
        # As in `free_variables`, this node's wrt is outside its own scope.
        w = e.wrt
        if w !== nothing && haskey(obs, w) && !(w in bound)
            push!(refs, w)
        end
        inner = bound
        if _binds_any(e, obs)
            for name in _bound_symbols(e)
                haskey(obs, name) && !(name in inner) || continue
                inner === bound && (inner = copy(bound))
                push!(inner, name)
            end
        end
        foreach_child(e) do child
            if child isa VarExpr
                name = child.name
                haskey(obs, name) && !(name in inner) && push!(refs, name)
            elseif child isa OpExpr
                prior = get(incoming, child, nothing)
                if prior === nothing
                    incoming[child] = inner
                elseif prior !== inner && !isempty(prior)
                    incoming[child] = isempty(inner) ? inner : intersect(prior, inner)
                end
            end
        end
    end
    return collect(refs)
end

# Resolve observed-into-observed substitutions in dependency order. After
# this runs, no RHS in the returned dict contains another observed
# variable as a free variable — so inlining observed names into a
# model equation is a single `_sub_preserving` call.
#
# CONSUMERS: the ARRAY paths (faq kernels, stencil /
# affine builds, discrete-cadence fills) and the inline FALLBACK of the scalar
# path still splice these fully-resolved bodies. The scalar path's primary
# mechanism is now the NAMED PRELUDE SLOT (`_plan_observed_slots`, build_classify.jl),
# which compiles each safe scalar observed's RAW body once and leaves its
# references by-name — this resolved map then covers only the non-slot names.
function _resolve_observed(obs::Dict{String, ASTExpr})
    # Read dependencies from the original RHSs before inserting any observed
    # bodies, so substitution keeps each resolved producer shared by its readers.
    deps = Dict(name => _observed_dependencies(body, obs) for (name, body) in obs)
    names = sort!(collect(keys(obs)))
    order = _dependency_order(
        names, deps;
        on_cycle = _ -> throw(
            TreeWalkError("E_TREEWALK_OBSERVED_CYCLE", join(names, ","))
        )
    )
    # Substitute each original body once. All its free observed references
    # already have their final bodies, shared by every downstream reader.
    resolved = Dict{String, ASTExpr}()
    for name in order
        body = obs[name]
        resolved[name] = isempty(deps[name]) ? body : _sub_preserving(body, resolved)
    end
    return resolved
end

# ============================================================
# 5a. Scalar-observed slot planning walkers (named prelude defs)
# ============================================================
#
# A SCALAR observed compiles as a NAMED PRELUDE DEF (one `_NK_CACHED` slot,
# evaluated once per RHS call in dependency order) instead of being spliced
# into every reader — see `_plan_observed_slots` (build_classify.jl) for the plan and
# `_cse_compile_scalar` (scalar_cse.jl) for the compile. These two walkers are the
# plan's safety analyses over the RAW (pre-`_resolve_indices`) trees.

# (node, MODE)-memoized visited set for the two-mode structural scan below.
# Node identity ALONE is NOT a sound memo key here: the SAME shared node can
# sit in a STRUCTURAL position under one parent (mark-ALL mode — every
# candidate reference anywhere below it is flagged) and in an EXPRESSION
# position under another (SPINE mode — only its structural sub-positions
# flag), and the two modes collect different subsets. So each node carries a
# bit per mode. Mark-all hits are a SUPERSET of spine hits for the same node
# (every structural-position reference is a reference), so a node already
# scanned in mark-all mode is skippable in either mode, while a node scanned
# only as spine must still be re-entered for a later mark-all visit.
# Both modes are monotone set-collectors into the shared `hits`, so skipping
# a repeat visit of the same (node, mode) never loses a name — this is what
# makes the walk O(nodes + edges) on the DAGs template lowering produces
# (raw observed bodies keep subtree sharing by reference) instead of
# once-per-path exponential.
const _OBS_SEEN_SPINE = 0x01
const _OBS_SEEN_MARKALL = 0x02
const _ObsSeen = IdDict{OpExpr, UInt8}

# Collect (into `hits`) every candidate observed name referenced anywhere in
# `e` — the transitive-name primitive of the structural scan below. Same
# name/`wrt` collection as `_referenced_var_names`, but threaded through the
# shared (node, mode) visited set so repeated structural positions over one
# shared sub-DAG are scanned once.
function _obs_mark_refs!(
        e::ASTExpr, names::Set{String}, hits::Set{String},
        seen::_ObsSeen
    )
    if e isa VarExpr
        e.name in names && push!(hits, e.name)
        return nothing
    end
    e isa OpExpr || return nothing
    bits = get(seen, e, 0x00)
    (bits & _OBS_SEEN_MARKALL) == 0x00 || return nothing
    seen[e] = bits | _OBS_SEEN_MARKALL
    wrt = e.wrt
    wrt === nothing || (wrt in names && push!(hits, wrt))
    foreach_child(c -> _obs_mark_refs!(c, names, hits, seen), e)
    return nothing
end

# STRUCTURAL-POSITION scan: collect every candidate name referenced where the
# build needs a concrete value at BUILD time — a slot read (a runtime value)
# cannot stand in there, so such an observed must stay inlined:
#   * `index` gather args — the target is resolved and the subscripts are folded
#     by `_eval_const_int`, which knows only loop indices and const arrays;
#   * aggregate range BOUNDS (`_expand_int_range_dyn` folds expression bounds);
#   * `lower`/`upper` integral bounds and value-invention `key`s.
# `expr_body` / `filter` / `values` / plain args are EXPRESSION positions — an
# observed reference there survives to the compiled tree and reads its slot —
# so the scan recurses rather than flags. Visits are (node, mode)-memoized via
# `seen` (see the `_ObsSeen` note above): a spine re-entry of an already
# spine- or mark-all-visited node adds nothing to `hits` and is skipped.
function _obs_structural_refs!(
        e::ASTExpr, names::Set{String}, hits::Set{String},
        seen::_ObsSeen = _ObsSeen()
    )
    e isa OpExpr || return nothing
    bits = get(seen, e, 0x00)
    bits == 0x00 || return nothing   # spine-visited, or mark-all (its superset)
    seen[e] = _OBS_SEEN_SPINE
    if e.op == "index"
        # Everything under a gather is build-time-resolved (the target itself,
        # and each subscript through `_eval_const_int`) — flag it all.
        for a in e.args
            _obs_mark_refs!(a, names, hits, seen)
        end
        return nothing
    end
    if e.ranges !== nothing
        for (_, v) in e.ranges
            v isa AbstractVector || continue
            for b in v
                b isa ASTExpr && _obs_mark_refs!(b, names, hits, seen)
            end
        end
    end
    e.lower === nothing || _obs_mark_refs!(e.lower::ASTExpr, names, hits, seen)
    e.upper === nothing || _obs_mark_refs!(e.upper::ASTExpr, names, hits, seen)
    e.key === nothing || _obs_mark_refs!(e.key::ASTExpr, names, hits, seen)
    for a in _operands(e)
        _obs_structural_refs!(a, names, hits, seen)
    end
    e.expr_body === nothing || _obs_structural_refs!(e.expr_body::ASTExpr, names, hits, seen)
    e.filter === nothing || _obs_structural_refs!(e.filter::ASTExpr, names, hits, seen)
    if e.values !== nothing
        for v in e.values
            _obs_structural_refs!(v, names, hits, seen)
        end
    end
    return nothing
end

# GUARD-CONDITIONALITY count: tally per candidate name how many references are
# TOTAL vs UNCONDITIONAL, mirroring the CSE per-key rule (`_cse_count!` /
# `_cse_arg_conditional`): a reference under a lazy `ifelse` branch or a
# short-circuited `and`/`or` argument is CONDITIONAL. A slot is evaluated
# unconditionally in the prelude, so an observed with NO unconditional
# reference must stay inlined behind its guards (`_plan_observed_slots`).
#
# Aggregate/makearray/index subtrees count all their references CONDITIONAL:
# their build-time expansion can drop terms (an empty or join-rejected range,
# an unselected makearray region), so a reference below them is not provably
# evaluated — the conservative answer is today's inlining.
#
# Occurrences are counted as PATHS through the expression: the demotion rule
# reasons about total and unconditional occurrence counts, so this is not a
# distinct-node count. The path counts come from the unique-node walk
# (`_dag_postorder`, `_dag_path_counts`, dag.jl) over `args` edges, a barrier
# node (faq / makearray / index) being a leaf whose referenced names are
# tallied once per path to it. Additions saturate at `typemax(Int)`; the rule
# only asks whether the unconditional count is zero.
_count_obs_barrier(op::String) = _is_self_indexed_op(op)

_count_obs_kids(n::OpExpr) = _count_obs_barrier(n.op) ? () : n.args

function _count_obs_refs!(
        e::ASTExpr, names::Set{String}, tot::Dict{String, Int}, unc::Dict{String, Int}
    )
    if e isa VarExpr
        if e.name in names
            tot[e.name] = _sat_add(get(tot, e.name, 0), 1)
            unc[e.name] = _sat_add(get(unc, e.name, 0), 1)
        end
        return nothing
    end
    e isa OpExpr || return nothing
    keep(a) = a isa OpExpr
    order, pos = _dag_postorder(e::OpExpr, _count_obs_kids, keep)
    total, uncond = _dag_path_counts(
        order, pos, _count_obs_kids, keep, (n, j) -> _cse_arg_conditional(n.op, j)
    )
    for (i, n) in enumerate(order)
        t = total[i]
        if _count_obs_barrier(n.op)
            for r in _referenced_var_names(n)
                r in names && (tot[r] = _sat_add(get(tot, r, 0), t))
            end
        else
            u = uncond[i]
            for (j, a) in enumerate(_operands(n))
                (a isa VarExpr && a.name in names) || continue
                tot[a.name] = _sat_add(get(tot, a.name, 0), t)
                if u > 0 && !_cse_arg_conditional(n.op, j)
                    unc[a.name] = _sat_add(get(unc, a.name, 0), u)
                end
            end
        end
    end
    return nothing
end
