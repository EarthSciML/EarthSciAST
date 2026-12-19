# tree_walk/discrete_shadow.jl — the discrete-cadence caches under parameters
# that are not `Float64`: their shadow copies of the parameters' value type, and
# how every reader picks the copy its call's parameters ask for.
#
# A discrete-cadence cache (build_discrete_cache.jl) holds a forcing-derived
# field that may read scalar parameters, filled once per refresh. Its buffer is
# `Float64`, and every reader holds that buffer by identity (a node payload, an
# access descriptor, a generated function's tab). Called with dual-number
# parameters — a forward sensitivity with respect to `p` — a `Float64` buffer
# cannot carry the derivative of the field with respect to `p`, so each cache
# gets a SHADOW of the parameters' value type `S` (`_dcache_type`): filled from
# that `p` and the current forcing by the same fills, in the same order, the
# first time a call with such a `p` comes and again whenever `p` (its partials
# included) or the forcing moves (`_DiscreteRefill`, obs_buffers.jl).
#
# Readers choose by the call's value types, with the `Float64` choice made at
# compile time from the types alone: a `Float64` call reads the `Float64`
# buffer through the same code as before. Under any other value type a reader
# asks for the buffer of `S`:
#
#   * the walkers (`_eval_node`, `_eval_acc` and its `_fetch`) through
#     `_dcache_vec`, which finds the cache behind a buffer in a process-wide
#     index by the buffer's identity (`_dcache_entry`); a buffer that is not a
#     cache (a raw forcing buffer, a const array) is returned as it is;
#   * generated code through its tab groups: a group whose objects read a cache
#     is a group of its own (`_cg_tab!`), packed as a `_DCacheGroup`, and the
#     function's group hoist reads it through `_dcache_grp`, which hands back
#     the group of shadow objects of `S` (built once per `S`).
#
# The shadows of `S` are allocated on the first call with a `p` of that value
# type (`_shadow_set!`), and are never reallocated, so a group of shadow objects
# stays valid. A reader of a cache whose shadows of `S` were never filled — a
# call with dual-number parameters that reached a reader without coming through
# a refill — throws rather than read a buffer of the wrong type.
#
# The `Float64` caches are kept at the primal of a dual-number `p`, so a reader
# that needs only the primal of a cache value (an integer subscript,
# `_index_int`) reads the right one from the `Float64` buffer.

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

# ---- The shadows of one build ------------------------------------------------
#
# One per build with discrete caches: the caches' lengths, in fill order, and a
# `_ShadowSet` per value type met. `stamp` is the `p` the set was filled for
# (`_pstamp`: a dual number's partials are part of it, so a call with the same
# primal and other partials refills), `filled_epoch` the build's forcing epoch
# at that fill.
mutable struct _ShadowSet{S}
    vecs::Vector{Vector{S}}
    stamp::Any
    filled_epoch::UInt64
    filled::Bool
end

mutable struct _DiscreteShadows  # mutable: the buffer index holds it by a weak reference
    lens::Vector{Int}
    names::Vector{String}
    sets::Vector{Any}
end
_DiscreteShadows() = _DiscreteShadows(Int[], String[], Any[])

function _shadow_set(sh::_DiscreteShadows, ::Type{S}) where {S}
    for s in sh.sets
        s isa _ShadowSet{S} && return s
    end
    return nothing
end

# The set of `S`, allocated (zeroed, not filled) on first use. Called only by
# the refill, before any reader of the call runs.
function _shadow_set!(sh::_DiscreteShadows, ::Type{S}) where {S}
    s = _shadow_set(sh, S)
    s === nothing || return s
    s = _ShadowSet{S}(Vector{S}[zeros(S, n) for n in sh.lens], nothing, UInt64(0), false)
    push!(sh.sets, s)
    return s
end

@noinline function _throw_no_shadow(sh::Union{Nothing, _DiscreteShadows}, k::Int, ::Type{S}) where {S}
    name = sh === nothing ? "a discrete-cadence cache" : "discrete-cadence cache '$(sh.names[k])'"
    throw(
        TreeWalkError(
            "E_TREEWALK_DISCRETE_MATERIALIZE",
            "$name was read with parameters of value type $S, for which it has no " *
                "filled shadow: the reader was called without the build's refill for " *
                "those parameters (the in-place right-hand side and the observed reads " *
                "refill first). A Float64 cache cannot carry a derivative with respect " *
                "to the parameters, so the read is refused rather than answered from it."
        )
    )
end

# ---- The index from a buffer to its cache -------------------------------------
#
# Every cache buffer the readers hold (the `pgather` flat) → its build's shadows
# and its position in them. Keyed by the buffer's address and holding weak
# references only, so a build that is dropped takes its caches with it; an
# entry whose buffer is gone is skipped and pruned at the next registration.
# Readers load the current dictionary without a lock; a registration replaces
# it with a new one.
struct _DCacheEntry
    flat::WeakRef
    shadows::WeakRef
    k::Int
end

mutable struct _DCacheIndex
    @atomic entries::Dict{UInt, _DCacheEntry}
end
const _DCACHE_INDEX = _DCacheIndex(Dict{UInt, _DCacheEntry}())
const _DCACHE_INDEX_LOCK = ReentrantLock()

_dcache_index_reset!() = (@atomic _DCACHE_INDEX.entries = Dict{UInt, _DCacheEntry}(); nothing)

