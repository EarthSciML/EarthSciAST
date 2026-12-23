# ========================================================================
# ext/reactant_direct/batch.jl — the LANE-BATCHED scalar surface.
# ========================================================================
#
# A scalar surface (the `rhs_list` entries of an equation that declines the kernel
# path, and a materialized observed level's per-column `scalars`) is a list of
# (slot, tree) entries that are per-cell instances of one expression, differing
# only in baked-in cell data. `_oop_batch_scalars` (src/tree_walk/oop.jl) groups
# them by a structural signature that wildcards exactly the lane-varying leaves,
# lowers each group once to a lane-batched tree (`_OopBatchNode`) and leaves the
# ungroupable entries in `rest`. This file emits each group as whole-lane
# operations landing through one scatter, so a varying state leaf is one gather
# of L slots rather than L one-element slices (the read population the
# post-differentiation `enzyme-hlo-opt` pass is quadratic in).
#
# BIT-IDENTITY. Every arm performs, per lane, the operations the scalar walk
# performs for that lane's entry, in the same order: `_de_fold_terms` keeps the
# seeded ⊕-fold and the ascending-k accumulate, a ghost state-gather reads the
# same structural zero, a literal exponent stays a literal (the signature pins
# it), and a subtree that is host data in every lane is folded per lane by the
# same `_de_hostval` the scalar walk uses. With scalar batching off every entry
# is in `rest` and this file emits nothing.
#
# ORDER. `rest` first, then the groups, as the grouping orders them. Entries of
# one surface write disjoint slots and never read each other (see
# `_oop_batch_scalars`), so the reorder moves only writes.

# ---- the per-lane host fold --------------------------------------------------
#
# The batched twin of `_de_try_fold`. A batch subtree all of whose leaves are
# host data IN EVERY LANE (literals, enclosing loop counters, host parameters,
# frozen const-gathers) is evaluated here, lane by lane, and emitted as ONE
# array constant rather than as a subgraph — which is what keeps a contraction
# loop over frozen index arithmetic from emitting its whole range. Per lane it
# is `_de_hostval`'s own arithmetic, so a folded group agrees with the scalar
# walk's folded entry bit for bit.

function _de_bstatic(ctx::_DECtx, b::_E._OopBatchNode)::Bool
    hit = get(ctx.bstatic, b, nothing)
    hit === nothing || return hit
    r = _de_bstatic_uncached(ctx, b)
    ctx.bstatic[b] = r
    return r
end

function _de_bstatic_uncached(ctx::_DECtx, b::_E._OopBatchNode)::Bool
    k = b.kind
    if k === _E._NK_LITERAL || k === _E._NK_LOOPVAR
        return true
    elseif k === _E._NK_PARAM
        p = ctx.p
        p isa NamedTuple || return false
        hasproperty(p, b.sym) || return false
        return getfield(p, b.sym) isa Real
    elseif k === _E._NK_CONST_GATHER
        # Fold only if every lane's subscripts are host data, using the same
        # test as the scalar walk for each original node.
        return all(nd -> all(ch -> _de_static(ctx, ch), nd.children), b.nodes)
    elseif k === _E._NK_CONTRACTION
        return all(c -> _de_bstatic(ctx, c), b.children)
    elseif k === _E._NK_CONTRACTION_LOOP
        return _de_bstatic(ctx, b.children[1])
    elseif k === _E._NK_OP
        _de_foldable_op(b.op) || return false
        return all(c -> _de_bstatic(ctx, c), b.children)
    end
    return false
end

# Lane `l` of a host-static batch subtree, by the interpreter's own ladder —
# `_de_hostval` restricted to one lane.
function _de_bhostval(
        ctx::_DECtx, b::_E._OopBatchNode, l::Int, ::Type{T} = Float64
    )::T where {T}
    k = b.kind
    if k === _E._NK_LITERAL
        return isempty(b.lanes_f) ? b.literal : b.lanes_f[l]
    elseif k === _E._NK_LOOPVAR
        return Float64(_de_counter(ctx, b.refs[l]))
    elseif k === _E._NK_PARAM
        return Float64(getfield(ctx.p, b.sym)::Real)
    elseif k === _E._NK_CONST_GATHER
        return _de_hostval(ctx, b.nodes[l], T)
    elseif k === _E._NK_CONTRACTION
        terms = T[_de_bhostval(ctx, c, l, T) for c in b.children]
        return _de_host_fold(ctx, b.op, T(b.literal), terms)
    elseif k === _E._NK_CONTRACTION_LOOP
        body = b.children[1]
        r = b.refs[l]
        terms = T[]
        for kk in b.lo:b.step:b.hi
            _de_set_counter!(ctx, r, kk)
            push!(terms, _de_bhostval(ctx, body, l, T))
        end
        return _de_host_fold(ctx, b.op, T(b.literal), terms)
    end
    return _de_host_lazy_op(ctx, b.op, b.children, ch -> _de_bhostval(ctx, ch, l, T), T)
