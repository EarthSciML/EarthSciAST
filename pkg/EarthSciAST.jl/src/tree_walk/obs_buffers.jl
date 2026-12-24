# tree_walk/obs_buffers.jl — run-time types of a build's right-hand side: the discrete refill
# and the two-buffer observed slot space (`_ObsSplitVec`, `_ObsExtVec`).

# The right-hand side's check that the discrete caches hold its own `p` and the
# forcing they were filled from, and the refill when they do not. The `p`
# compare is the const tier's (`_pstamp_same`, cadence_stamp.jl): a same-`p`
# call is a compare and never allocates. The forcing compare is the time
# tier's: the build's forcing epoch (cadence_stamp.jl) moves on every write to
# a buffer the build reads that is announced to the build's owner
# (`notify_forcing_refresh!`, which the refresh callback calls), and the caches
# are stale when it has moved since their last fill. (The refresh
# callback refills them itself, through its `post_refresh` hook, so the call
# after it finds them current.)
#
# A `p` whose value type is not `Float64` — dual numbers, for a derivative with
# respect to parameters — is answered by the caches' shadows of that value type
# (discrete_shadow.jl): the `Float64` caches are first brought to the primal of
# `p`, then the shadows of its value type are filled from `p` when they were
# filled for another `p` (partials included) or before the forcing last moved.
# A shadow fill does not move the epoch: every tier that reads a shadow stamps
# the `p` it was filled for, partials included, and the fill of the `Float64`
# caches before it moves the epoch whenever the forcing or the primal did.
# `DiscreteMaterializer.refresh!` brings the `Float64` caches up to the forcing
# for a reader that has no `p` of its own; `DiscreteMaterializer.refill!(p)` is
# this refill, for one that has.
#
# The refill writes the caches in place from inside `f!`. That makes it no less
# safe to share across threads than the rest of `f!`, which writes the build's
# prelude scratch and observed buffers on every call: one build's `f!` must not
# be called concurrently.
struct _DiscreteRefill{F, FS}
    stamp::Base.RefValue{Any}
    materialize!::F
    epoch::_ForcingEpoch
    filled_epoch::Base.RefValue{UInt64}
    buffers::Vector{_DCacheBuffer}
    sets::Vector{Any}
    fill_shadows!::FS
end
@inline _discrete_forcing_current(g::_DiscreteRefill) =
    g.filled_epoch[] === _epoch_value(g.epoch)
# The `Float64` caches, for a `p` whose value type is `Float64`. A
# parameter-free build's `p` is `nothing` or the empty NamedTuple its fills
# take, which are the same parameters.
@inline function _refill_f64!(g::_DiscreteRefill, p)
    q = _discrete_fill_p(p)
    if !_discrete_forcing_current(g) || (!isempty(g.buffers) && !_pstamp_same(g.stamp[], q))
        g.materialize!(q, false)
    end
    return nothing
end
@inline _discrete_fill_p(::Nothing) = NamedTuple()
@inline _discrete_fill_p(p) = p
# A call at value type `T`: at `T === Float64` the `Float64` caches, chosen by
# dispatch, else by the parameters' own value type.
@inline (g::_DiscreteRefill)(p, ::Type{Float64}) = _refill_f64!(g, p)
@inline (g::_DiscreteRefill)(p, ::Type{T}) where {T} = _refill_s!(g, p, _dcache_type(p))
@inline (g::_DiscreteRefill)(p) = _refill_s!(g, p, _dcache_type(p))
@inline _refill_s!(g::_DiscreteRefill, p, ::Type{Float64}) = _refill_f64!(g, p)
@noinline function _refill_s!(g::_DiscreteRefill, p, ::Type{S}) where {S}
    if !_discrete_forcing_current(g) || (!isempty(g.buffers) && !_pprimal_same(g.stamp[], p))
        g.materialize!(_pprimal(p), false)
    end
    isempty(g.buffers) && return nothing
    set = _shadow_set!(g.sets, g.buffers, S)
    # Select buffers before the first fill so downstream fills can gather
    # their upstream values. The same vectors are reused for this type.
    if first(g.buffers).active !== first(set.vecs)
        for i in eachindex(g.buffers)
            g.buffers[i].active = set.vecs[i]
        end
    end
    set.filled && set.filled_epoch === _epoch_value(g.epoch) &&
        _pstamp_same(set.stamp, p) && return nothing
    try
        g.fill_shadows!(set.vecs, p)
    catch
        for b in g.buffers
            b.active = nothing
        end
        set.filled = false
        rethrow()
    end
    set.filled = true
    set.stamp = _pstamp_reuse(set.stamp, p)
    set.filled_epoch = _epoch_value(g.epoch)
    return nothing
