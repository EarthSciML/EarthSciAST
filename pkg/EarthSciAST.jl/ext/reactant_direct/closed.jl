# ========================================================================
# ext/reactant_direct/closed.jl — the two shapes the closed-AST standard
# library (`lib/*.esm`) leaves in the compiled IR that the generic walk
# either cannot lower or lowers one term at a time: a const-array read at a
# COMPUTED subscript, and the comparison COUNT.
# ========================================================================
#
# COMPUTED-SUBSCRIPT CONST READ. `index(table, i)` with `i` computed from the
# state (the `lib/interp.esm` templates read `table[searchsorted(x)]`) is an
# `_NK_CONST_GATHER` whose subscripts are not host data. In a merged access
# kernel the kernel-class merge (`_acc_merge_nodes`) carries it as an `_NK_OP`
# node with an empty operator and the `_ConstGatherArray` payload intact, so it
# is recognised here by that payload. The interpreter reads it as
# `flat[Σ (_const_gather_sub(_runtime_sub(s_d)) - 1) * stride_d + 1]`, and
# a NaN or infinite subscript is out of range, where the `error` boundary
# policy raises, as it does on any out-of-range one. A compiled program has no
# channel for either, so the read is lowered only when every subscript is PROVEN finite
# and, under `error`, inside the array — by the interval walk `_de_subrange`
# below, which knows the shapes these templates build their subscripts from
# (literals, counters, comparisons, `ifelse`, `+ - *`, `min`/`max`, the count
# itself) and nothing else. Anything it cannot bound is refused by name.
#
# THE COUNT. A `+` fold seeded from `+0.0` of `ifelse(a REL x, 1, 0)` (or the
# swapped-branch `ifelse(a REL x, 0, 1)`), REL one of `<= < >= >`, every key `a`
# host data and every query `x` the same expression. Every term is exactly 0 or
# 1 and every partial sum an integer far below 2^53, so the fold is the count
# of keys satisfying the comparison, exactly, whatever the association — and
# any algorithm computing that count gives the fold's bits. It is lowered
# through the knot count (`_knot_count`, ext/reactant_knot_count.jl:
# the compare ladder for short key lists, the verified affine guess on a
# uniform axis, else one compare against a constant key row and one reduce),
# over the keys with the NaNs set aside (a NaN key satisfies nothing) and
# sorted (which a count cannot see, and which lets the affine tier apply). The
# fold appears in three spellings: a counted loop (`_NK_CONTRACTION_LOOP`), a
# runtime contraction (`_NK_CONTRACTION`) and, unrolled at build, an n-ary `+`
# whose first operand is the `+0.0` seed. A fold of any other shape — another
# seed, ⊕, body, branch literal or comparison, a key that is not host data, a
# query that differs between terms — is not this shape and lowers generically.

# ---- interval walk -----------------------------------------------------------

# `(lo, hi)` with every value the node can take inside `[lo, hi]`, finite and
# never NaN, or `nothing`. The frame supplies cached expressions and
# frozen lane constants.
const _DE_SUB_LIMIT = 2.0^52

function _de_subrange(
        ctx::_DECtx, fr, nd::_E._Node, lane::Int = 0, ::Type{T} = ctx.precision
    )::Union{Nothing, NTuple{2, T}} where {T}
    r = _de_subrange_raw(ctx, fr, nd, lane, T)
    r === nothing && return nothing
    # Cast leaves to the emitted precision before using them in any arithmetic.
    lo, hi = T.(r)
    (isfinite(lo) && isfinite(hi) && -_DE_SUB_LIMIT <= lo <= hi <= _DE_SUB_LIMIT) ||
        return nothing
    return (lo, hi)
end

function _de_subsum(ctx::_DECtx, rs)
    add(a, b) = (a[1] + b[1], a[2] + b[2])
    # Match the balanced tree or source-order chain used for Float32 sums.
    return ctx.tree_fold ? _de_host_balanced(add, rs, 1, length(rs)) : foldl(add, rs)
end

