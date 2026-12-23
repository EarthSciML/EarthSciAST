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
        # Fold only if every lane's subscripts are host data, as in the scalar walk.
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

# The host operators that return a value at every operand. The others can raise
# a domain error.
const _DE_TOTAL_OPS = union(
    Set{Symbol}((:+, :-, :neg, :*, :/, :min, :max, :abs, :floor, :ceil, :and, :or, :not, :ifelse)),
    keys(_DE_COMPARE)
)

# Whether resolving `b` on the host can raise: a table read, in a value or in
# a state gather's subscript, can be out of range, a subscript can divide
# inexactly, and a host-folded operator can leave its domain. A branch that
# can raise is evaluated only where its guard takes it. A state value cannot
# raise, so a select over whole lanes serves any other branch.
function _de_batch_can_raise(ctx::_DECtx, b::_E._OopBatchNode)::Bool
    b.kind === _E._NK_CONST_GATHER && return true
    b.kind === _E._NK_STATE_GATHER &&
        return any(nd -> !all(_de_total_subscript, nd.children), b.nodes)
    b.kind === _E._NK_OP && !(b.op in _DE_TOTAL_OPS) && _de_bstatic(ctx, b) && return true
    return any(child -> _de_batch_can_raise(ctx, child), b.children)
end

_de_total_subscript(nd::_E._Node)::Bool =
    nd.kind === _E._NK_LOOPVAR || (nd.kind === _E._NK_LITERAL && isinteger(nd.literal)) ||
    (
    nd.kind === _E._NK_OP && nd.op in (:+, :-, :neg, :*, :min, :max) &&
        all(_de_total_subscript, nd.children)
)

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
        # A subscript that cannot raise is resolved in a discarded entry too,
        # which keeps an affine donor one slice. Any other leaves slot 0 there.
        used = _de_batch_can_raise(ctx, b) ? live : nothing
        slots = _de_batch_term_entries(Int, ctx, loop, L, terms, used) do l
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
                    (_de_batch_can_raise(ctx, yes) || _de_batch_can_raise(ctx, no))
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
        ctx::_DECtx, parts::Vector{Tuple{Vector{Int}, _DEVal}}
    )::_DEVal
    length(parts) == 1 && return only(parts)[2]
    value = _de_concat(ctx, _DEVal[_de_bcast(ctx, v, length(sel)) for (sel, v) in parts])
    order = reduce(vcat, first.(parts))
    issorted(order) && return value
    positions = invperm(order)
    return ctx.opts.read === :runs ? _de_take(ctx, value, positions) : _de_gather_op(ctx, value, positions)
end

# `ifelse` on a host-static guard, walking each branch over only the lanes that
# take it, as the scalar walk does: the interpreter never evaluates the other
# branch, whose table read may be out of range. When both branches are safe,
# reuse the host predicate for a select over whole lanes.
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
    if !(_de_batch_can_raise(ctx, yes) || _de_batch_can_raise(ctx, no))
        return _de_op(
            ctx, :ifelse, _DEVal[
                _de_arrconst(ctx, Float64.(taken)), _de_batch(ctx, yes, L, cache), _de_batch(ctx, no, L, cache),
            ]
        )
    end
    parts = map(((findall(taken), yes), (findall(!, taken), no))) do (sel, branch)
        (sel, _de_batch(ctx, _E._oop_batch_lanes(branch, sel), length(sel), cache))
    end
    return _de_merge_lanes(ctx, collect(parts))
end

