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
# Such an input gets a block of slots after the observeds', and the kernels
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
# At a value type other than Float64 a block holds the input as that type (a dual
# number with zero partials), as a materialized observed's does. The value is the
# same; a derivative that is zero may change its sign (`-0.0 + 0.0`).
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
    const offs::IdDict{Vector{Float64}, Int}
end
_LivePlan(base::Int) = _LivePlan(base, 0, Vector{Float64}[], IdDict{Vector{Float64}, Int}())

# The run-time half: buffer `bufs[k]` goes to `o[at[k]:…]` of the observed
# buffer. A program workspace rebuilds it around its own buffers.
struct _LiveLoads
    bufs::Vector{Vector{Float64}}
    at::Vector{Int}
    n::Int
end
function _live_loads(pl::_LivePlan, n_states::Int)
    isempty(pl.bufs) && return nothing
    return _LiveLoads(pl.bufs, Int[pl.offs[b] - n_states + 1 for b in pl.bufs], pl.n)
end

@inline _run_live_loads!(::Nothing, o) = nothing
function _run_live_loads!(l::_LiveLoads, o)
    for k in eachindex(l.bufs)
        b = l.bufs[k]
        copyto!(o, l.at[k], b, 1, length(b))
    end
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

# The slot before buffer `b`'s block, which is made on first use.
function _live_offset!(pl::_LivePlan, b::Vector{Float64})
    return get!(pl.offs, b) do
        off = pl.base + pl.n
        push!(pl.bufs, b)
        pl.n += length(b)
        off
    end
end

# The same read, at the same address, of the buffer's block.
function _live_as_state(a::_AccDesc, pl::_LivePlan)
    _is_live_read(a) || return a
    b = a.arr::Vector{Float64}
    off = _live_offset!(pl, b)
    a.kind === _AK_ARR_FIXED && return _AccStateFixed(off + a.idx)
    conn = a.kind === _AK_FORCING_BOX ? ((off + 1):(off + length(b))) : a.conn .+ off
    return _mkacc(
        _AK_STATE_TBL_BOX; conn = conn, s1 = a.s1, s2 = a.s2, s3 = a.s3, off = a.off, sx = a.sx
    )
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
        own = _oop_x_kernel_sig(kernels[js[1]], true)
        all(j -> _oop_x_kernel_sig(kernels[j], true) == own, js) && continue
        out === nothing && (out = collect(_AccKernel, kernels))
        for j in js
            reads[j] || continue
            K = kernels[j]
            out[j] = _AccKernel(K.cells, K.spine, _AccDesc[_live_as_state(a, pl) for a in K.acc], K.cse)
        end
    end
    return out === nothing ? kernels : out
end
