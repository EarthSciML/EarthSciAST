# ============================================================
# The compiled observed program (the output-time observed route)
# ============================================================
#
# Reading an observed at output time — `observed_field(prob, name; u, t)`, an
# inline-test assertion, an output sink — is an evaluation esm-libraries-spec
# §2.5.10 puts under the compiler's rule. Under `native` it runs a program
# compiled ONCE per build and name, from the same cascade the right-hand side
# takes: each array observed on the path to the requested one is a synthesized
# fill equation (`_materialized_fill_equation`) whose output slots are a block
# above the state in one extended value vector, exactly the factored
# array-observed levels `f!` fills on every call (`_fill_obs_levels!`), with the
# requested observed as the last level's output. A scalar observed is one
# compiled node over that vector, the scalar walker the right-hand side's
# scalar equations use. The build of a program is independent of N; a run is
# one pass over the vector.
#
# The program reads the STATE through the build's own layout, so the same
# program answers at any `(u, t)` — which is what makes a state-dependent
# observed readable at all — and the parameters it is handed at the read (the
# reading problem's, which `remake(prob; p)` swaps without a rebuild), the ones
# the build bound when it is handed none.
#
# The interpreter usually uses the build-time cellwise evaluator
# (`evaluate_cellwise`), which this program is checked against bit for bit.
# An observed whose definitions reach a causal self-reference (esm-spec
# §4.3.1.1) can take this route under `interpreter` for access to sweep and live
# forcing buffers. Its fills and recurrence sweeps use the interpreter's plan.

# Everything a program build needs from the build that produced the problem.
# Captured by `_build_compile_evaluator` into the problem's `BuildProducts`,
# bound to the problem when `esm_problem` publishes it, and holding the
# problem's programs as they are built.
mutable struct _ObsProgramCtx
    model::Model
    cls::_VariableClasses
    parts::_EquationPartition
    index_sets::AbstractDict
    # The build's state-only scope: the ODE layout, its const arrays, live
    # buffers (discrete caches included) and parameter positions.
    scope::_CompileScope
    n_states::Int
    p::Any                               # the parameter NamedTuple the build bound (the fallback)
    discrete_caches::Dict{String, Array{Float64}}
    # Every observed definition the build's split published (inlined and
    # materialized), by build name, as authored after lowering.
    defs::Dict{String, ASTExpr}
    state_names::Set{String}
    programs::Dict{String, Any}
    lock::ReentrantLock
    # The build's template call targets (`_CallTable`, call.jl), or `nothing`.
    calls::Any
end

"""
    _ObservedProgram

One compiled observed. `levels` fill the array observeds on the path to it in
dependency order over an extended vector of `n_total` slots whose first
`n_states` are the state; the result is `out_slots` of that vector, in the
ROW-MAJOR cell order of `cells` (the order `observed_field` and the inline-test
runner return), or `scalar` evaluated over it for a rank-0 observed. A
discrete-cadence field is read out of its cache instead (`cache`).
"""
struct _ObservedProgram
    name::String
    dims::Vector{Int}
    cells::Vector{Vector{Int}}
    levels::Tuple
    scalar::Any                          # `_Node` or `nothing`
    cache::Union{Nothing, _GatherBuffer}
    n_total::Int
    n_states::Int
    out_slots::Vector{Int}
    reads_state::Bool
    reads_time::Bool
end

# Whether the plan in force runs the array cascade — `native` and `xla` do,
# `interpreter` does not.
_array_cascade_on() = (
    pl = _compiler_plan_now(); pl.stencil || pl.codegen ||
        pl.array_contraction
)

# Whether `def` reads a continuous state and whether it reads `t`, in any
# expression field. Loop symbols the definition binds are not references.
function _def_state_time_refs(def::ASTExpr, state_names::Set{String})
    bound = Set{String}()
    foreach_subexpr_once(def) do e
        e isa OpExpr || return nothing
        if e.output_idx !== nothing
            for s in e.output_idx
                s isa AbstractString && push!(bound, String(s))
            end
        end
        if e.ranges !== nothing
            for k in keys(e.ranges)
                push!(bound, String(k))
            end
        end
        nothing
    end
    st = false
    tm = false
    foreach_subexpr_once(def) do e
        (e isa VarExpr && !(e.name in bound)) || return nothing
        e.name == "t" ? (tm = true) : (e.name in state_names && (st = true))
        nothing
    end
    return st, tm