end
# The `Float64` caches brought up to the forcing, at the `p` they hold.
@inline function _refresh_forcing!(g::_DiscreteRefill)
    _discrete_forcing_current(g) || g.materialize!()
    return nothing
end

# ============================================================
# 2b-f. Factored array-observed buffers (per-RHS-call materialization)
# ============================================================
#
# The runtime half of `_collect_materialized_array_obs`. Each materialized array
# observed owns a dense block of slots above the ODE state in ONE extended slot
# space; `f!` fills the observed blocks in dependency order and then runs the
# ordinary state RHS against that space. Since the reads compiled to plain state
# gathers, nothing downstream (the affine box processor, the kernel-class merge,
# the codegen tier, the cadence classifier) needed to learn a new leaf.
#
# The slot space is TWO buffers (`_ObsSplitVec`): slots `1:n_states` are the
# integrator's own `u` (and, for writes, its `du`), the slots above are the
# observed buffer. So nothing copies the state per call. The generated kernels
# pick the buffer per access at build time (`_cg_bufS` / `_cg_oview`, codegen
# tier); every other reader goes through the view's own indexing.

# One extended slot space over two buffers: slot `i <= n` is `u[i]`, slot
# `i > n` is `o[i - n]`, for reads and writes alike. The element type is the
# observed buffer's, the value type of the call.
struct _ObsSplitVec{T, U, O, L} <: AbstractVector{T}
    u::U
    o::O
    n::Int
    live::L
end
_ObsSplitVec(u, o::AbstractVector{T}, n::Int, live = nothing) where {T} =
    _ObsSplitVec{T, typeof(u), typeof(o), typeof(live)}(u, o, n, live)
Base.size(s::_ObsSplitVec) = (s.n + length(s.o),)
Base.IndexStyle(::Type{<:_ObsSplitVec}) = IndexLinear()
@inline function Base.getindex(s::_ObsSplitVec, i::Int)
    @boundscheck checkbounds(s, i)
    n = s.n
    return @inbounds(i <= n ? s.u[i] : s.o[i - n])
end
@inline function Base.setindex!(s::_ObsSplitVec, v, i::Int)
    @boundscheck checkbounds(s, i)
    n = s.n
    @inbounds(i <= n ? (s.u[i] = v) : (s.o[i - n] = v))
    return s
end
# Only table reads can address the packed live tail, which stays Float64
# even when the state and observed slots use another numeric type.
@inline _table_slot(u, i) = @inbounds u[i]
@inline function _table_slot(u::_ObsSplitVec, i)
    live = u.live
    if live !== nothing
        last_obs = u.n + length(u.o)
        i > last_obs && return @inbounds live[i - last_obs]
    end
    return @inbounds u[i]
end

# One half of the view, when slots `lo:hi` all fall in it (scan.jl).
function _scan_dense(du::_ObsSplitVec, lo::Int, hi::Int)
    lo > du.n && return (du.o, du.n)
    hi <= du.n && return (du.u, 0)
    return (du, 0)
end