end

function _de_btry_fold(ctx::_DECtx, b::_E._OopBatchNode, L::Int)::Union{Nothing, _DEVal}
    b.kind === _E._NK_LITERAL && return nothing     # already one constant
    (ctx.precision !== Float64 && b.kind in _DE_FOLD_KINDS) && return nothing
    _de_bstatic(ctx, b) || return nothing
    _de_tally!(ctx, :const_folded)
    vals = Float64[_de_bhostval(ctx, b, l) for l in 1:L]
    allsame = true
    @inbounds for l in 2:L
        allsame &= isequal(vals[l], vals[1])
    end
    return allsame ? _de_const(ctx, vals[1]) : _de_arrconst(ctx, vals)
end

# ---- the walk ----------------------------------------------------------------

# Counted folds that can be represented as a rectangular term-by-lane box.
# Gather subscripts still resolve with the regular host gather machinery.
# A computed constant gather needs the scalar walk's subscript lowering.
# Every other leaf reuses the existing batch walk; nested folds keep their
# own frame and are emitted through the ordinary path.
function _de_batch_rectangular(ctx::_DECtx, b::_E._OopBatchNode)::Bool
    b.kind === _E._NK_CONST_GATHER && return _de_bstatic(ctx, b)
    b.kind in (
        _E._NK_LITERAL, _E._NK_STATE, _E._NK_PARAM, _E._NK_TIME, _E._NK_PARAM_GATHER,
        _E._NK_LOOPVAR, _E._NK_STATE_GATHER, _E._NK_OP,
    ) || return false
    return all(child -> _de_batch_rectangular(ctx, child), b.children)
end

# Resolve one rectangular column through the same loop bindings as an
# unroll. Lanes vary fastest, as for the existing seeded reduce. An entry
# outside `live` is not evaluated and holds zero.
function _de_batch_term_entries(
        f::F, ::Type{T}, ctx::_DECtx, loop::_E._OopBatchNode, L::Int, terms,
        live::Union{Nothing, Vector{Bool}} = nothing
    ) where {F, T}
    out = zeros(T, L * length(terms))
    for (j, k) in enumerate(terms)
        for r in loop.refs
            _de_set_counter!(ctx, r, k)
        end
        for l in 1:L
            q = (j - 1) * L + l
            (live === nothing || live[q]) && (out[q] = f(l))
        end
    end
    return out
end

# A discarded entry can contain an out-of-range table read or a host-folded
# op that raises a domain error. State values can be selected after emission.
function _de_rectangular_needs_mask(ctx::_DECtx, b::_E._OopBatchNode)::Bool
    b.kind === _E._NK_CONST_GATHER && return true
    b.kind === _E._NK_OP || return false
    return _de_bstatic(ctx, b) || any(child -> _de_rectangular_needs_mask(ctx, child), b.children)
end