end

# The row-major (last index fastest) cells of a dense `1…dims` box — the order
# every observed-field surface returns.
# Walked in that order directly: the first index of the REVERSED box varies
# fastest, so each reversed multi-index read back to front is the next cell.
function _row_major_cells(dims::AbstractVector{<:Integer})
    n = length(dims)
    out = Vector{Vector{Int}}(undef, prod(dims; init = 1))
    k = 0
    for I in CartesianIndices(Tuple(reverse(dims)))
        c = Vector{Int}(undef, n)
        @inbounds for d in 1:n
            c[d] = I[n - d + 1]
        end
        out[k += 1] = c
    end
    return out
end

# The program for build name `name`, built on first request and kept on the
# context, or `nothing` when the name is not an observed this route can take
# (the caller then takes the build-time cellwise route). Refusals raised while
# compiling propagate.
function _observed_program!(ctx::_ObsProgramCtx, name::String)
    return lock(ctx.lock) do
        haskey(ctx.programs, name) && return ctx.programs[name]
        prog = _build_observed_program(ctx, name)
        ctx.programs[name] = prog
        return prog
    end
end

# A compile against a layout of its own must not share the state slot tables
# (keyed by array name) with any other layout: a program's extended layout
# places the materialized observeds differently from the right-hand side's and
# from another program's, so a table cached under one layout reads the wrong
# slots under the next. So each program compiles in a child build context
# (`_child_build_ctx`, compiler.jl) with tables, loop registry and parameter-read
# sink of its own.
function _build_observed_program(ctx::_ObsProgramCtx, name::String)
    bc = _child_build_ctx()
    ctx.calls === nothing || (bc.state.calls = ctx.calls)
    return _with_build_ctx(() -> _build_observed_program_impl(ctx, name), bc)
end