function _de_subrange_raw(ctx::_DECtx, fr, nd::_E._Node, lane::Int, ::Type{T}) where {T}
    k = nd.kind
    if k === _E._NK_LITERAL
        v = nd.literal
        return isnan(v) ? nothing : (v, v)
    elseif k === _E._NK_LOOPVAR
        v = Float64(_de_counter(ctx, nd.payload::Base.RefValue{Int}))
        return (v, v)
    elseif k === _E._NK_ARG
        return _de_arg_range(ctx, nd)
    elseif k === _E._NK_CACHED
        c = _de_cached_term(fr, nd)
        return c === nothing ? nothing : _de_subrange(ctx, fr, c, lane, T)
    elseif k === _E._NK_ACCESS && fr isa _DEKernelFrame
        vals = fr.plan.consts[nd.idx]
        isempty(vals) && return nothing
        return lane == 0 ? extrema(vals) : (vals[lane], vals[lane])
    elseif k === _E._NK_CONTRACTION
        nd.op === :+ || return nothing
        rs = NTuple{2, T}[(T(nd.literal), T(nd.literal))]
        for ch in nd.children
            r = _de_subrange(ctx, fr, ch, lane, T)
            r === nothing && return nothing
            push!(rs, r)
        end
        return _de_subsum(ctx, rs)
    elseif k === _E._NK_CONTRACTION_LOOP
        nd.op === :+ || return nothing
        spec = nd.payload::_E._ContractLoop
        rs = NTuple{2, T}[(T(nd.literal), T(nd.literal))]
        for kk in spec.lo:spec.step:spec.hi
            _de_set_counter!(ctx, spec.ref, kk)
            r = _de_subrange(ctx, fr, nd.children[1], lane, T)
            r === nothing && return nothing
            push!(rs, r)
        end
        return _de_subsum(ctx, rs)
    elseif k === _E._NK_OP
        op = nd.op
        c = nd.children
        if haskey(_DE_COMPARE, op) || op === :not || op === :and || op === :or
            return (0.0, 1.0)
        elseif op === :ifelse && length(c) == 3
            a = _de_subrange(ctx, fr, c[2], lane, T)
            b = _de_subrange(ctx, fr, c[3], lane, T)
            (a === nothing || b === nothing) && return nothing
            return (min(a[1], b[1]), max(a[2], b[2]))
        end
        rs = NTuple{2, T}[]
        for ch in c
            r = _de_subrange(ctx, fr, ch, lane, T)
            r === nothing && return nothing
            push!(rs, r)
        end
        isempty(rs) && return nothing
        if op === :+
            return _de_subsum(ctx, rs)
        elseif (op === :- || op === :neg) && length(rs) == 1
            return (-rs[1][2], -rs[1][1])
        elseif op === :- && length(rs) >= 2
            return foldl((a, b) -> (a[1] - b[2], a[2] - b[1]), @view(rs[2:end]); init = rs[1])
        elseif op === :* && length(rs) == 2
            ps = (
                rs[1][1] * rs[2][1], rs[1][1] * rs[2][2],
                rs[1][2] * rs[2][1], rs[1][2] * rs[2][2],
            )
            return (minimum(ps), maximum(ps))
        elseif op === :min
            return (minimum(first, rs), minimum(last, rs))
        elseif op === :max
            return (maximum(first, rs), maximum(last, rs))
        elseif (op === :floor || op === :ceil) && length(rs) == 1
            f = op === :floor ? floor : ceil
            return (f(rs[1][1]), f(rs[1][2]))
        end
    end
    return nothing
end

# ---- computed-subscript const read -------------------------------------------

_de_is_cgather(nd::_E._Node) =
    nd.payload isa _E._ConstGatherArray &&
    (nd.kind === _E._NK_CONST_GATHER || (nd.kind === _E._NK_OP && nd.op === Symbol("")))