@inline _dcache_key(f::Vector{Float64}) = UInt(pointer_from_objref(f))

function _dcache_register!(f::Vector{Float64}, sh::_DiscreteShadows, k::Int)
    lock(_DCACHE_INDEX_LOCK) do
        old = @atomic _DCACHE_INDEX.entries
        new = Dict{UInt, _DCacheEntry}()
        for (key, e) in old
            e.flat.value === nothing || (new[key] = e)
        end
        new[_dcache_key(f)] = _DCacheEntry(WeakRef(f), WeakRef(sh), k)
        @atomic _DCACHE_INDEX.entries = new
    end
    return nothing
end

# The entry of the cache whose buffer is `f`, or `nothing` for any other buffer.
function _dcache_entry(f::Vector{Float64})
    e = get(@atomic(_DCACHE_INDEX.entries), _dcache_key(f), nothing)
    (e === nothing || e.flat.value !== f) && return nothing
    return e
end
_dcache_entry(::Any) = nothing

# The shadow buffer of `S` behind `f`, or `f` itself when it is not a cache.
@noinline function _dcache_shadow(f::Vector{Float64}, ::Type{S}) where {S}
    e = _dcache_entry(f)
    e === nothing && return f
    sh = e.shadows.value
    set = sh === nothing ? nothing : _shadow_set(sh::_DiscreteShadows, S)
    (set === nothing || !set.filled) && _throw_no_shadow(sh, e.k, S)
    return set.vecs[e.k]
end

# ---- A walker's read -----------------------------------------------------------
#
# The buffer a walker reads for `f` in a call at value type `T` with parameters
# `p`. At `T === Float64` it is `f`, chosen by dispatch.
@inline _dcache_vec(f::Vector{Float64}, p, ::Type{Float64}) = f
@inline _dcache_vec(f::Vector{Float64}, p, ::Type{T}) where {T} = _dcache_vec_s(f, _dcache_type(p))
@inline _dcache_vec_s(f::Vector{Float64}, ::Type{Float64}) = f
@inline _dcache_vec_s(f::Vector{Float64}, ::Type{S}) where {S} = _dcache_shadow(f, S)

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

# Whether a tab object reads a cache, and which: its entry, or `nothing`.
_dcache_obj_entry(o::Vector{Float64}) = _dcache_entry(o)
_dcache_obj_entry(o::_ConstGatherArray) = _dcache_entry(o.flat)
_dcache_obj_entry(::Any) = nothing

_dshadow_type(::Type{Vector{Float64}}, ::Type{S}) where {S} = Vector{S}
_dshadow_type(::Type{_ConstGatherArray}, ::Type{S}) where {S} = _ShadowGather{S}
_dshadow_obj(::Vector{Float64}, v::Vector{S}) where {S} = v
_dshadow_obj(o::_ConstGatherArray, v::Vector{S}) where {S} =
    _ShadowGather{S}(v, o.strides, o.dims, o.boundary, o.name)

# A generated function's tab group whose objects read caches. `objs` is the
# group a `Float64` call reads; `alts` the groups of shadow objects, one per
# value type, built on the first read at that type and replaced (never
# mutated) under `lock`, so the chunks of a threaded section read it freely.
struct _DCacheGroup{E}
    objs::Vector{E}
    refs::Vector{Tuple{_DiscreteShadows, Int}}
    alts::Base.RefValue{Vector{Any}}
    lock::Threads.SpinLock
end
function _DCacheGroup(objs::Vector{E}) where {E}
    refs = Tuple{_DiscreteShadows, Int}[]
    for o in objs
        e = _dcache_obj_entry(o)
        sh = e === nothing ? nothing : e.shadows.value
        sh === nothing && throw(
            TreeWalkError(
                "E_TREEWALK_INTERNAL",
                "a codegen tab group of discrete-cadence caches holds an object that reads none"
            )
        )
        push!(refs, (sh::_DiscreteShadows, e.k))
    end
    return _DCacheGroup{E}(objs, refs, Ref(Any[]), Threads.SpinLock())
end

@inline _dcache_grp(g::_DCacheGroup, p, ::Type{Float64}) = g.objs
@inline _dcache_grp(g::_DCacheGroup, p, ::Type{T}) where {T} = _dcache_grp_s(g, _dcache_type(p))
@inline _dcache_grp_s(g::_DCacheGroup, ::Type{Float64}) = g.objs
@inline _dcache_grp_s(g::_DCacheGroup{E}, ::Type{S}) where {E, S} =
    _dcache_grp_alt(g, S)::Vector{_dshadow_type(E, S)}

@noinline function _dcache_grp_alt(g::_DCacheGroup{E}, ::Type{S}) where {E, S}
    V = Vector{_dshadow_type(E, S)}
    for a in g.alts[]
        a isa V && return a
    end
    lock(g.lock)
    try
        for a in g.alts[]
            a isa V && return a
        end
        alt = V(undef, length(g.objs))
        for i in eachindex(g.objs)
            sh, k = g.refs[i]
            set = _shadow_set(sh, S)
            (set === nothing || !set.filled) && _throw_no_shadow(sh, k, S)
            alt[i] = _dshadow_obj(g.objs[i], set.vecs[k])
        end
        g.alts[] = Any[g.alts[]..., alt]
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