function _build_observed_program_impl(ctx::_ObsProgramCtx, name::String)
    model = ctx.model
    v = get(model.variables, name, nothing)
    v === nothing && return nothing
    if haskey(ctx.discrete_caches, name)
        cache = ctx.discrete_caches[name]
        dims = collect(Int, size(cache))
        return _ObservedProgram(
            name, dims, _row_major_cells(dims), (), nothing,
            ctx.scope.pgather[name].flat, 0, ctx.n_states, Int[], false, false
        )
    end
    haskey(ctx.defs, name) || return nothing
    shaped = _is_array_shape(v.shape)
    # A geometry-inline observed can need the interpreter's program scope.
    if shaped && !(name in ctx.cls.array_inline_vars)
        (
            _array_obs_inline_forced() && name in ctx.cls.geom_inline_vars &&
                _interpreter_needs_observed_program(ctx, name)
        ) || return nothing
    end
    dims = Int[]
    if shaped
        d = _materialized_obs_dims(
            ctx.defs[name], v.shape, ctx.index_sets,
            ctx.parts.derived_extents
        )
        (d === nothing || isempty(d) || any(<=(0), d)) && return nothing
        length(v.shape) == length(d) || return nothing
        dims = d
    end
    # The array observeds this one reads, directly or through other observeds,
    # each materialized as a level of its own — the same factoring the
    # right-hand side applies — so a producer is evaluated once, not once per
    # cell of each reader.
    parts = ctx.parts
    cls = ctx.cls
    # Every recurrence of the build stays out of the substitution map, the ones
    # this program does not read included: a self-reference has no inlined form
    # (the right-hand side's build already materialized each of them).
    shaped_vars = Set{String}(n for (n, vv) in model.variables if _is_array_shape(vv.shape))
    recurrences = _recurrence_names(ctx.defs, shaped_vars)
    mat = _program_materialized_set(ctx, name, shaped, recurrences)
    mat_vars = collect(mat)
    split = _split_observed_and_derivatives(
        parts.equations, parts.observed_names, cls,
        union(mat, recurrences), shaped_vars
    )
    resolved_obs = split.resolved
    raw_obs = split.raw
    mat_defs = split.materialized
    # The extended layout: the state, then one block per materialized observed.
    mat_dims = Dict{String, Vector{Int}}()
    for m in mat_vars
        mat_dims[m] = m == name ? dims :
            _materialized_obs_dims(
                mat_defs[m], model.variables[m].shape,
                ctx.index_sets, parts.derived_extents
            )
    end
    cs = _extend_scope(
        ctx.scope, Pair{String, Tuple{Vector{Int}, Vector{Int}}}[
            m => (ones(Int, length(mat_dims[m])), copy(mat_dims[m])) for m in sort(mat_vars)
        ]
    )
    vm = cs.var_map
    n_total = length(vm)
    # Whether the program reads the state or `t`: a property of every body it
    # evaluates, each with the non-materialized observeds substituted in.
    st = false
    tm = false
    for m in mat_vars
        s1, t1 = _def_state_time_refs(
            _sub_preserving(mat_defs[m], resolved_obs),
            ctx.state_names
        )
        st |= s1; tm |= t1
    end
    levels = Any[]
    if !isempty(mat_vars)
        recur_names = _recurrence_names(mat_defs, mat)
        # The same sweep the right-hand side's fill levels run
        # (recurrence_sweep.jl), against this program's layout.
        recurrence = m -> m in recur_names ? _with_open_rule_label(
                () -> _compile_recurrence_sweep(
                    m, mat_defs[m], mat_dims[m],
                    get(model.variables, m, nothing), resolved_obs, cs
                ), m
            ) : nothing
        fill = m -> _materialized_fill_equations(m, mat_defs[m], mat_dims[m])
        for lvl in _materialized_obs_levels(mat_defs, mat, raw_obs)
            lv = _compile_fill_level(
                lvl, :dynamic, fill, recurrence, resolved_obs, cs, n_total;
                label_by_name = true
            )
            push!(
                levels, _inplace_fill_level(
                    lv.scalars, lv.kernels, lv.scans, lv.contractions, lv.recurrences;
                    section_label = f -> _with_open_rule_label(f, name)
                )
            )
        end
    end
    scalar = nothing
    out_slots = Int[]
    cells = shaped ? _row_major_cells(dims) : [Int[]]
    if shaped
        b = _layout_block(vm, name)
        out_slots = Int[_block_slot(b, c) for c in cells]
    else
        body = get(resolved_obs, name, nothing)
        body === nothing && return nothing
        s1, t1 = _def_state_time_refs(body, ctx.state_names)
        st |= s1; tm |= t1
        scalar = _compile_in(cs, _resolve_in(cs, body))
    end
    return _ObservedProgram(
        name, dims, cells, _tuple_tree(levels), scalar, nothing,
        n_total, ctx.n_states, out_slots, st, tm
    )
end

function _interpreter_observed_refs(def::ASTExpr)
    refs = Set{String}()
    _interpreter_observed_refs!(def, refs, IdDict{OpExpr, Nothing}())
    return refs
end

function _interpreter_observed_refs!(e::ASTExpr, refs, seen)
    if e isa VarExpr
        push!(refs, e.name)
        return nothing
    end
    (e isa OpExpr && !haskey(seen, e)) || return nothing
    seen[e] = nothing
    e.wrt === nothing || push!(refs, e.wrt)
    # A resolved overlap with no candidates reads its range bounds but never
    # evaluates its term or filter.
    if e.join_gates !== nothing && any(
            g -> isempty(g.codes_l) && g.candidates !== nothing && isempty(g.candidates), e.join_gates
        )
        e.ranges === nothing && return nothing
        for bounds in values(e.ranges)
            bounds isa AbstractVector || continue
            for b in bounds
                b isa ASTExpr && _interpreter_observed_refs!(b, refs, seen)
            end
        end
    else
        foreach_child(child -> _interpreter_observed_refs!(child, refs, seen), e)
    end
    return nothing
