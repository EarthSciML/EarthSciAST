# tree_walk/live_loads.jl — live input arrays read through the extended slot
# space, where that lets kernels merge.
#
# The class merge (oop_merge.jl) turns a leaf that varies across a class into a
# per-lane table of indices into ONE array. State slots and the materialized
# observeds are one array (the extended slot space, obs_buffers.jl), so kernels
# that read different observeds, or a state in one cell and an observed in the
# next, share a class. Two live input buffers are two arrays, and neither is the
# slot space, so the same equations reading inputs instead of observeds stay
# apart: one class per input (twelve tracers, each with its own boundary
# arrays), times one per pattern of cells that read the input rather than the
# state (the edges and corners of a stencil's domain). Every class is a loop
# nest the build emits and Julia compiles, so the compile time follows.
#
# The entries read from such an input get slots after the observeds', and the kernels
# concerned read it there. Only kernels whose class grows by it are changed: the
# rest, and every affine box kernel the merge leaves alone, read the live buffer
# directly as before. The indices were resolved and checked against the input's
# own bounds before this, so no read moves.
#
# The blocks are loaded from the live buffers before the fill levels run, when
# the build's forcing epoch has moved, and on every call unless every writer
# announces its writes (`_ForcingEpoch.announced`, cadence_stamp.jl): a
# kernel's direct read sees an unannounced write at the next call, and so does
# this one.
#
# The loads always hold Float64 values, including under AD. Promoting a live
# value to a dual before evaluating an operation such as sqrt at zero can
# introduce NaN partials.
#
# In place and over the whole domain only. The out-of-place product takes its
# buffers as arguments, a tile keeps every box kernel, and a lane program
# gathers its inputs per lane.

# The inputs a build loads, as `_load_live_reads!` finds them. `n` slots so far,
# from slot `base + 1`.
mutable struct _LivePlan
    const base::Int
    n::Int
    const bufs::Vector{Vector{Float64}}
    const slots::IdDict{Vector{Float64}, Dict{Int, Int}}
end
_LivePlan(base::Int) = _LivePlan(
    base, 0, Vector{Float64}[], IdDict{Vector{Float64}, Dict{Int, Int}}()
)

struct _LiveLoads
    bufs::Vector{Vector{Float64}}
    # For each source buffer, its (source index => packed index) pairs.
    entries::Vector{Vector{Pair{Int, Int}}}
    n::Int
end
function _live_loads(pl::_LivePlan)
    isempty(pl.bufs) && return nothing
    entries = [sort!(collect(pl.slots[b]); by = last) for b in pl.bufs]
    return _LiveLoads(pl.bufs, entries, pl.n)
end

function _run_live_loads!(l::_LiveLoads, ext::_ObsExtVec)
    epoch = _epoch_value(ext.epoch)
    ext.epoch.announced && ext.live_epoch === epoch && return nothing
    o = ext.f64
    off = length(o) - l.n
    for k in eachindex(l.bufs)
        b = l.bufs[k]
        for (src, dst) in l.entries[k]
            @inbounds o[off + dst] = b[src]
        end
    end
    ext.live_epoch = epoch
    return nothing
end

function _live_loads_on()
    _oop_merge_disabled() && return false
    spec = _range_spec_now()
    return spec === nothing || _range_memo_records(spec)
end

# A read of a live input buffer. A discrete cache is not one: a derivative with
# respect to parameters reads its shadow (discrete_shadow.jl).
_is_live_read(a::_AccDesc) = _oop_x_forcfam(a.kind) && a.arr isa Vector{Float64}

# Build a slot table over the kernel's lanes, deduplicating source indices
# even when several leaves or stages read the same entry.
function _live_as_state(a::_AccDesc, pl::_LivePlan, cells::_CellSet, out, mis)
    _is_live_read(a) || return a
    b = a.arr::Vector{Float64}
    slots = get!(pl.slots, b) do
        push!(pl.bufs, b)
        Dict{Int, Int}()
    end
    function slot(i)
        packed = get!(slots, i) do
            pl.n += 1
        end
        return pl.base + packed
    end
    if a.kind === _AK_ARR_FIXED
        i = slot(a.idx)
        return _AccStateTblBox(i:i, 0, 0, 0, 1)
    end
    conn = Vector{Int}(undef, length(out))
    for l in eachindex(conn)
        addr = _oop_boxaddr(a, mis, l)
        conn[l] = slot(a.kind === _AK_FORCING_BOX ? addr : a.conn[addr])
    end
    mis === nothing && return _AccStateTblBox(conn, 1, 0, 0, 1)
    strides = cumprod(Int[1; length.(cells.ranges[1:(end - 1)])])
    off = 1 - sum((first(r) - 1) * s for (r, s) in zip(cells.ranges, strides))
    return _AccStateTblBox(conn, strides, off)
end

# Class merging can expand an invariant recipe with an access into every
# lane. Keep the original kernels when that would repeat invariant work.
function _live_merge_loses_invariants(K::_AccKernel)
    return _cellset_ncells(K.cells) > 1 &&
        any(r -> !_oop_inv_nodes_identical(_Node[r], _ -> K, 1), K.cse.inv_recipes)
end

# `kernels` with the live reads that keep them out of a common class made slot
# reads: where kernels of several classes (round 2's, `_oop_x_kernel_sig`) fall
# into one once a live input counts as the slot space, those kernels read their
# inputs from it. `keep_affine` as in `_merge_acc_kernel_classes`.
_load_live_reads!(::Nothing, kernels; keep_affine::Bool = false) = kernels
function _load_live_reads!(
        pl::_LivePlan, kernels::AbstractVector{_AccKernel}; keep_affine::Bool = false
    )
    reads = [_anyof(_is_live_read, K.acc) for K in kernels]
    (length(kernels) > 1 && any(reads)) || return kernels
    kept = keep_affine ? _affine_boxes_to_keep(kernels) : Int[]
    scatter = _scatter_keep_now()
    groups = Dict{UInt, Vector{Int}}()
    for (j, K) in enumerate(kernels)
        (insorted(j, kept) || (scatter !== nothing && haskey(scatter, K))) && continue
        h, _ = _oop_x_kernel_sig(K, _oop_plan_vecable(K); live_as_state = true)
        h === nothing || push!(get!(groups, h, Int[]), j)
    end
    out = nothing
    for js in sort!(collect(values(groups)); by = first)
        (length(js) > 1 && any(j -> reads[j], js)) || continue
        any(j -> _live_merge_loses_invariants(kernels[j]), js) && continue
        own = _oop_x_kernel_sig(kernels[js[1]], true)
        all(j -> _oop_x_kernel_sig(kernels[j], true) == own, js) && continue
        out === nothing && (out = collect(_AccKernel, kernels))
        for j in js
            reads[j] || continue
            K = kernels[j]
            lanes, mis = _oop_acc_lanes(K.cells)
            acc = _AccDesc[_live_as_state(a, pl, K.cells, lanes, mis) for a in K.acc]
            out[j] = _AccKernel(K.cells, K.spine, acc, K.cse)
        end
    end
    return out === nothing ? kernels : out
end