# The observed buffers. Two of them — Float64 plus a lazily-allocated `alt`
# for the value type an AD-driven `f!` is called at — exactly like `_CSECache` /
# `_AccScratch`, so the RHS stays zero-alloc at Float64 AND differentiable.
# Allocated ONCE at build and reused across every RHS call. `ustash` holds a
# converted copy of a `u` that is not a `Vector` of the call's value type (a
# Float64 state under `Dual` parameters, a wrapped array); a `Vector{T}` state
# is read in place.
#
# Each buffer carries the cadence stamps of the prelude (`_CSECache`): `stamp64` /
# `stampalt` the `p` its const-cadence observeds were filled for, and
# `tp*`/`tt*`/`te*` the `(p, t, forcing epoch)` its time-cadence observeds were
# filled for (`_pstamp`, cadence_stamp.jl), and `fp*`/`fe*` the `(p, forcing
# epoch)` its forcing-cadence observeds were filled for. A lane program's
# `lepoch` counts the changes of the cells its lanes hold (range/lanes.jl), and
# `lp*`/`lf*`/`ll*` are the `(p, forcing epoch, lane epoch)` its lane-cadence
# observeds were filled for. A freshly allocated `alt` holds no valid block, so
# allocating one invalidates all of its stamps.
mutable struct _ObsExtVec
    f64::Vector{Float64}
    alt::Any
    stamp64::Any
    stampalt::Any
    tp64::Any
    tt64::Float64
    te64::UInt64
    tpalt::Any
    ttalt::Any
    tealt::UInt64
    epoch::_ForcingEpoch
    ustash::Any
    fp64::Any
    fe64::UInt64
    fpalt::Any
    fealt::UInt64
    lepoch::Union{Nothing, _ForcingEpoch}
    lp64::Any
    lf64::UInt64
    ll64::UInt64
    lpalt::Any
    lfalt::UInt64
    llalt::UInt64
    live_epoch::Union{Nothing, UInt64}
end
_ObsExtVec(
    n::Int, epoch::_ForcingEpoch = _new_forcing_epoch(),
    lepoch::Union{Nothing, _ForcingEpoch} = nothing
) = _ObsExtVec(_zeros_f64(n), epoch, lepoch)
_ObsExtVec(f64::Vector{Float64}, epoch::_ForcingEpoch, lepoch::Union{Nothing, _ForcingEpoch}) =
    _ObsExtVec(
    f64, nothing, _CSE_INVALID, _CSE_INVALID,
    _CSE_INVALID, NaN, UInt64(0), _CSE_INVALID, _CSE_INVALID, UInt64(0),
    epoch, nothing, _CSE_INVALID, UInt64(0), _CSE_INVALID, UInt64(0),
    lepoch, _CSE_INVALID, UInt64(0), UInt64(0), _CSE_INVALID, UInt64(0), UInt64(0), nothing
)
# The state part of the call's slot space: `u` itself when it is a `Vector{T}`,
# else `u` converted into the stash, as the copy into one extended vector did.
@inline _obsext_state(s::_ObsExtVec, u::Vector{T}, ::Type{T}) where {T} = u
@inline function _obsext_state(s::_ObsExtVec, u, ::Type{T}) where {T}
    b = s.ustash
    if !(b isa Vector{T} && length(b) == length(u))
        b = Vector{T}(undef, length(u))
        s.ustash = b
    end
    copyto!(b, u)
    return b::Vector{T}
end
@inline _obsext_buf(s::_ObsExtVec, ::Type{Float64}, n_live::Int) = s.f64
@inline function _obsext_buf(s::_ObsExtVec, ::Type{T}, n_live::Int) where {T}
    b = s.alt
    b isa Vector{T} && return b
    nb = zeros(T, length(s.f64) - n_live)
    s.alt = nb
    s.stampalt = _CSE_INVALID
    s.tpalt = _CSE_INVALID
    s.fpalt = _CSE_INVALID
    s.lpalt = _CSE_INVALID
    return nb
end
@inline _obsext_const_stale(s::_ObsExtVec, ::Type{Float64}, p) =
    !_pstamp_same(s.stamp64, p)
@inline _obsext_const_stale(s::_ObsExtVec, ::Type{T}, p) where {T} =
    !_pstamp_same(s.stampalt, p)
@inline function _obsext_mark_const!(s::_ObsExtVec, ::Type{Float64}, p)
    s.stamp64 = _pstamp_reuse(s.stamp64, p)
    return nothing
end
@inline function _obsext_mark_const!(s::_ObsExtVec, ::Type{T}, p) where {T}
    s.stampalt = _pstamp_reuse(s.stampalt, p)
    return nothing