# `live` marks the entries whose value the program uses: a host-static guard
# discards the others, and the interpreter never evaluates them, so a table read
# there may be out of range.
function _de_batch_rectangular_body(
        ctx::_DECtx, b::_E._OopBatchNode, loop::_E._OopBatchNode, L::Int, terms,
        live::Union{Nothing, Vector{Bool}} = nothing
    )::_E._OopBatchNode
    k = b.kind
    if k === _E._NK_LITERAL && isempty(b.lanes_f)
        return b
    elseif _de_bstatic(ctx, b)
        values = _de_batch_term_entries(Float64, ctx, loop, L, terms, live) do l
            _de_bhostval(ctx, b, l)
        end
        return _E._mkbatch(kind = _E._NK_LITERAL, lanes_f = values)
    elseif k === _E._NK_STATE_GATHER
        slots = _de_batch_term_entries(Int, ctx, loop, L, terms) do l
            nd = b.nodes[l]
            _E._state_gather_slot(
                nd.payload::_E._StateGather, length(nd.children),
                d -> _de_index_int(ctx, nd.children[d])
            )
        end
        return _E._mkbatch(kind = _E._NK_STATE, slots = slots)
    elseif k === _E._NK_STATE || k === _E._NK_PARAM_GATHER
        isempty(b.slots) && return b
        return _E._mkbatch(kind = k, payload = b.payload, slots = repeat(b.slots, length(terms)))
    elseif k === _E._NK_OP
        if b.op === :ifelse && length(b.children) == 3
            cond, yes, no = b.children
            if _de_bstatic(ctx, cond) &&
                    (_de_rectangular_needs_mask(ctx, yes) || _de_rectangular_needs_mask(ctx, no))
                column = _de_batch_rectangular_body(ctx, cond, loop, L, terms, live)
                taken = if !isempty(column.lanes_f)
                    map(!iszero, column.lanes_f)
                elseif live !== nothing && !iszero(column.literal)
                    live
                else
                    fill(!iszero(column.literal), L * length(terms))
                end
                other = live === nothing ? map(!, taken) : map((lv, tk) -> lv && !tk, live, taken)
                children = _E._OopBatchNode[
                    column,
                    _de_batch_rectangular_body(ctx, yes, loop, L, terms, taken),
                    _de_batch_rectangular_body(ctx, no, loop, L, terms, other),
                ]
                return _E._mkbatch(kind = k, op = b.op, payload = b.payload, children = children)
            end
        end
        children = _E._OopBatchNode[
            _de_batch_rectangular_body(ctx, child, loop, L, terms, live) for child in b.children
        ]
        return _E._mkbatch(kind = k, op = b.op, payload = b.payload, children = children)
    end
    return b
end

# Use this only where the existing fold already permits StableHLO reduction.
# Bound the temporary table by the read planner's default base budget so an
# exceptionally large contraction does not allocate a dense host term box.
# Short, binary32, and explicit balanced folds retain their existing order.
function _de_counted_box_fits(ctx::_DECtx, L::Int, n::Int)
    return !ctx.tree_fold && ctx.precision === Float64 && ctx.opts.read !== :runs &&
        max(1, ctx.opts.reduce_min) <= n <= _de_gather_base_max(length(ctx.ue.m)) ÷ L
end

function _de_batch_counted(
        ctx::_DECtx, b::_E._OopBatchNode, L::Int, cache::Vector{_DEVal}
    )::Union{Nothing, _DEVal}
    terms = b.lo:b.step:b.hi
    n = length(terms)
    _de_counted_box_fits(ctx, L, n) || return nothing
    body = only(b.children)
    _de_batch_rectangular(ctx, body) || return nothing
    previous = copy(ctx.counters)
    rectangular = try
        _de_batch_rectangular_body(ctx, body, b, L, terms)
    finally
        ctx.counters = previous
    end
    flat = _de_bcast(ctx, _de_batch(ctx, rectangular, L * n, cache), L * n)
    _de_tally!(ctx, :counted_reduce_box)
    return _de_reduce_flat(ctx, b.op, b.literal, flat, L, n)
end

# The scalar surface can share the same rectangular lowering with one output
# lane. Access kernels use their own leaves and CSE tiers and stay on their
# original walk.
function _de_scalar_counted(
        ctx::_DECtx, nd::_E._Node, cache::Vector{_DEVal}
    )::Union{Nothing, _DEVal}
    spec = nd.payload::_E._ContractLoop
    _de_counted_box_fits(ctx, 1, length(spec.lo:spec.step:spec.hi)) || return nothing
    loop = _E._oop_batch_lower(_E._Node[nd])
    loop === nothing && return nothing
    return _de_batch_counted(ctx, loop, 1, cache)
end

# ---- lanes that take different routes ----------------------------------------

# One lane vector from `parts`, each the value of the lanes it names.
function _de_merge_lanes(
        ctx::_DECtx, parts::Vector{Tuple{Vector{Int}, _DEVal}}, L::Int
    )::_DEVal
    length(parts) == 1 && return parts[1][2]
    srcs = Vector{_DESlot}(nothing, L)
    for (sel, v) in parts, (j, l) in enumerate(sel)
        srcs[l] = (v, v.len == 1 ? 1 : j)
    end
    return _de_emit_runs(ctx, srcs)