# Integer address arithmetic can rebase a counter that Float32 cannot
# represent. Fractional selectors still round in the fragment's precision.
function _de_integral_subscript(nd::Union{_E._Node, _E._OopBatchNode})::Bool
    nd.kind === _E._NK_LOOPVAR && return true
    nd.kind === _E._NK_LITERAL &&
        return _de_lanes_uniform(nd) ? isinteger(nd.literal) : all(isinteger, nd.lanes_f)
    return nd.kind === _E._NK_OP &&
        nd.op in (:+, :-, :neg, :*, :min, :max, :floor, :ceil) &&
        all(_de_integral_subscript, nd.children)
end

# A subscript a binary32 fragment resolves on the host in integer arithmetic,
# beside others that are computed.
_de_exact_subscript(ctx::_DECtx, nd::_E._Node)::Bool =
    ctx.precision === Float32 && _de_integral_subscript(nd)

function _de_host_subscript(ctx::_DECtx, nd::_E._Node)::Int
    # Reuse the range proof to stay within safe bounds for integer arithmetic.
    if _de_exact_subscript(ctx, nd) &&
            _de_subrange(ctx, nothing, nd, 0, Float64) !== nothing
        return _de_index_int(ctx, nd)
    end
    return _E._runtime_sub(_de_hostval(ctx, nd, ctx.precision))
end

function _de_live_gather(ctx::_DECtx, fr, nd::_E._Node)
    cg = nd.payload::_E._ConstGatherArray
    if all(ch -> _de_static(ctx, ch), nd.children)
        off = _E._const_gather_offset(
            cg, length(nd.children), d -> _de_host_subscript(ctx, nd.children[d])
        )
        return _de_buffer_read(ctx, cg.flat, off)
    end
    # A computed offset can reach any entry, so the tile footprint keeps the
    # entire buffer (range/tile_forcing.jl).
    return _de_cgather(ctx, fr, nd; src = _de_buffer_read(ctx, cg.flat, nothing))
end

# Match the interpreter's rounding before checking the bounds of an axis.
_de_cg_inside(r, n) = r !== nothing &&
    1 <= round(r[1], RoundNearestTiesAway) && round(r[2], RoundNearestTiesAway) <= n

_de_cg_wraps(n, pol) = n >= 1 && (pol === :periodic || pol === :clamp)

# A live read supplies its traced buffer as `src`.
function _de_cgather(
        ctx::_DECtx, fr, nd::_E._Node; src::Union{Nothing, _DEVal} = nothing
    )::_DEVal
    cg = nd.payload::_E._ConstGatherArray
    kind = src === nothing ? "const array" : "forcing array"
    nm = isempty(cg.name) ? "a $kind" : "the $kind `$(cg.name)`"
    subs = Union{Int, _DEVal}[]
    wraps = Symbol[]
    for d in eachindex(nd.children)
        ch = nd.children[d]
        n = cg.dims[d]
        pol = cg.boundary[d]
        if _de_exact_subscript(ctx, ch)
            push!(subs, _E._const_gather_sub(cg, d, _de_host_subscript(ctx, ch)))
            push!(wraps, :none)
            continue
        end
        r = _de_subrange(ctx, fr, ch)
        if pol === :live && fr isa _DEKernelFrame && !_de_cg_inside(r, n)
            # Merging can hide correlations between frozen subscripts in one
            # lane. Check their original ranges before refusing the gather.
            for i in eachindex(fr.plan.out_slots)
                r = _de_subrange(ctx, fr, ch, i)
                _de_cg_inside(r, n) || break
            end
        end
        r === nothing && _de_refuse(
            ctx,
            "a read of $nm at a computed subscript",
            "the subscript on dimension $d is not provably a finite number, and the " *
                "interpreter reads a NaN or an infinite subscript as an out-of-range " *
                "one (`_runtime_sub`), which the array's boundary policy raises " *
                "at run time; a compiled program has no channel to report it."
        )
        inside = _de_cg_inside(r, n)
        (inside || _de_cg_wraps(n, pol)) || _de_refuse(
            ctx,
            "a read of $nm at a computed subscript",
            "the subscript on dimension $d can take values in [$(r[1]), $(r[2])], " *
                "outside 1..$n, where the `$(pol)` boundary policy raises at run time; " *
                "a compiled program has no channel to report it."
        )
        push!(subs, _de_un(ctx, _hlo.round_nearest_afz, _de_walk(ctx, fr, ch)))
        push!(wraps, inside ? :none : pol)
    end
    return _de_cg_emit(ctx, cg, subs, wraps, src)
