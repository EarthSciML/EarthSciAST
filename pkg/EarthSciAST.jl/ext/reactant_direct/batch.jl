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
        return all(nd -> _de_static(ctx, nd), b.nodes)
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

# Lane `l` of a host-static batch subtree, in Float64, by the interpreter's own
# ladder — `_de_hostval` restricted to one lane.
function _de_bhostval(ctx::_DECtx, b::_E._OopBatchNode, l::Int)::Float64
    k = b.kind
    if k === _E._NK_LITERAL
        return isempty(b.lanes_f) ? b.literal : b.lanes_f[l]
    elseif k === _E._NK_LOOPVAR
        return Float64(_de_counter(ctx, b.refs[l]))
    elseif k === _E._NK_PARAM
        return Float64(getfield(ctx.p, b.sym)::Real)
    elseif k === _E._NK_CONST_GATHER
        return _de_hostval(ctx, b.nodes[l])
    elseif k === _E._NK_CONTRACTION
        terms = Float64[_de_bhostval(ctx, c, l) for c in b.children]
        return _de_host_fold(ctx, b.op, b.literal, terms)
    elseif k === _E._NK_CONTRACTION_LOOP
        body = b.children[1]
        r = b.refs[l]
        terms = Float64[]
        for kk in b.lo:b.step:b.hi
            _de_set_counter!(ctx, r, kk)
            push!(terms, _de_bhostval(ctx, body, l))
        end
        return _de_host_fold(ctx, b.op, b.literal, terms)
    end
    if b.op === :ifelse
        branch = _de_bhostval(ctx, b.children[1], l) != 0 ? 2 : 3
        return _de_bhostval(ctx, b.children[branch], l)
    elseif b.op === :and
        return all(ch -> _de_bhostval(ctx, ch, l) != 0, b.children)
    elseif b.op === :or
        return any(ch -> _de_bhostval(ctx, ch, l) != 0, b.children)
    end
    c = Any[_de_bhostval(ctx, ch, l) for ch in b.children]
    return _de_host_op(ctx, b.op, c)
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

# Batch emission evaluates both arms of a select. Check their table reads
# before emitting the group, so a scalar host guard can still skip an
# unsafe read. A guard may be host-static in only some lanes.
function _de_batch_supported(
        ctx::_DECtx, b::_E._OopBatchNode, fr::_DEScalarFrame,
        loops::Vector{_E._OopBatchNode} = _E._OopBatchNode[], guarded::Bool = false
    )::Bool
    if b.kind === _E._NK_CONST_GATHER
        return !guarded || _de_guarded_cgather_safe(ctx, b, fr, loops)
    elseif b.kind === _E._NK_CONTRACTION_LOOP
        push!(loops, b)
        safe = _de_batch_supported(ctx, only(b.children), fr, loops, guarded)
        pop!(loops)
        return safe
    elseif b.kind === _E._NK_OP && b.op === :ifelse && length(b.children) == 3
        cond, yes, no = b.children
        return _de_batch_supported(ctx, cond, fr, loops, guarded) &&
            _de_batch_supported(ctx, yes, fr, loops, true) &&
            _de_batch_supported(ctx, no, fr, loops, true)
    end
    return all(child -> _de_batch_supported(ctx, child, fr, loops, guarded), b.children)
end

function _de_guarded_cgather_safe(ctx::_DECtx, b::_E._OopBatchNode, fr::_DEScalarFrame, loops)
    previous = copy(ctx.counters)
    try
        ranges = (loop.lo:loop.step:loop.hi for loop in loops)
        for counters in Iterators.product(ranges...)
            for (loop, k) in zip(loops, counters), ref in loop.refs
                _de_set_counter!(ctx, ref, k)
            end
            for nd in b.nodes
                if _de_static(ctx, nd)
                    _de_hostval(ctx, nd)
                elseif ctx.precision !== Float64 ||
                        _de_batch_cgather_plan(ctx, (nd,), fr; guarded = true) === nothing
                    return false
                end
            end
        end
        return true
    catch err
        # Resolve the failing read again only if the scalar guard selects it.
        (err isa _E.TreeWalkError || err isa DomainError) || rethrow()
        return false
    finally
        ctx.counters = previous
    end
end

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
# unroll. Lanes vary fastest, as for the existing seeded reduce.
function _de_batch_term_entries(
        f::F, ::Type{T}, ctx::_DECtx, loop::_E._OopBatchNode, L::Int, terms
    ) where {F, T}
    out = Vector{T}(undef, L * length(terms))
    for (j, k) in enumerate(terms)
        for r in loop.refs
            _de_set_counter!(ctx, r, k)
        end
        for l in 1:L
            out[(j - 1) * L + l] = f(l)
        end
    end
    return out
end