end

# A reachable recurrence needs a sweep buffer. If empty overlaps hide all
# recurrences, a surviving live forcing read can still need the program scope.
# The materialization pass uses pruned references in either case.
function _interpreter_needs_observed_program(
        ctx::_ObsProgramCtx, name::String; prune_empty::Bool = true
    )
    defs = ctx.defs
    haskey(defs, name) || return false
    shaped = Set{String}(n for (n, v) in ctx.model.variables if _is_array_shape(v.shape))
    seen = Set{String}()
    frontier = String[name]
    reads_live_forcing = false
    while !isempty(frontier)
        n = pop!(frontier)
        (n in seen || !haskey(defs, n)) && continue
        push!(seen, n)
        (n in shaped && recurrence_self_reference_kind(n, defs[n]; templates = _build_templates()) === :indexed) &&
            return true
        refs = prune_empty ? _interpreter_observed_refs(defs[n]) : _referenced_var_names(defs[n])
        if prune_empty && !reads_live_forcing
            reads_live_forcing = any(refs) do ref
                buffer = get(ctx.scope.pgather, ref, nothing)
                buffer !== nothing && !buffer.cache
            end
        end
        append!(frontier, refs)
    end
    return reads_live_forcing && _interpreter_needs_observed_program(ctx, name; prune_empty = false)
end

# Run `f` with `label` as the rule a refusal raised inside it names, outside
# any build (an output-time read has no build record open).
function _with_open_rule_label(f, label::String)
    rec = _BuildRecord(_compiler_plan_now())
    rec.current = label
    return _with_build_record(f, rec)
end

# The array observeds a program for `name` materializes: `name` itself when it
# is an array, and every array observed it reaches through the observed
# definitions that the right-hand side's factoring would also accept — a
# promoted array observed (`array_inline_vars`), not a discrete cache (read
# from its buffer) and not read in a structural position, where the build needs
# its value as a constant.
function _program_materialized_set(
        ctx::_ObsProgramCtx, name::String, shaped::Bool, recurrences::Set{String}
    )
    model = ctx.model
    defs = ctx.defs
    out = Set{String}()
    shaped && push!(out, name)
    seen = Set{String}([name])
    inline = _array_obs_inline_forced()
    refs(def) = inline ? _interpreter_observed_refs(def) : _referenced_var_names(def)
    frontier = collect(String, refs(defs[name]))
    while !isempty(frontier)
        r = pop!(frontier)
        (r in seen || !haskey(defs, r)) && continue
        push!(seen, r)
        append!(frontier, refs(defs[r]))
        r in ctx.cls.array_inline_vars || continue
        haskey(ctx.discrete_caches, r) && continue
        rv = get(model.variables, r, nothing)
        (rv !== nothing && _is_array_shape(rv.shape)) || continue
        d = _materialized_obs_dims(
            defs[r], rv.shape, ctx.index_sets,
            ctx.parts.derived_extents
        )
        (
            d === nothing || isempty(d) || any(<=(0), d) ||
                length(rv.shape) != length(d)
        ) && continue
        push!(out, r)
    end
    if inline
        # A reachable recurrence needs a sweep buffer even if its reader
        # has a guard. Its ordinary producers can remain inlined under guards,
        # matching the interpreter's right-hand side.
        roots = intersect(recurrences, seen)
        push!(roots, name)
        intersect!(out, _recur_unconditional_reach(defs, roots))
    end
    producers = setdiff(out, (name,))
    if !isempty(producers)
        hits = Set{String}()
        sseen = _ObsSeen()
        for n in seen
            haskey(defs, n) && _array_obs_structural_refs!(defs[n], producers, hits, sseen)
        end
        # A recurrence subscript is a runtime gather from the sweep buffer.
        # Its other structural uses still need concrete values during the build.
        gather_recurrences = intersect(hits, recurrences)
        if !isempty(gather_recurrences)
            setdiff!(hits, gather_recurrences)
            sseen = _ObsSeen()
            for n in seen
                _array_obs_structural_refs!(defs[n], gather_recurrences, hits, sseen; runtime_subscripts = true)
            end
        end
        setdiff!(out, hits)
    end
    if inline && !isempty(ctx.cls.fill_only_vars)
        # The interpreter's fill-only observeds this program reads, under a
        # guard or not, are filled over their whole range as on the
        # right-hand side (esm-spec §4.3.3); their readers keep the
        # substitution path, so the values are the substituted ones.
        reach = Set{String}()
        frontier = collect(String, _referenced_var_names(defs[name]))
        while !isempty(frontier)
            r = pop!(frontier)
            (r in reach || !haskey(defs, r)) && continue
            push!(reach, r)
            append!(frontier, _referenced_var_names(defs[r]))
        end
        union!(out, intersect(ctx.cls.fill_only_vars, reach))
    end
    return out