function _de_batch_cgather_plan(ctx::_DECtx, lanes, fr::_DEScalarFrame)
    first_node = first(lanes)
    cg = first_node.payload::_E._ConstGatherArray
    axes = Union{Int, Vector{Int}, _E._OopBatchNode}[]
    wraps = Symbol[]
    for d in eachindex(first_node.children)
        nodes = _E._Node[nd.children[d] for nd in lanes]
        n, pol = cg.dims[d], cg.boundary[d]
        exact = _de_exact_subscript(ctx, first(nodes))
        T = exact ? Float64 : ctx.precision
        wrap = :none
        for nd in nodes
            r = _de_subrange(ctx, fr, nd, 0, T)
            r === nothing && return nothing
            if !_de_cg_inside(r, n)
                _de_cg_wraps(n, pol) || return nothing
                wrap = pol
            end
        end
        if exact
            # Resolve and wrap in host integer arithmetic before emitting the
            # gather. In binary32, even one rounded counter can change the row.
            vals = Int[_E._const_gather_sub(cg, d, _de_index_int(ctx, nd)) for nd in nodes]
            push!(axes, allequal(vals) ? first(vals) : vals)
            push!(wraps, :none)
        else
            axis = _E._oop_batch_lower(nodes)
            axis === nothing && return nothing
            push!(axes, axis)
            push!(wraps, wrap)
        end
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
        ctx::_DECtx, b::_E._OopBatchNode, cache::Vector{_DEVal}
    )::Union{Nothing, _DEVal}
    host = Int[]
    by_table = IdDict{_E._ConstGatherArray, Dict{Tuple, Vector{Int}}}()
    groups = Vector{Int}[]
    for (l, nd) in enumerate(b.nodes)
        if _de_static(ctx, nd)
            push!(host, l)
            continue
        end
        # Exact host axes can be grouped even when their integer expressions
        # have different shapes. Other axes must have congruent selectors.
        sig = Tuple(_de_exact_subscript(ctx, ch) ? :exact : _E._oop_batch_sig(ch) for ch in nd.children)
        any(isnothing, sig) && return nothing
        by_selector = get!(() -> Dict{Tuple, Vector{Int}}(), by_table, nd.payload::_E._ConstGatherArray)
        group = get!(by_selector, sig) do
            push!(groups, Int[])
            return last(groups)
        end
        push!(group, l)
    end

    # Prove all groups before emission. If a proof fails, the scalar walk
    # retains its diagnostic order.
    fr = _DEScalarFrame(cache, nothing)
    plans = [_de_batch_cgather_plan(ctx, b.nodes[group], fr) for group in groups]
    any(isnothing, plans) && return nothing
    parts = Tuple{Vector{Int}, _DEVal}[]
    isempty(host) ||
        push!(parts, (host, _de_arrconst(ctx, Float64[_de_hostval(ctx, b.nodes[l]) for l in host])))
    for (group, plan) in zip(groups, plans)
        push!(parts, (group, _de_batch_cgather_emit(ctx, plan, length(group), cache)))
    end
    return _de_merge_lanes(ctx, parts)
end

# ---- the count over lanes ----------------------------------------------------
#
# One lane's key expression up to the names of its counters, so lanes that count
# over one axis compare equal. Each lane holds its own counter objects. A counter
# bound at or inside the counted loop (`bound`, outermost first) is named by its
# depth, since its current value is left over from an earlier evaluation. One
# that an enclosing loop has set is named by its `value`. Gather subscripts are
# scalar trees, keyed with the table's identity.
function _de_axis_key(value::F, nd::_E._Node, bound::Tuple) where {F}
    nd.kind === _E._NK_LOOPVAR && return _de_counter_key(value, nd.payload, bound)
    payload = nd.payload
    if nd.kind === _E._NK_CONTRACTION_LOOP
        spec = payload::_E._ContractLoop
        payload = (spec.lo, spec.step, spec.hi)
        bound = (bound..., spec.ref)
    end
    return (
        nd.kind, nd.op, nd.sym, nd.literal, payload,
        Tuple(_de_axis_key(value, ch, bound) for ch in nd.children),
    )
end