function _de_batch_rectangular_body(
        ctx::_DECtx, b::_E._OopBatchNode, loop::_E._OopBatchNode, L::Int, terms
    )::_E._OopBatchNode
    k = b.kind
    if k === _E._NK_LITERAL && isempty(b.lanes_f)
        return b
    elseif _de_bstatic(ctx, b)
        values = _de_batch_term_entries(Float64, ctx, loop, L, terms) do l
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
        children = _E._OopBatchNode[
            _de_batch_rectangular_body(ctx, child, loop, L, terms) for child in b.children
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
    _de_batch_rectangular(ctx, only(loop.children)) || return nothing
    _de_batch_supported(ctx, loop, _DEScalarFrame(cache, nothing)) || return nothing
    return _de_batch_counted(ctx, loop, 1, cache)
end

# Keep the scalar walk for selectors with host control flow or specialized
# folds. The batch walk visits both branches and emits folds generically.
function _de_batch_selector(ctx::_DECtx, fr::_DEScalarFrame, nd::_E._Node, guarded::Bool)::Bool
    k = nd.kind
    if k === _E._NK_CONST_GATHER
        _de_static(ctx, nd) || return false
        guarded && _de_hostval(ctx, nd)
        return true
    elseif k === _E._NK_STATE_GATHER
        # A comparison has a finite range even if one of its operands faults.
        if guarded
            _E._state_gather_slot(
                nd.payload::_E._StateGather, length(nd.children),
                d -> _de_index_int(ctx, nd.children[d])
            )
        end
        return true
    end
    k === _E._NK_OP || return isempty(nd.children)
    op = nd.op
    op === :ifelse && (length(nd.children) != 3 || _de_static(ctx, nd.children[1])) && return false
    op in (:and, :or) && _de_static(ctx, nd) && return false
    op === :+ && _de_count(ctx, fr, nd) !== nothing && return false
    return all(ch -> _de_batch_selector(ctx, fr, ch, guarded), nd.children)
end

function _de_batch_cgather_plan(ctx::_DECtx, lanes, fr::_DEScalarFrame; guarded::Bool = false)
    first_node = first(lanes)
    cg = first_node.payload::_E._ConstGatherArray
    axes = _E._OopBatchNode[]
    wraps = Symbol[]
    for d in eachindex(first_node.children)
        nodes = _E._Node[nd.children[d] for nd in lanes]
        n, pol = cg.dims[d], cg.boundary[d]
        wrap = :none
        for nd in nodes
            _de_batch_selector(ctx, fr, nd, guarded) || return nothing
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
    subs = _DEVal[
        _de_un(ctx, _hlo.round_nearest_afz, _de_batch(ctx, axis, L, cache)) for axis in plan.axes
    ]
    return _de_cg_emit(ctx, plan.cg, subs, plan.wraps)
end

function _de_batch_cgather(
        ctx::_DECtx, b::_E._OopBatchNode, L::Int, cache::Vector{_DEVal}
    )::Union{Nothing, _DEVal}
    # Float32 has a separate host-integer path for precision-sensitive axes.
    (L > 1 && ctx.precision === Float64) || return nothing
    nodes = b.nodes

    # The outer signature hides both the table and its selectors. Group by
    # payload identity and per-axis selector signatures in first-appearance order.
    by_table = IdDict{_E._ConstGatherArray, Dict{Tuple, Vector{Int}}}()
    groups = Vector{Int}[]
    for (l, nd) in enumerate(nodes)
        sig = Tuple(_E._oop_batch_sig(ch) for ch in nd.children)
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
    length(groups) == 1 && return _de_batch_cgather_emit(ctx, only(plans), L, cache)
    pieces = _DEVal[
        _de_bcast(ctx, _de_batch_cgather_emit(ctx, plan, length(group), cache), length(group))
            for (group, plan) in zip(groups, plans)
    ]
    val = _de_concat(ctx, pieces)
    order = reduce(vcat, groups)
    return issorted(order) ? val : _de_gather_op(ctx, val, invperm(order))
end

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

function _de_scalar_entry!(
        ctx::_DECtx, out::_DEMap, slot::Int, nd::_E._Node,
        cache::Vector{_DEVal}, what::AbstractString
    )
    _de_rule!(ctx, "$what for $(_de_slotname(ctx, slot))") do
        _de_write!(ctx, out, Int[slot], _de_scalar(ctx, nd, cache))
    end
    return nothing
end

function _de_scalar_surface!(
        ctx::_DECtx, out::_DEMap,
        sb::_E._OopScalarBatches, cache::Vector{_DEVal},
        what::AbstractString
    )
    for (slot, nd) in sb.rest
        _de_scalar_entry!(ctx, out, slot, nd, cache, what)
    end
    fr = _DEScalarFrame(cache, nothing)
    for g in sb.groups
        slots = g.slots
        if !_de_batch_supported(ctx, g.root, fr)
            for (slot, nd) in zip(slots, g.nodes)
                _de_scalar_entry!(ctx, out, slot, nd, cache, what)
            end
            continue
        end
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