end

function _de_cg_emit(ctx::_DECtx, cg::_E._ConstGatherArray, subs, wraps, src = nothing)::_DEVal
    if isempty(subs)
        return src === nothing ? _de_const(ctx, cg.flat[1]) : _de_slice(ctx, src, 1, 1; why = :call_array)
    end
    # The rounded subscripts are integers in the working precision. Everything
    # after the rounding is index arithmetic, done in Int64: binary32 holds
    # integers exactly only up to 2^24, so a periodic wrap, a stride multiply
    # or an offset sum done in it would address the wrong element of a larger
    # table.
    L = maximum(s -> s isa _DEVal ? s.len : s isa Int ? 1 : length(s), subs)
    lanes = map(s -> !(s isa _DEVal) ? s : _de_traced(_de_cast(_de_bcast(ctx, s, L), ctx.precision, Float64)), subs)
    if src !== nothing
        _de_tally!(ctx, :live_gather_traced)
        return _de_untraced(
            Reactant.call_with_reactant(
                _de_cg_take_traced, _de_traced(src, ctx.precision), Tuple(cg.dims),
                Tuple(cg.strides), Tuple(wraps), lanes...
            )
        )
    end
    _de_tally!(ctx, :const_gather_computed)
    value = _de_untraced(
        Reactant.call_with_reactant(
            _de_cg_take, cg.flat, Tuple(cg.dims), Tuple(cg.strides), Tuple(wraps), lanes...
        )
    )
    return _de_cast(value, Float64, ctx.precision)
end

# The 1-based linear index of a computed-subscript const read from its rounded
# 1-based subscripts `subs`: each wrapped by its axis policy (`:periodic`,
# `:clamp`, or `:none` for a subscript proven in range), then combined with the
# array's strides. Integer arithmetic on plain or traced integer vectors.
function _de_cg_linear(subs, dims, strides, wraps)
    lin = 1
    for d in eachindex(subs)
        s, n = subs[d], dims[d]
        s = s isa TracedRArray ? _rx_int(s) : s
        if wraps[d] === :periodic
            s = mod.(s .- 1, n) .+ 1
        elseif wraps[d] === :clamp
            s = clamp.(s, 1, n)
        end
        lin = lin .+ (s .- 1) .* strides[d]
    end
    return lin isa Int ? Reactant.Ops.constant([lin]) : lin
end

_de_cg_take(flat::Vector{Float64}, dims, strides, wraps, subs::Union{Int, Vector{Int}, TracedRArray{Float64, 1}}...) =
    _rx_take(flat, _de_cg_linear(subs, dims, strides, wraps))

function _de_cg_take_traced(src::TracedRArray, dims, strides, wraps, subs::Union{Int, TracedRArray{Float64, 1}}...)
    lin = _de_cg_linear(subs, dims, strides, wraps)
    return Reactant.Ops.gather_getindex(src, Reactant.Ops.reshape(lin, length(lin), 1))
end

# ---- the count ---------------------------------------------------------------

const _DE_COUNT_MIRROR = Dict{Symbol, Symbol}(:<= => :>=, :< => :>, :>= => :<=, :> => :<)

# One recognised count: the keys (host values or batched key nodes),
# the relation with the key on the left (`key REL x`), whether the branches are
# swapped (count where the comparison FAILS), and the query subtree.
struct _DECount{N, K}
    keys::Vector{K}
    rel::Symbol
    neg::Bool
    query::N
end