end

# `ifelse` on a host-static guard, walking each branch over only the lanes that
# take it, as the scalar walk does: the interpreter never evaluates the other
# branch, whose table read may be out of range. `nothing` where the guard is not
# host data, or where both branches are used and neither reads a table: then one
# select over whole lanes gives the same values.
function _de_batch_guarded(
        ctx::_DECtx, b::_E._OopBatchNode, L::Int, cache::Vector{_DEVal}
    )::Union{Nothing, _DEVal}
    (b.op === :ifelse && length(b.children) == 3) || return nothing
    cond, yes, no = b.children
    _de_bstatic(ctx, cond) || return nothing
    (ctx.precision === Float64 || _de_host_guard32(cond)) || return nothing
    taken = Bool[_de_bhostval(ctx, cond, l, ctx.precision) != 0 for l in 1:L]
    all(taken) && return _de_batch(ctx, yes, L, cache)
    any(taken) || return _de_batch(ctx, no, L, cache)
    (_de_batch_reads_table(yes) || _de_batch_reads_table(no)) || return nothing
    parts = map(((findall(taken), yes), (findall(!, taken), no))) do (sel, branch)
        (sel, _de_batch(ctx, _E._oop_batch_lanes(branch, sel), length(sel), cache))
    end
    return _de_merge_lanes(ctx, collect(parts), L)
end

_de_batch_reads_table(b::_E._OopBatchNode)::Bool =
    b.kind === _E._NK_CONST_GATHER || any(_de_batch_reads_table, b.children)

# Keep selectors with host control flow or specialized folds on the scalar walk.
function _de_batch_selector(ctx::_DECtx, fr::_DEScalarFrame, nd::_E._Node)::Bool
    k = nd.kind
    k === _E._NK_CONST_GATHER && return _de_static(ctx, nd)
    k === _E._NK_STATE_GATHER && return true
    k === _E._NK_OP || return isempty(nd.children)
    op = nd.op
    op === :ifelse && (length(nd.children) != 3 || _de_static(ctx, nd.children[1])) && return false
    op in (:and, :or) && _de_static(ctx, nd) && return false
    op === :+ && _de_count(ctx, fr, nd) !== nothing && return false
    return all(ch -> _de_batch_selector(ctx, fr, ch), nd.children)
end

function _de_batch_cgather_plan(ctx::_DECtx, lanes, fr::_DEScalarFrame)
    first_node = first(lanes)
    cg = first_node.payload::_E._ConstGatherArray
    axes = Union{Int, Vector{Int}, _E._OopBatchNode}[]
    wraps = Symbol[]
    for d in eachindex(first_node.children)
        nodes = _E._Node[nd.children[d] for nd in lanes]
        n, pol = cg.dims[d], cg.boundary[d]
        if _de_exact_subscript(ctx, first(nodes))
            # Resolve exact axes before Float32 can round their operands.
            exact = Int[]
            for nd in nodes
                _de_subrange(ctx, nothing, nd, 0, Float64) === nothing && return nothing
                sub = _de_index_int(ctx, nd)
                (1 <= sub <= n || _de_cg_wraps(n, pol)) || return nothing
                push!(exact, _E._const_gather_sub(cg, d, sub))
            end
            push!(axes, allequal(exact) ? first(exact) : exact)
            push!(wraps, :none)
            continue
        end
        wrap = :none
        for nd in nodes
            _de_batch_selector(ctx, fr, nd) || return nothing
            # Prove each original selector before combining lanes. A failed
            # proof is diagnosed by the scalar walk in its original order.
            r = _de_subrange(ctx, fr, nd)
            r === nothing && return nothing
            if !_de_cg_inside(r, n)
                _de_cg_wraps(n, pol) || return nothing
                wrap = pol
            end
        end
        axis = _E._oop_batch_lower(nodes)
        axis === nothing && return nothing
        push!(axes, axis)
        push!(wraps, wrap)
    end
    return (; cg, axes, wraps)
end

function _de_batch_cgather_emit(ctx::_DECtx, plan, L::Int, cache::Vector{_DEVal})::_DEVal
    subs = map(plan.axes) do axis
        axis isa _E._OopBatchNode || return axis
        return _de_un(ctx, _hlo.round_nearest_afz, _de_batch(ctx, axis, L, cache))
    end
    return _de_cg_emit(ctx, plan.cg, subs, plan.wraps)
