# Parameter-dependent discrete caches have a primal buffer and lazily allocated
# shadows, one set per parameter value type. Refill selects each cache's active
# shadow before any fill or RHS reader runs. Interpreted gathers then load that
# buffer directly, and generated kernels hoist typed tab groups out of the loops.

# ---- The parameters' value type --------------------------------------------
#
# `S`: `Float64` promoted with every number `p` holds (an array's element type
# for an array entry). Computed from the type of `p` alone, so it folds to a
# constant at each call site. A reader asks for it only once the call's value
# type `T` is not `Float64` (`T === Float64` already implies `S === Float64`).
@inline _dcache_type(::Nothing) = Float64
@inline _dcache_type(p::NamedTuple) = promote_type(Float64, _dcache_num_types(values(p)))
@inline _dcache_type(p::Tuple) = promote_type(Float64, _dcache_num_types(p))
@inline _dcache_type(p::AbstractArray) = promote_type(Float64, _dcache_num(eltype(p)))
@inline _dcache_type(p) = Float64

@inline _dcache_num_types(::Tuple{}) = Float64
@inline _dcache_num_types(x::Tuple) =
    promote_type(_dcache_num(typeof(x[1])), _dcache_num_types(Base.tail(x)))
@inline _dcache_num(::Type{T}) where {T <: Number} = T
@inline _dcache_num(::Type{A}) where {A <: AbstractArray} = _dcache_num(eltype(A))
@inline _dcache_num(::Type) = Float64

# A set is stamped with the full parameters (including partials) and the
# epoch at the last successful fill. Its vectors retain their identity.
mutable struct _ShadowSet{S}
    vecs::Vector{Vector{S}}
    stamp::Any
    filled_epoch::UInt64
    filled::Bool
end

function _shadow_set!(sets::Vector{Any}, buffers::Vector{_DCacheBuffer}, ::Type{S}) where {S}
    for set in sets
        set isa _ShadowSet{S} && return set
    end
    set = _ShadowSet{S}([zeros(S, length(b)) for b in buffers], nothing, UInt64(0), false)
    push!(sets, set)
    return set
end

@noinline function _throw_no_shadow(b::_DCacheBuffer, ::Type{S}) where {S}
    throw(
        TreeWalkError(
            "E_TREEWALK_DISCRETE_MATERIALIZE",
            "discrete-cadence cache '$(b.name)' has no selected shadow of value type $S. " *
                "Refill the build's caches with the call's parameters before reading them."
        )
    )
end

@inline _dcache_vec(f::Vector{Float64}, p, ::Type) = f
@inline _dcache_vec(b::_DCacheBuffer, p, ::Type{Float64}) = b.primal
@inline _dcache_vec(b::_DCacheBuffer, p, ::Type) = _dcache_vec_s(b, _dcache_type(p))
@inline _dcache_vec_s(b::_DCacheBuffer, ::Type{Float64}) = b.primal
@inline function _dcache_vec_s(b::_DCacheBuffer, ::Type{S}) where {S}
    v = b.active
    v isa Vector{S} || _throw_no_shadow(b, S)
    return v
end

@inline _dcache_vec(cg::_ConstGatherArray, p, ::Type{Float64}) = cg.flat
@inline function _dcache_vec(cg::_ConstGatherArray, p, ::Type{T}) where {T}
    b = cg.shadow
    return b === nothing ? cg.flat : _dcache_vec_s(b, _dcache_type(p))
end

# ---- Generated code's read -------------------------------------------------------
#
# A live gather's array (`_ConstGatherArray`) over a shadow buffer, for the
# generated code that reads `A.flat`, `A.strides` and `_const_gather_sub(A, …)`.
struct _ShadowGather{S}
    flat::Vector{S}
    strides::Vector{Int}
    dims::Vector{Int}
    boundary::Vector{Symbol}
    name::String
end

_dcache_obj_buffer(o::_ConstGatherArray) = o.shadow

_dshadow_type(::Type{Vector{Float64}}, ::Type{S}) where {S} = Vector{S}
_dshadow_type(::Type{_ConstGatherArray}, ::Type{S}) where {S} = _ShadowGather{S}
_dshadow_obj(::Vector{Float64}, v::Vector{S}) where {S} = v
_dshadow_obj(o::_ConstGatherArray, v::Vector{S}) where {S} =
    _ShadowGather{S}(v, o.strides, o.dims, o.boundary, o.name)

# Generated chunks can first encounter a type in parallel. Publish each fully
# initialized alternate as part of an immutable snapshot of the group list.
mutable struct _DCacheGroup{E}
    const objs::Vector{E}
    const buffers::Vector{_DCacheBuffer}
    @atomic alts::Vector{Any}
    const lock::Threads.SpinLock
end

_DCacheGroup(objs::Vector{_DCacheBuffer}) =
    _DCacheGroup(_dcache_primal.(objs), objs, Any[], Threads.SpinLock())
_DCacheGroup(objs::Vector{_ConstGatherArray}) =
    _DCacheGroup(objs, _DCacheBuffer[o.shadow for o in objs], Any[], Threads.SpinLock())

@inline _dcache_grp(g::_DCacheGroup, p, ::Type{Float64}) = g.objs
@inline _dcache_grp(g::_DCacheGroup, p, ::Type{T}) where {T} = _dcache_grp_s(g, _dcache_type(p))
@inline _dcache_grp_s(g::_DCacheGroup, ::Type{Float64}) = g.objs
@inline _dcache_grp_s(g::_DCacheGroup{E}, ::Type{S}) where {E, S} =
    _dcache_grp_alt(g, S)::Vector{_dshadow_type(E, S)}

@noinline function _dcache_grp_alt(g::_DCacheGroup{E}, ::Type{S}) where {E, S}
    V = Vector{_dshadow_type(E, S)}
    for a in (@atomic :acquire g.alts)
        a isa V && return a
    end
    lock(g.lock)
    try
        alts = @atomic :acquire g.alts
        for a in alts
            a isa V && return a
        end
        alt = V(undef, length(g.objs))
        for i in eachindex(g.objs)
            alt[i] = _dshadow_obj(g.objs[i], _dcache_vec_s(g.buffers[i], S))
        end
        @atomic :release g.alts = Any[alts..., alt]
        return alt
    finally
        unlock(g.lock)
    end
end

# The walker's per-axis subscript rule (node.jl), for generated code reading a
# shadow gather.
@inline function _const_gather_sub(cg::_ShadowGather, d::Int, sub::Int)
    n = @inbounds cg.dims[d]
    (1 <= sub <= n) && return sub
    return _resolve_const_index_oob(@inbounds(cg.boundary[d]), cg.name, d, sub, n)
end