# Match one term `ifelse(l OP r, b1, b2)`. `keyval(node)` is the node's host
# value or `nothing`; `resolve` as for `_de_count_unrolled`, applied to every
# operand. Returns `(key, rel, neg, query)` or `nothing`.
function _de_count_term(t, keyval::F, resolve::R = identity) where {F, R}
    (t.kind === _E._NK_OP && t.op === :ifelse && length(t.children) == 3) || return nothing
    cond, yes, no = map(resolve, t.children)
    (yes.kind === _E._NK_LITERAL && no.kind === _E._NK_LITERAL) || return nothing
    _de_lanes_uniform(yes) && _de_lanes_uniform(no) || return nothing
    neg = if yes.literal === 1.0 && no.literal === 0.0
        false
    elseif yes.literal === 0.0 && no.literal === 1.0
        true
    else
        return nothing
    end
    (cond.kind === _E._NK_OP && length(cond.children) == 2) || return nothing
    haskey(_DE_COUNT_MIRROR, cond.op) || return nothing
    l, r = map(resolve, cond.children)
    kl, kr = keyval(l), keyval(r)
    if kl !== nothing && kr === nothing
        return (kl, cond.op, neg, r)
    elseif kr !== nothing && kl === nothing
        return (kr, _DE_COUNT_MIRROR[cond.op], neg, l)
    end
    return nothing
end

_de_lanes_uniform(::_E._Node) = true
_de_lanes_uniform(b::_E._OopBatchNode) = isempty(b.lanes_f)

# The terms of an unrolled count: `+(seed, t1, …, tn)` with the seed `+0.0`,
# or a runtime contraction seeded from `+0.0`. `resolve` maps a term that the
# common-subexpression pass replaced by a cache read back to the term it reads.
function _de_count_unrolled(nd, keyval::F, same::G, resolve::H = identity) where {F, G, H}
    kids = if nd.kind === _E._NK_OP && nd.op === :+
        (
            length(nd.children) >= 3 && nd.children[1].kind === _E._NK_LITERAL &&
                _de_lanes_uniform(nd.children[1]) && nd.children[1].literal === 0.0
        ) ||
            return nothing
        @view nd.children[2:end]
    elseif nd.kind === _E._NK_CONTRACTION
        (nd.op === :+ && nd.literal === 0.0 && length(nd.children) >= 2) || return nothing
        nd.children
    else
        return nothing
    end
    first_t = _de_count_term(resolve(kids[1]), keyval, resolve)
    first_t === nothing && return nothing
    _, rel, neg, q = first_t
    K = nd isa _E._OopBatchNode ? _E._OopBatchNode : Float64
    keys = K[first_t[1]]
    for t in @view kids[2:end]
        m = _de_count_term(resolve(t), keyval, resolve)
        m === nothing && return nothing
        (m[2] === rel && m[3] == neg && same(m[4], q)) || return nothing
        push!(keys, m[1])
    end
    return _DECount(keys, rel, neg, q)
end

# A counted loop's range, its counter in each lane, and whether a subtree of its
# body reads that counter. A scalar node is one lane.
_de_loop_range(nd::_E._Node) = (s = nd.payload::_E._ContractLoop; s.lo:s.step:s.hi)
_de_loop_range(b::_E._OopBatchNode) = b.lo:b.step:b.hi
_de_loop_refs(nd::_E._Node) = ((nd.payload::_E._ContractLoop).ref,)
_de_loop_refs(b::_E._OopBatchNode) = b.refs
_de_reads_counter(nd::_E._Node, refs) = _E._reads_counter(nd, only(refs))
_de_reads_counter(b::_E._OopBatchNode, refs) =
    (b.kind === _E._NK_LOOPVAR && any(splat(===), zip(b.refs, refs))) ||
    any(splat(_E._reads_counter), zip(b.nodes, refs)) ||
    any(ch -> _de_reads_counter(ch, refs), b.children)

# Match once, before evaluating the counter-dependent side.
function _de_loop_term(nd)
    (nd.kind === _E._NK_CONTRACTION_LOOP && nd.op === :+ && nd.literal === 0.0) ||
        return nothing
    rng, refs = _de_loop_range(nd), _de_loop_refs(nd)
    length(rng) >= 2 || return nothing
    body = nd.children[1]
    (body.kind === _E._NK_OP && body.op === :ifelse && length(body.children) == 3) ||
        return nothing
    cond = body.children[1]
    (cond.kind === _E._NK_OP && length(cond.children) == 2) || return nothing
    l, r = cond.children
    lk, rk = _de_reads_counter(l, refs), _de_reads_counter(r, refs)
    lk == rk && return nothing
    a = lk ? l : r
    return _de_count_term(body, x -> x === a ? a : nothing)