function _de_axis_key(value::F, b::_E._OopBatchNode, l::Int, bound::Tuple) where {F}
    isempty(b.nodes) || return _de_axis_key(value, b.nodes[l], bound)
    isempty(b.lanes_f) || return b.lanes_f[l]
    b.kind === _E._NK_LOOPVAR && return _de_counter_key(value, b.refs[l], bound)
    b.kind === _E._NK_CONTRACTION_LOOP && (bound = (bound..., b.refs[l]))
    return Tuple(_de_axis_key(value, ch, l, bound) for ch in b.children)
end

function _de_counter_key(value::F, ref, bound::Tuple) where {F}
    depth = findlast(r -> r === ref, bound)
    return depth === nothing ? (:value, value(ref)) : (:bound, depth)
end

function _de_batch_count(ctx::_DECtx, b::_E._OopBatchNode, L::Int, cache)
    ctx.opts.count_fold && ctx.precision === Float64 || return nothing
    loop = b.kind === _E._NK_CONTRACTION_LOOP
    if loop
        term = _de_loop_term(b)
        term === nothing && return nothing
        key, rel, neg, query = term
        _de_bstatic(ctx, key) || return nothing
        axes = (_de_axis_key(r -> _de_counter(ctx, r), key, l, (b.refs[l],)) for l in 1:L)
    else
        c = _de_count_unrolled(b, x -> _de_bstatic(ctx, x) ? x : nothing, _de_same_node)
        c === nothing && return nothing
        rel, neg, query = c.rel, c.neg, c.query
        axes = (Float64[_de_bhostval(ctx, x, l) for x in c.keys] for l in 1:L)
    end

    # Keep first-occurrence order and evaluate each loop axis in just its
    # representative lane. Only the query needs to be sliced across lanes.
    groups = Pair{Any, Vector{Int}}[]
    by_axis = Dict{Any, Vector{Int}}()
    for (l, axis) in enumerate(axes)
        loop && _de_tally!(ctx, :count_plan_steps)
        group = get!(by_axis, axis) do
            sel = Int[]
            push!(groups, axis => sel)
            return sel
        end
        push!(group, l)
    end
    parts = Tuple{Vector{Int}, _DEVal}[]
    for (axis, sel) in groups
        l = first(sel)
        keys = if loop
            map(_de_loop_range(b)) do kk
                _de_tally!(ctx, :count_plan_steps)
                _de_set_counter!(ctx, b.refs[l], kk)
                _de_bhostval(ctx, key, l)
            end
        else
            axis
        end
        q = length(sel) == L ? query : _E._oop_batch_lanes(query, sel)
        value = _de_emit_count(ctx, _DECount(keys, rel, neg, q), _de_batch(ctx, q, length(sel), cache))
        push!(parts, (sel, value))
    end
    return _de_merge_lanes(ctx, parts)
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
    cnt = _de_batch_count(ctx, b, L, cache)
    cnt === nothing || return cnt
    k = b.kind
    if k === _E._NK_LITERAL
        return isempty(b.lanes_f) ? _de_const(ctx, b.literal) :
            _de_arrconst(ctx, b.lanes_f)
    elseif k === _E._NK_STATE
        # THE READ THIS FILE EXISTS FOR: L one-element slices become one gather.
        isempty(b.slots) && return _de_read(ctx, ctx.ue, b.idx, :state)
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
        gathered = _de_batch_cgather(ctx, b, cache)
        gathered === nothing || return gathered
        return _de_concat(ctx, _DEVal[_de_scalar(ctx, nd, cache) for nd in b.nodes])
    elseif k === _E._NK_STATE_GATHER
        # Per-lane slot resolution on host, then ONE read of the slot map.
        # A ghost lane is a STRUCTURAL ZERO in the read (`_DEMap`'s `nothing`),
        # which is the same 0.0 the scalar arm returns for it.
        nds = b.nodes
        slots = map(nds) do nd
            _E._state_gather_slot(
                nd.payload::_E._StateGather, length(nd.children),
                d -> _de_index_int(ctx, nd.children[d])
            )
        end
        return _de_gather(ctx, ctx.ue, slots)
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