end

function _de_batch_cgather(
        ctx::_DECtx, b::_E._OopBatchNode, L::Int, cache::Vector{_DEVal}
    )::Union{Nothing, _DEVal}
    L > 1 || return nothing
    nodes = b.nodes

    # The outer signature hides both the table and its selectors. Group by
    # payload identity and per-axis selector signatures in first-appearance order.
    # Exact axes can share a group even when their host expressions differ.
    by_table = IdDict{_E._ConstGatherArray, Dict{Tuple, Vector{Int}}}()
    groups = Vector{Int}[]
    host = Int[]
    for (l, nd) in enumerate(nodes)
        if _de_static(ctx, nd)
            push!(host, l)
            continue
        end
        sig = Tuple(_de_exact_subscript(ctx, ch) ? "" : _E._oop_batch_sig(ch) for ch in nd.children)
        any(isnothing, sig) && return nothing
        by_selector = get!(() -> Dict{Tuple, Vector{Int}}(), by_table, nd.payload::_E._ConstGatherArray)
        group = get!(by_selector, sig) do
            push!(groups, Int[])
            return last(groups)
        end
        push!(group, l)
    end

    # Check all groups before emitting anything so a failed proof falls back
    # to the scalar walk with the original diagnostic order.
    fr = _DEScalarFrame(cache, nothing)
    plans = [_de_batch_cgather_plan(ctx, view(nodes, group), fr) for group in groups]
    any(isnothing, plans) && return nothing
    if isempty(host) && length(groups) == 1
        return _de_batch_cgather_emit(ctx, only(plans), L, cache)
    end
    pieces = _DEVal[
        _de_bcast(ctx, _de_batch_cgather_emit(ctx, plan, length(group), cache), length(group))
            for (group, plan) in zip(groups, plans)
    ]
    if !isempty(host)
        push!(pieces, _de_arrconst(ctx, Float64[_de_hostval(ctx, nodes[l]) for l in host]))
        push!(groups, host)
    end
    val = _de_concat(ctx, pieces)
    order = reduce(vcat, groups)
    return issorted(order) ? val : _de_gather_op(ctx, val, invperm(order))
end

# ---- the walk over lanes -----------------------------------------------------
#
# Returns a length-`L` lane vector, or a length-1 value where the subtree is
# lane-invariant — `_de_bin` / `_de_fold_terms` broadcast the two together, so
# they are interchangeable exactly as they are in the batch lowering.