end

# Run `prog` at state `u` (`nothing` for a program that reads none), time `t`
# and parameters `p` — the reading problem's own, which a `remake` may have
# swapped; `nothing` reads the build's. Returns the field in row-major cell
# order. Kernel sections carry scratch, so one program runs one call at a time.
function _run_observed_program(
        ctx::_ObsProgramCtx, prog::_ObservedProgram,
        u::Union{Nothing, AbstractVector}, t::Float64,
        p = nothing
    )
    pp = p !== nothing ? p : ctx.p === nothing ? NamedTuple() : ctx.p
    if prog.cache !== nothing
        flat = _dcache_vec(prog.cache, pp, _dcache_type(pp))
        rank = length(prog.dims)
        rank <= 1 && return copy(flat)
        return vec(permutedims(reshape(flat, Tuple(prog.dims)), rank:-1:1))
    end
    if u !== nothing && length(u) != prog.n_states
        throw(
            SimulateError(
                "observed_field: `u` has $(length(u)) elements but the " *
                    "problem's state vector has $(prog.n_states)",
                ERROR_CODES.ARRAY_SHAPE_MISMATCH
            )
        )
    end
    T = _dcache_type(pp)
    return lock(ctx.lock) do
        ue = zeros(T, prog.n_total)
        u === nothing || copyto!(ue, 1, u, 1, prog.n_states)
        _fill_obs_levels!(prog.levels, ue, pp, t, T)
        prog.scalar === nothing ? ue[prog.out_slots] :
            T[_eval_node(prog.scalar, ue, pp, t)]
    end
end

# The build name a read resolves to: the component-qualified spelling first,
# then the bare one where the caller allows it — the order `_observed_field`
# looks the published forms up in.
function _program_build_name(
        ctx::_ObsProgramCtx, qualified::String,
        bare::Union{Nothing, String}
    )
    known(n) = haskey(ctx.defs, n) || haskey(ctx.discrete_caches, n)
    known(qualified) && return qualified
    (bare !== nothing && known(bare)) && return bare
    return nothing
end

# The program context `prob`'s own build captured, or `nothing` for a problem
# whose build captured none (a compiler that builds its own program).
_obs_ctx(prob) = prob.build.products.observed_ctx

# Whether a read was served by a compiled observed program: the output-time
# row's tier says so. Task-local, like the per-cell count beside it
# (compiler.jl), so another task's reads do not leak in.
const _PROGRAM_READ_KEY = :earthsci_obs_program_read

function _counting_program_reads(f)
    outer = get(task_local_storage(), _PROGRAM_READ_KEY, nothing)
    r = Ref(0)
    v = task_local_storage(f, _PROGRAM_READ_KEY, r)
    outer === nothing || (outer[] += r[])
    return v, r[]
end

_note_program_read!() =
    (
    r = get(task_local_storage(), _PROGRAM_READ_KEY, nothing);
    r === nothing || (r[] += 1); nothing
)