end

function _de_count_loop(ctx::_DECtx, nd::_E._Node, hostkey::F) where {F}
    term = _de_loop_term(nd)
    term === nothing && return nothing
    a, rel, neg, q = term
    keys = Float64[]
    for kk in _de_loop_range(nd)
        _de_set_counter!(ctx, only(_de_loop_refs(nd)), kk)
        v = hostkey(a)
        v === nothing && return nothing
        push!(keys, v)
    end
    return _DECount(keys, rel, neg, q)
end

# Emit a recognised count over the query value `qv`.
function _de_emit_count(ctx::_DECtx, c::_DECount, qv::_DEVal)::_DEVal
    n = length(c.keys)
    ks = sort!(filter(!isnan, c.keys))
    m = length(ks)
    cnt = if m == 0
        _de_const(ctx, 0.0)
    else
        prefix = c.rel === :<= || c.rel === :<
        cmp = (c.rel === :<= || c.rel === :>) ? (<=) : (<)
        k = _de_untraced(
            Reactant.call_with_reactant(
                _de_knot_count, ks, _de_traced(_de_cast(qv, ctx.precision, Float64)), cmp,
                ctx.opts.locate, ctx.opts.locate_ladder_max
            )
        )
        k = _de_cast(k, Float64, ctx.precision)
        if prefix
            k
        else
            # `#{a >= x}` = m - `#{a < x}` and `#{a > x}` = m - `#{a <= x}` over
            # the non-NaN keys, except that a NaN query satisfies neither.
            rest = _de_bin(ctx, _hlo.subtract, _de_const(ctx, Float64(m)), k)
            pred, L = _de_pred(ctx, "EQ", qv, qv)
            _de_select(ctx, pred, L, rest, _de_const(ctx, 0.0))
        end
    end
    _de_tally!(ctx, :count_fold)
    c.neg || return cnt
    return _de_bin(ctx, _hlo.subtract, _de_const(ctx, Float64(n)), cnt)
end

_de_knot_count(
    ks::Vector{Float64}, q::TracedRArray{Float64, 1}, cmp::F,
    locate::Symbol, ladder_max::Int
) where {F} = _rx_knot_count(ks, q, cmp, locate, ladder_max)

# Structural sameness of two scalar-spine query subtrees.
function _de_same_node(a::_E._Node, b::_E._Node)::Bool
    a === b && return true
    (a.kind === b.kind && a.op === b.op && length(a.children) == length(b.children)) ||
        return false
    k = a.kind
    if k === _E._NK_LITERAL
        isequal(a.literal, b.literal) || return false
    elseif k === _E._NK_STATE || k === _E._NK_CACHED || k === _E._NK_ARG
        (a.idx == b.idx && a.payload === b.payload) || return false
    elseif k === _E._NK_PARAM
        a.sym === b.sym || return false
    elseif k === _E._NK_TIME
    elseif k === _E._NK_OP
        a.payload === b.payload || return false
    else
        return false
    end
    return all(i -> _de_same_node(a.children[i], b.children[i]), eachindex(a.children))
end

# The same of two lane-batched subtrees, in every lane.
function _de_same_node(a::_E._OopBatchNode, b::_E._OopBatchNode)::Bool
    a === b && return true
    (
        a.kind === b.kind && a.op === b.op && a.sym === b.sym && a.idx == b.idx &&
            a.payload === b.payload && isequal(a.literal, b.literal) &&
            isequal(a.lanes_f, b.lanes_f) && a.slots == b.slots &&
            length(a.children) == length(b.children)
    ) || return false
    a.kind in (
        _E._NK_LITERAL, _E._NK_STATE, _E._NK_PARAM, _E._NK_TIME, _E._NK_CACHED,
        _E._NK_PARAM_GATHER, _E._NK_OP,
    ) || return false
    return all(i -> _de_same_node(a.children[i], b.children[i]), eachindex(a.children))