function _de_batch(
        ctx::_DECtx, b::_E._OopBatchNode, L::Int,
        cache::Vector{_DEVal}
    )::_DEVal
    folded = _de_btry_fold(ctx, b, L)
    folded === nothing || return folded
    k = b.kind
    if k === _E._NK_LITERAL
        return isempty(b.lanes_f) ? _de_const(ctx, b.literal) :
            _de_arrconst(ctx, b.lanes_f)
    elseif k === _E._NK_STATE
        # THE READ THIS FILE EXISTS FOR: L one-element slices become one gather.
        isempty(b.slots) && return _de_read(ctx, ctx.ue, b.idx, :state)
        if any(iszero, b.slots)
            # A rectangular counted fold can flatten a state gather's
            # structural ghosts alongside its ordinary slot numbers.
            srcs = _DESlot[s == 0 ? nothing : _de_src(ctx, ctx.ue, s) for s in b.slots]
            return _de_emit_runs(ctx, srcs)
        end
        return _de_gather(ctx, ctx.ue, b.slots)
    elseif k === _E._NK_PARAM
        return _de_param(ctx, b.sym)
    elseif k === _E._NK_TIME
        return ctx.t
    elseif k === _E._NK_CACHED
        (1 <= b.idx <= length(cache)) ||
            _de_refuse(
            ctx,
            "a lane-batched `_NK_CACHED` read",
            "the group references CSE slot $(b.idx) on a surface emitted " *
                "without a CSE cache."
        )
        return cache[b.idx]
    elseif k === _E._NK_PARAM_GATHER
        return _de_buffer_read(ctx, b.payload::Vector{Float64}, isempty(b.slots) ? b.idx : b.slots)
    elseif k === _E._NK_LOOPVAR
        # Per lane: congruent trees may bind DIFFERENT enclosing loops at this
        # position, so read each lane's own counter.
        refs = b.refs
        v1 = _de_counter(ctx, refs[1])
        all(r -> _de_counter(ctx, r) == v1, refs) && return _de_const(ctx, Float64(v1))
        return _de_arrconst(ctx, Float64[Float64(_de_counter(ctx, r)) for r in refs])
    elseif k === _E._NK_CONST_GATHER
        gathered = _de_batch_cgather(ctx, b, L, cache)
        gathered === nothing || return gathered
        return _de_concat(ctx, _DEVal[_de_scalar(ctx, nd, cache) for nd in b.nodes])
    elseif k === _E._NK_STATE_GATHER
        # Per-lane slot resolution on host, then ONE read of the slot map.
        # A ghost lane is a STRUCTURAL ZERO in the read (`_DEMap`'s `nothing`),
        # which is the same 0.0 the scalar arm returns for it.
        nds = b.nodes
        srcs = Vector{_DESlot}(undef, length(nds))
        @inbounds for l in eachindex(nds)
            nd = nds[l]
            slot = _E._state_gather_slot(
                nd.payload::_E._StateGather, length(nd.children),
                d -> _de_index_int(ctx, nd.children[d])
            )
            srcs[l] = slot == 0 ? nothing : _de_src(ctx, ctx.ue, slot)
        end
        return _de_emit_runs(ctx, srcs)
    elseif k === _E._NK_CONTRACTION_LOOP
        rectangular = _de_batch_counted(ctx, b, L, cache)
        rectangular === nothing || return rectangular
        # The whole group's reduction in ONE loop of `length(lo:step:hi)`
        # whole-lane steps: write every lane's counter, evaluate the body once
        # over lanes, fold. Per lane this is the scalar loop's ascending-k fold
        # from the same 0̄.
        body = b.children[1]
        refs = b.refs
        terms = _DEVal[]
        for kk in b.lo:b.step:b.hi
            @inbounds for r in refs
                _de_set_counter!(ctx, r, kk)
            end
            push!(terms, _de_batch(ctx, body, L, cache))
        end
        return _de_fold_terms(ctx, b.op, b.literal, terms)
    elseif k === _E._NK_CONTRACTION
        terms = _DEVal[_de_batch(ctx, c, L, cache) for c in b.children]
        return _de_fold_terms(ctx, b.op, b.literal, terms)
    elseif k === _E._NK_OP
        if (b.op === :^ || b.op === :pow) && length(b.children) == 2
            e = b.children[2]
            if e.kind === _E._NK_LITERAL && isempty(e.lanes_f)
                base = _de_batch(ctx, b.children[1], L, cache)
                return _de_bin(ctx, _hlo.power, base, _de_const(ctx, e.literal))
            end
        end
        guarded = _de_batch_guarded(ctx, b, L, cache)
        guarded === nothing || return guarded
        exact = _de_exact_compare(ctx, b)
        exact === nothing || return exact
        c = _DEVal[_de_batch(ctx, ch, L, cache) for ch in b.children]
        return _de_op(ctx, b.op, c)
    end
    return _de_refuse(
        ctx,
        "the lane-batched node kind $(_de_kindname(k))",
        "no arm of `_de_batch` lowers it. The batch lowering " *
            "(`_oop_batch_lower`) and this walk must cover the same kinds; a kind " *
            "it can group and this cannot is the gap."
    )
end

# ---- one scalar surface ------------------------------------------------------
#
# The batch surface in SSA form: the leftover singles through the
# per-entry scalar walk, then each group as one whole-lane evaluation landing
# through one write into the target slot map.

function _de_scalar_surface!(
        ctx::_DECtx, out::_DEMap,
        sb::_E._OopScalarBatches, cache::Vector{_DEVal},
        what::AbstractString
    )
    for (slot, nd) in sb.rest
        _de_rule!(ctx, "$what for $(_de_slotname(ctx, slot))") do
            _de_write!(ctx, out, Int[slot], _de_scalar(ctx, nd, cache))
        end
    end
    for g in sb.groups
        slots = g.slots
        _de_rule!(
            ctx,
            "$what for the lane-batched group writing " *
                "$(_de_slotsname(ctx, slots))"
        ) do
            val = _de_batch(ctx, g.root, length(slots), cache)
            _de_tally!(ctx, :scalar_batch)
            _de_write!(ctx, out, slots, val)
        end
    end
    return nothing
end