end
# The forcing tier's test and mark: the time tier's (below) without `t`.
@inline _obsext_forcing_stale(s::_ObsExtVec, ::Type{Float64}, p) =
    !(s.fe64 === _epoch_value(s.epoch) && _pstamp_same(s.fp64, p))
@inline _obsext_forcing_stale(s::_ObsExtVec, ::Type{T}, p) where {T} =
    !(s.fealt === _epoch_value(s.epoch) && _pstamp_same(s.fpalt, p))
@inline function _obsext_mark_forcing!(s::_ObsExtVec, ::Type{Float64}, p)
    _pstamp_same(s.fp64, p) || (s.fp64 = _pstamp_reuse(s.fp64, p))
    s.fe64 = _epoch_value(s.epoch)
    return nothing
end
@inline function _obsext_mark_forcing!(s::_ObsExtVec, ::Type{T}, p) where {T}
    _pstamp_same(s.fpalt, p) || (s.fpalt = _pstamp_reuse(s.fpalt, p))
    s.fealt = _epoch_value(s.epoch)
    return nothing
end

# The lane tier's test and mark: the forcing tier's, and the lane epoch.
@inline _lane_epoch_value(s::_ObsExtVec) = s.lepoch === nothing ? UInt64(0) : _epoch_value(s.lepoch)
@inline _obsext_lane_stale(s::_ObsExtVec, ::Type{Float64}, p) = !(
    s.lf64 === _epoch_value(s.epoch) && s.ll64 === _lane_epoch_value(s) &&
        _pstamp_same(s.lp64, p)
)
@inline _obsext_lane_stale(s::_ObsExtVec, ::Type{T}, p) where {T} = !(
    s.lfalt === _epoch_value(s.epoch) && s.llalt === _lane_epoch_value(s) &&
        _pstamp_same(s.lpalt, p)
)
@inline function _obsext_mark_lane!(s::_ObsExtVec, ::Type{Float64}, p)
    _pstamp_same(s.lp64, p) || (s.lp64 = _pstamp_reuse(s.lp64, p))
    s.lf64 = _epoch_value(s.epoch)
    s.ll64 = _lane_epoch_value(s)
    return nothing
end
@inline function _obsext_mark_lane!(s::_ObsExtVec, ::Type{T}, p) where {T}
    _pstamp_same(s.lpalt, p) || (s.lpalt = _pstamp_reuse(s.lpalt, p))
    s.lfalt = _epoch_value(s.epoch)
    s.llalt = _lane_epoch_value(s)
    return nothing
end

# The time tier's test and mark, with `_cse_t_stale` / `_cse_mark_t!`'s rules:
# `t` by egal (the Float64 buffer stamps only a Float64 `t`, the other only an
# isbits one), `p` by `_pstamp_same`, and the build's forcing epoch.
@inline _obsext_t_stale(s::_ObsExtVec, ::Type{Float64}, p, t) =
    !(t === s.tt64 && s.te64 === _epoch_value(s.epoch) && _pstamp_same(s.tp64, p))
@inline _obsext_t_stale(s::_ObsExtVec, ::Type{T}, p, t) where {T} =
    !(s.ttalt === t && s.tealt === _epoch_value(s.epoch) && _pstamp_same(s.tpalt, p))
@inline function _obsext_mark_t!(s::_ObsExtVec, ::Type{Float64}, p, t)
    if t isa Float64
        _pstamp_same(s.tp64, p) || (s.tp64 = _pstamp_reuse(s.tp64, p))
        s.tt64 = t
        s.te64 = _epoch_value(s.epoch)
    else
        s.tp64 === _CSE_INVALID || (s.tp64 = _CSE_INVALID)
    end
    return nothing
end
@inline function _obsext_mark_t!(s::_ObsExtVec, ::Type{T}, p, t) where {T}
    if isbits(t)
        _pstamp_same(s.tpalt, p) || (s.tpalt = _pstamp_reuse(s.tpalt, p))
        s.ttalt === t || (s.ttalt = t)
        s.tealt = _epoch_value(s.epoch)
    else
        s.tpalt === _CSE_INVALID || (s.tpalt = _CSE_INVALID)
    end
    return nothing
end