end

# ---- access-kernel views of the two shapes ------------------------------------

# A key's host value inside an access kernel: a literal, a frozen lane table holding one value in every lane, or an
# operator over those.
function _de_acck_keyval(ctx::_DECtx, nd::_E._Node, K::_E._AccKernel, plan::_E._OopAccPlan)
    k = nd.kind
    if k === _E._NK_LITERAL
        return nd.literal
    elseif k === _E._NK_ACCESS
        vals = plan.consts[nd.idx]
        isempty(vals) && return nothing
        v1 = vals[1]
        all(v -> isequal(v, v1), vals) || return nothing
        return v1
    elseif k === _E._NK_CONST_GATHER
        # A const array a template call passes, read in its inlined body
        # (emit.jl `_de_inline_call`) at literal or loop-counter subscripts.
        all(ch -> ch.kind === _E._NK_LITERAL || ch.kind === _E._NK_LOOPVAR, nd.children) ||
            return nothing
        cg = nd.payload::_E._ConstGatherArray
        off = _E._const_gather_offset(
            cg, length(nd.children), d -> _de_index_int(ctx, nd.children[d])
        )
        return Float64(cg.flat[off])
    elseif k === _E._NK_OP && nd.op !== Symbol("")
        c = Any[]
        for ch in nd.children
            v = _de_acck_keyval(ctx, ch, K, plan)
            v === nothing && return nothing
            push!(c, v)
        end
        return _E._scalar_op(nd.op, c)
    end
    return nothing
end

# Structural sameness of two access-kernel query subtrees: descriptors compare
# by what they read in every lane, and a cache read by the subtree it caches.
function _de_acck_same(a::_E._Node, b::_E._Node, K::_E._AccKernel, plan::_E._OopAccPlan)
    a === b && return true
    a, b = _de_acck_term(a, K), _de_acck_term(b, K)
    a === b && return true
    (a.kind === b.kind && a.op === b.op && length(a.children) == length(b.children)) ||
        return false
    k = a.kind
    if k === _E._NK_LITERAL
        isequal(a.literal, b.literal) || return false
    elseif k === _E._NK_ACCESS
        if a.idx != b.idx
            da, db = K.acc[a.idx], K.acc[b.idx]
            da.kind === db.kind || return false
            ak = da.kind
            if ak === _E._AK_STATE_FIXED
                da.idx == db.idx || return false
            elseif !isempty(plan.gathers[a.idx]) || !isempty(plan.gathers[b.idx])
                (
                    plan.gathers[a.idx] == plan.gathers[b.idx] &&
                        plan.ghost[a.idx] == plan.ghost[b.idx]
                ) || return false
            elseif !isempty(plan.consts[a.idx]) || !isempty(plan.consts[b.idx])
                isequal(plan.consts[a.idx], plan.consts[b.idx]) || return false
            else
                return false
            end
        end
    elseif k === _E._NK_CACHED
        (a.idx == b.idx && a.payload === b.payload) || return false
    elseif k === _E._NK_PARAM
        a.sym === b.sym || return false
    elseif k === _E._NK_TIME
    elseif k === _E._NK_OP
        a.payload === b.payload || return false
    else
        return false
    end
    return all(
        i -> _de_acck_same(a.children[i], b.children[i], K, plan),
        eachindex(a.children)
    )
end

_de_acck_term(nd::_E._Node, K::_E._AccKernel) =
    nd.kind === _E._NK_CACHED ? something(_de_acck_cached(nd, K), nd) : nd

_de_acck_cached(nd::_E._Node, K::_E._AccKernel) =
    nd.payload === K.cse.scratch ? K.cse.recipes[nd.idx] :
    nd.payload === K.cse.inv_scratch ? K.cse.inv_recipes[nd.idx] : nothing

# A key's host value on the scalar spine.
_de_scalar_keyval(ctx::_DECtx, nd::_E._Node) =
    _de_static(ctx, nd) ? _de_hostval(ctx, nd) : nothing
