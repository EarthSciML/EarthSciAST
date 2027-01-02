# Lanes (API_SPEC §5.8, "Lanes"): an operator rebuilt with each lane set's
# loop collapsed to one lane index, evaluated over a run-time list of cells or
# columns.

"""
    SharePosition

Where a lane's contribution to a state lies along one axis of the state (API_SPEC
§5.8, "Shares of a total"). Indices along an axis are those of the model, from 1,
as the entries of `cells` are. By `kind`:

- `:fixed`: the index `offset`, the same for every cell;
- `:cell`: the lane's own index along lane set number `set` of the layout's
  `sets`, plus `offset`;
- `:free`: `offset` plus each of `1:n`, with `n` the block's next extent. The
  block holds an element for each.

`set` is 0 but for `:cell`.
"""
struct SharePosition
    kind::Symbol
    set::Int
    offset::Int
end

"""
    LaneBlock

One variable's block in a lane buffer (API_SPEC §5.8, "Lanes"): `name`, its
non-lane index `sets` and their `extents`, and its `offset` in units of lanes:
element `e` (1-based, column-major over the non-lane sets) of lane `l` is at
slot `(offset + e - 1)·L + l`.

With `share`, the variable is a state whose rule is a total over the cells, and
its `du` at a lane is what that cell adds to it: a caller adds the lanes'
([`add_shares!`](@ref), `shares` of [`lanes`](@ref)). `positions` says which
elements of the state the block's are, one [`SharePosition`](@ref) per axis of the
state. It is empty for a 0-d state, and for a block without `share`. A state can
have several such blocks, each with its own positions ([`lane_blocks`](@ref)).
"""
struct LaneBlock
    name::String
    sets::Vector{String}
    extents::Vector{Int}
    offset::Int
    share::Bool
    positions::Vector{SharePosition}
end
LaneBlock(name, sets, extents, offset, share = false) =
    LaneBlock(name, sets, extents, offset, share, SharePosition[])

"""
    LaneLayout

The `u` and `aux` blocks of a lane program, the lane sets, and the number of
elements per lane of each buffer (`u` and `aux`).
"""
struct LaneLayout
    u::Vector{LaneBlock}
    aux::Vector{LaneBlock}
    sets::Vector{String}
    n_u::Int
    n_aux::Int
end

"""
    lane_blocks(layout::LaneLayout, name) -> Vector{LaneBlock}

Every block of the variable `name`, in `u` and then `aux`, in layout order. A state
whose rule is an array total can have several, each only a part of it
([`LaneBlock`](@ref)).
"""
lane_blocks(layout::LaneLayout, name::AbstractString) =
    LaneBlock[b for bs in (layout.u, layout.aux) for b in bs if b.name == name]

#
# A lane program is the operator rebuilt with each lane set's loop collapsed
# onto one lane index. Every state, and every state-dependent observed, keeps
# its rank: the lane index runs along its first lane dimension over `1..C` and
# its other lane dimensions are pinned to `1`, so a state read at offset 0 is
# an ordinary in-box read and a column read keeps its offset. Every other use
# of a lane loop variable — a coordinate, a level gate, a subscript of a
# forcing buffer, an array parameter or a state-free observed — reads a live
# lane buffer holding each lane's global index (`__lane_<set>`), or, for an
# array read whose subscript depends on the lane alone, a live pre-gathered
# lane input. One build serves every batch: a call runs its lanes through the
# `C`-lane program chunk by chunk.

const _LANE_CHUNK = 64

# A term of the rule of an array state held as contributions, with what each loop
# of the rule is in it (placed.jl).
struct _SharePiece
    positions::Vector{SharePosition}
    free::Vector{Tuple{String, Int}}    # the index set and extent of each free position
    body::ASTExpr
    roots::Vector{ASTExpr}
end

# One pre-gathered lane input: `buf[l] = src[subs…]` at lane `l`'s cell.
struct _LaneGather
    buf::Vector{Float64}             # the program's live buffer (C lanes)
    src::AbstractArray               # const array or live forcing buffer
    dims::Vector{Int}                # `size(src)`
    name::String
    subs::Vector{ASTExpr}
    vars::Vector{Pair{String, Int}}   # loop variable → lane-set row of `cells`
    consts::AbstractDict             # the const arrays a subscript may read
    columns::Vector{Pair{String, UnitRange{Int}}}
end

# A pre-gathered input's subscripts, compiled once at program build.
#
# A subscript of a pre-gathered read is a function of the lane's global indices
# along the lane sets it reads (and of const arrays). At build it becomes one
# of two forms, each giving at a call the integer `_eval_const_int` gives:
#  - affine (`+`, `-`, `*` by a constant, integer literals): `c0 + Σ coef·v`,
#    then resolved on its axis as `_resolve_const_index` resolves it;
#  - anything else: a table over every index tuple of the lane sets it reads,
#    already resolved: the axis position, 0 where the resolution throws (the
#    input is 0.0, which in place no lane takes: `_lane_read_in_range`), -1
#    where evaluating the subscript throws (the call raises that error);
#  - anything else whose table would exceed `_LANE_SUBSCRIPT_TABLE_MAX`
#    entries: evaluated per lane at the call (`_eval_const_int`), which
#    allocates.
# So a call of the first two forms reads `cells` and integer tables only: no
# expression walk, no dictionary, no allocation.
struct _LaneSubscript
    rows::Vector{Int}       # the `cells` row of each lane set it reads
    exts::Vector{Int}       # those sets' extents
    affine::Bool
    tabled::Bool            # not affine: `table` holds it (else evaluated per lane)
    c0::Int
    coef::Vector{Int}       # per row (affine)
    table::Vector{Int32}    # column-major over `rows` (tabled)
end

# The largest subscript table built (entries, 4 bytes each). A table covers
# every index tuple of the lane sets its subscript reads, which at production
# extents (three full grid axes) is far too large to build or hold; a larger
# subscript is evaluated at the call instead. A `Ref` so a test can lower it.
const _LANE_SUBSCRIPT_TABLE_MAX = Ref(1 << 20)

struct _LaneGatherPlan
    subs::Vector{_LaneSubscript}
    dims::Vector{Int}
    strides::Vector{Int}     # column-major over `dims`
    policy::Vector{Symbol}   # each axis's boundary policy (`_const_dim_boundary`)
end

# Copy plan of one variable between the lane layout and the internal layout.
struct _LaneCopy
    offset::Int                      # in units of lanes
    slot1::Vector{Int}               # internal slot of lane 1, per column element
    lstride::Int                     # internal slot step per lane
end

"""
    LaneProgram

An operator over a run-time list of cells (`:cells`) or columns (`:columns`)
([`lanes`](@ref)). Evaluate it with [`rhs!`](@ref) on buffers in its
[`lane_layout`](@ref). One build serves every batch size. Reentrant across
distinct workspaces: each [`rhs_workspace`](@ref) owns its lane buffers.
"""
struct LaneProgram{F}
    op::RhsProgram
    sets::Vector{String}
    C::Int
    f!::F
    internal::StateLayout
    layout::LaneLayout
    index_bufs::Vector{Vector{Float64}}   # per lane set, the live lane-index buffer
    gathers::Vector{_LaneGather}
    gather_slots::Vector{Int}        # per gather, its source's forcing slot (0: const)
    gplans::Vector{_LaneGatherPlan}  # per gather, its compiled subscripts
    # The gathers that read the same position at every cell, in order of
    # their first (`_lane_gather_groups`): a call computes the position once
    # per group and lane.
    ggroups::Vector{Vector{Int}}
    gflat::Vector{Vector{Float64}}   # per gather of const data, that data (else empty)
    exts::Vector{Int}                # per lane set, its extent
    ucopy::Vector{_LaneCopy}
    uread::Vector{_LaneCopy}         # those of `ucopy` whose state the program reads
    acopy::Vector{_LaneCopy}
    params::Dict{String, Int}
    shared::_RhsShared
    # The live buffer of each lane's time (U19), the last lane buffer of a
    # workspace; `nothing` when the program reads no per-lane time.
    tbuf::Union{Nothing, Vector{Float64}}
    # The observeds of `t` evaluated once per call at one time (no lane set),
    # which a call at mixed times refuses.
    tshared::Vector{String}
    # The observeds of `t` computed per lane that read one of `tshared`, which
    # the refusal names too.
    treaders::Vector{String}
    # `:cells` lanes over no index set (`_scalar_lanes`): each lane is the
    # whole 0-d model, evaluated by the operator's own program at the lane's
    # state and time.
    scalar::Bool
    # What each optimization pass did for this program (API_SPEC §5.8): the
    # Problem's document passes, then the backend passes of the lane build
    # (the operator's own, for lanes over no index set).
    passes::Vector{PassRecord}
    # The entries of each run-time geometry table of a workspace
    # (`RhsWorkspace.gbufs`) that a call sets to its active lanes
    # (`_lane_geometry!`): `(position, kind, value)`.
    geo::Vector{Vector{NTuple{3, Int}}}
    # A fixed-bound section evaluates inactive lanes and needs their inputs.
    pad_lanes::Bool
    # The scalar parameters a lane has its own value of (`lanes`' `inputs`):
    # their names, their positions in the parameter vector and, per name, the
    # observeds of it evaluated once per call (no lane form), which a call
    # whose lanes hold other values than the parameter vector refuses. Their
    # live buffers follow the gathers in a workspace's lane buffers.
    inputs::Vector{String}
    islots::Vector{Int}
    ishared::Vector{Vector{String}}
    share_blocks::Dict{String, Vector{Int}}
    # The extents of the axes of every state the lanes hold shares of.
    share_dims::Dict{String, Vector{Int}}

    # Share inference and native code across kernel types. The constructed
    # program still carries the concrete lane kernel type for evaluation.
    Base.@nospecializeinfer function LaneProgram(
            @nospecialize(op::RhsProgram), sets, C, @nospecialize(f!), internal, layout,
            index_bufs, gathers, gather_slots, gplans, ggroups, gflat, exts, ucopy, uread, acopy,
            params, shared, tbuf, tshared, treaders, scalar, passes, geo, pad_lanes,
            inputs, islots, ishared, share_dims = Dict{String, Vector{Int}}()
        )
        share_blocks = Dict(name => Int[] for name in keys(share_dims))
        for (i, block) in enumerate(layout.u)
            block.share && push!(share_blocks[block.name], i)
        end
        return new{typeof(f!)}(
            op, sets, C, f!, internal, layout, index_bufs, gathers, gather_slots, gplans,
            ggroups, gflat, exts, ucopy, uread, acopy, params, shared, tbuf, tshared, treaders, scalar, passes,
            geo, pad_lanes, inputs, islots, ishared, share_blocks, share_dims
        )
    end
end

"""
    LaneInputs

Per-lane buffers of a lane program's non-state inputs ([`lane_inputs`](@ref)):
each lane set's global indices and every pre-gathered array read, for one
batch of `L` lanes. Filled by [`gather_lane_inputs!`](@ref).
"""
struct LaneInputs
    index::Vector{Vector{Float64}}
    gathered::Vector{Vector{Float64}}
    L::Int
    # The forcing set of the last gather that finished (`nothing` before the
    # first and after one that threw); `rhs!` evaluates the program's other
    # forcing reads against the same set.
    fs::Base.RefValue{Union{Nothing, ForcingSet}}
    owner::_RhsShared               # the lane program's
end

# What each parameter of a template body the lane rewrite entered stands for
# (`_lane_call`): `(:array, root)`, a lane array of the program passed whole
# (the call passes its lane box), `(:cell, set)` for the cell's index on a
# set, or `(:value, nothing)` for a value rewritten at the call site.
const _LaneBinding = Tuple{Symbol, Union{Nothing, String}}

struct _LaneFrame
    params::Dict{String, _LaneBinding}
end

mutable struct _LaneSpec <: _RangeSpec
    kind::Symbol
    sets::Vector{String}
    C::Int
    shapes::Dict{String, Vector{String}}       # array states
    index_bufs::Dict{String, Vector{Float64}}  # lane set → live buffer
    gathers::Vector{_LaneGather}
    laned::Set{String}                         # states + lane-ified observeds
    obs_shapes::Dict{String, Vector{String}}
    params::Dict{String, Int}
    ext::Dict{String, Int}
    fragment::Bool
    # The live lane buffer of each lane's time (U19): `t` in the lane scope
    # reads it at the lane. `nothing` for an out-of-place fragment.
    tbuf::Union{Nothing, Vector{Float64}}
    # The 0-d observeds of `t` computed per lane, read at the lane index
    # (`_range_promote_model`).
    promoted::Set{String}
    # The observeds of `t` the state equations read that are evaluated once
    # per call, at one time (no lane set): a call at mixed times refuses them.
    tshared::Vector{String}
    # `t`, the parameters of `inputs`, and every observed that depends on one
    # of them, which the hoist pass keeps off a lane-free lift.
    tnames::Set{String}
    # The observeds of `t` on a lane set that have no lane form (one reads
    # another cell of an array on a lane set), with every observed of `t`
    # they read: computed over the whole domain once per call, at one time,
    # as an observed of `t` with no lane set is (`_lane_instance`).
    whole::Set{String}
    # The parameters of the template body being rewritten (`_lane_call`):
    # `nothing` in the equations themselves.
    frame::Union{Nothing, _LaneFrame}
    # Variables declared without a shape, before the program's shape promotion.
    unshaped::Set{String}
    # The active lanes of a call (`_lane_geometry!`): the slot layouts of the
    # sections being emitted that run on every call, innermost last (empty
    # outside them, where nothing follows the active lanes); the lane of each
    # slot of such a layout (`_lane_slot_map`); and the run-time geometry
    # tables whose entries follow the active lanes, each with its entries.
    percall::Vector{Union{Nothing, StateLayout}}
    lanemaps::IdDict{StateLayout, Vector{Int32}}
    geos::Vector{Tuple{Vector{Int}, Vector{NTuple{3, Int}}}}
    pad_lanes::Bool
    # Bumped by a call whose lanes hold other cells than the last call's
    # (`_lane_cells_moved!`): the lane cadence tier's epoch (range_hooks.jl).
    lepoch::_ForcingEpoch
    # The observeds that depend on a state, directly or through others: the
    # ones with no whole-domain value to fall back to.
    statedep::Set{String}
    # The observeds of no state that this build found no lane form of: some
    # rule reads one at another cell or whole, or its own definition has none
    # (`_lane_needs_whole!`). The build is then retried with them, and all
    # they read, in `whole`.
    needwhole::Set{String}
    # Whether the equation being rewritten defines an observed of neither a
    # state nor `t`. Its whole-domain value is computed once per parameter
    # vector and forcing set, so when it reads another cell or folds terms the
    # cell chooses, that value is gathered (`whole_itself`) rather than folded
    # again whenever a lane holds another cell.
    once::Bool
    whole_itself::Bool
    # The observeds of `t` computed per lane that read one of `tshared`.
    treaders::Vector{String}
    # The scalar parameters each lane has its own value of, read in the lane
    # scope as `t` is: from a live lane buffer each (`ibufs`). `ishared` is, per
    # parameter, what `tshared` is for `t`.
    inputs::Vector{String}
    ibufs::Vector{Vector{Float64}}
    ishared::Vector{Vector{String}}
    # The 0-d states each lane holds a value of (shares.jl): those whose rule is a
    # total over the lanes' cells, and those a rule reads.
    shares::Set{String}
    scalars::Set{String}
    # The index set of each axis of the program's arrays, and the axes of the
    # observeds the build renames (`_lane_named_axes`).
    axes::Dict{String, Vector{String}}
    named::Dict{String, Vector{String}}
    # The array states held as contributions (placed.jl), and the index sets every
    # array is declared over.
    placed::Dict{String, Vector{_SharePiece}}
    declared::Dict{String, Vector{String}}
end
_LaneSpec(args::Vararg{Any, 15}) = _LaneSpec(args..., Set{String}())
_LaneSpec(args::Vararg{Any, 16}) = _LaneSpec(args..., nothing, Set{String}())
_LaneSpec(args::Vararg{Any, 18}) = _LaneSpec(
    args..., Union{Nothing, StateLayout}[], IdDict{StateLayout, Vector{Int32}}(),
    Tuple{Vector{Int}, Vector{NTuple{3, Int}}}[], false, _new_forcing_epoch(),
    Set{String}(), Set{String}(), false, false, String[],
    String[], Vector{Float64}[], Vector{String}[],
    Set{String}(), Set{String}(), Dict{String, Vector{String}}(), Dict{String, Vector{String}}(),
    Dict{String, Vector{_SharePiece}}(), Dict{String, Vector{String}}()
)

# The lane build retries with these observeds computed over the whole domain.
# A separate exception lets it reach `_lane_instance` through document-error
# recovery inside the build.
struct _LaneWholeFallback <: Exception
    names::Set{String}
end

_lane_refuse(rule, why) = _refuse_rule(_rule_display(rule), "lane: $why")

# A read of the lane array `n` that a lane's storage does not hold (another
# cell, or the whole array). An observed of no state has a whole-domain value:
# it is recorded, and the rewrite goes on, so one pass over the equations finds
# every such observed and one retry computes them (`_lane_instance`). `false`
# for a state, an observed of one, and in an out-of-place fragment, which
# evaluates nothing over the whole domain: the caller refuses the read.
function _lane_needs_whole!(spec::_LaneSpec, n::String)
    (spec.tbuf === nothing || !haskey(spec.obs_shapes, n) || n in spec.statedep) && return false
    push!(spec.needwhole, n)
    spec.whole_itself = spec.once
    return true
end

# The lane buffers are per-call inputs (tree_walk/range_hooks.jl): a call
# refills them for every chunk of lanes, so a value that reads one is computed
# on every call, like a value that reads the state, and no cadence stamp needs
# to see them change.
function _lane_buffers(spec::_LaneSpec)
    bufs = Vector{Float64}[spec.index_bufs[s] for s in spec.sets]
    append!(bufs, g.buf for g in spec.gathers)
    append!(bufs, spec.ibufs)
    spec.tbuf === nothing || push!(bufs, spec.tbuf)
    return bufs
end
# The live buffer of the `k`-th parameter of `inputs`.
_lane_input_name(k::Int) = "__lane_p_$k"
function _range_lane_inputs(spec::_LaneSpec)
    names = String["__lane_" * s for s in spec.sets]
    append!(names, "__lane_in_$k" for k in eachindex(spec.gathers))
    append!(names, (_lane_input_name(k) for k in eachindex(spec.inputs)))
    spec.tbuf === nothing || push!(names, "__lane_t")
    return names
end
function _range_lane_cell_inputs(spec::_LaneSpec)
    spec.fragment && return ()
    names = String["__lane_" * s for s in spec.sets]
    append!(names, "__lane_in_$k" for k in eachindex(spec.gathers))
    return names
end
_range_lane_parameters(spec::_LaneSpec) = spec.inputs
_range_lane_epoch(spec::_LaneSpec) = spec.fragment ? nothing : spec.lepoch
# By address: a gather of a pre-gathered input with columns reads it through a
# reshape, which shares its memory.
_range_is_lane_buffer(spec::_LaneSpec, buf) =
    buf isa Array{Float64} && !isempty(buf) &&
    _anyof(b -> pointer(b) == pointer(buf), _lane_buffers(spec))

# ---- The active lanes of a call (range_hooks.jl) ----
#
# A call evaluates lanes `1..m` of the `C` the program holds. Each loop of an
# emitted section that runs on every call and whose cells are lanes is cut to
# the active lanes through its run-time geometry: a box whose one axis runs
# over the lanes (its last index and length become `m`'s, its cell count `m`
# times its count per lane), or a list of cells whose first `q·m` are the cells
# of lanes `1..m` (its cell count becomes `q·m`). Each cell still computes the
# same operations on the same operands, so a lane's value is bit for bit the
# same at every `m`. A section that can still evaluate inactive lanes needs
# valid padding, including any values it reads from earlier sections. The
# out-of-place fragment for accelerators always keeps its fixed batch shape.

function _range_lanes_per_call(f, spec::_LaneSpec, layout)
    (spec.fragment || spec.C <= 1 || !(layout isa StateLayout)) && return f()
    return _lane_scope(f, spec, layout)
end
_range_lanes_memoized(f, spec::_LaneSpec) = _lane_scope(f, spec, nothing)

function _lane_scope(f, spec::_LaneSpec, layout)
    push!(spec.percall, layout)
    try
        return f()
    finally
        pop!(spec.percall)
    end
end

_range_lane_count(spec::_LaneSpec) =
    (spec.fragment || isempty(spec.percall) || spec.percall[end] === nothing) ? 0 : spec.C

function _range_lane_geometry!(spec::_LaneSpec, geo::Vector{Int}, entries)
    isempty(entries) && return nothing
    push!(spec.geos, (geo, collect(NTuple{3, Int}, entries)))
    return nothing
end

function _range_lane_padding!(spec::_LaneSpec, slots)
    (_range_lane_count(spec) <= 1 || spec.pad_lanes) && return nothing
    lane = _lane_slot_map(spec)
    spec.pad_lanes = any(s -> 1 <= s <= length(lane) && lane[s] > 1, slots)
    return nothing
end

function _range_lane_padding!(spec::_LaneSpec, cs::_CellSet)
    (_range_lane_count(spec) <= 1 || spec.pad_lanes) && return nothing
    _cellset_foreach_slot(s -> _range_lane_padding!(spec, (s,)), cs)
    return nothing
end

# The shape of the lane array `name` (a state or an observed computed per
# lane), or `nothing`.
function _lane_array_shape(spec::_LaneSpec, name::String)
    name in spec.laned || return nothing
    sh = get(spec.obs_shapes, name, nothing)
    sh === nothing || return sh
    return get(spec.shapes, name, nothing)
end

# The lane of each slot of the layout the sections being emitted address: a
# lane array's element on its first lane axis, 0 for a slot of anything else.
function _lane_slot_map(spec::_LaneSpec)
    L = spec.percall[end]::StateLayout
    return get!(spec.lanemaps, L) do
        lane = zeros(Int32, length(L))
        for b in L.blocks
            sh = _lane_array_shape(spec, b.name)
            sh === nothing && continue
            length(sh) == length(b.lo) || continue
            fd = findfirst(s -> s in spec.sets, sh)
            fd === nothing && continue
            ext = b.hi[fd] - b.lo[fd] + 1
            ext >= 1 || continue
            for e in 0:(b.len - 1)
                lane[b.base + e] = b.lo[fd] + div(e, b.strides[fd]) % ext
            end
        end
        lane
    end
end

# The block of layout `L` holding `slot`, or `nothing`.
function _lane_block_at(L::StateLayout, slot::Int)
    bs = L.blocks
    i = searchsortedlast(bs, slot; by = b -> b isa _ArrayBlock ? b.base : b)
    (i >= 1 && slot < bs[i].base + bs[i].len) || return nothing
    return bs[i]
end

function _range_lane_axis(spec::_LaneSpec, cs)
    C = _range_lane_count(spec)
    C <= 1 && return 0
    cs isa _CellSet || return 0
    (isempty(cs.strides) || !isempty(cs.outs) || any(isempty, cs.ranges)) && return 0
    L = spec.percall[end]::StateLayout
    slot0 = cs.base
    for d in eachindex(cs.strides)
        slot0 += first(cs.ranges[d]) * cs.strides[d]
    end
    b = _lane_block_at(L, slot0)
    b === nothing && return 0
    sh = _lane_array_shape(spec, b.name)
    (sh === nothing || length(sh) != length(b.lo)) && return 0
    fd = findfirst(s -> s in spec.sets, sh)
    fd === nothing && return 0
    # The box's first cell in the block's coordinates, and each axis that
    # moves as the block axis of its stride: the box is then a box of the
    # block's own grid, and its cells' lanes are that axis's indices.
    x = zeros(Int, length(b.lo))
    r = slot0 - b.base
    for k in reverse(eachindex(b.lo))
        x[k] = b.lo[k] + div(r, b.strides[k])
        r = rem(r, b.strides[k])
    end
    used = falses(length(b.lo))
    axis = 0
    for d in eachindex(cs.strides)
        n = length(cs.ranges[d])
        n == 1 && continue
        k = findfirst(
            kk -> b.strides[kk] == cs.strides[d] && b.hi[kk] > b.lo[kk], eachindex(b.lo)
        )
        (k === nothing || used[k]) && return 0
        used[k] = true
        x[k] + n - 1 <= b.hi[k] || return 0
        k == fd && (axis = d)
    end
    axis == 0 && return 0
    (length(cs.ranges[axis]) == C && x[fd] == 1) || return 0
    return axis
end

function _range_lane_prefix(spec::_LaneSpec, outs::AbstractVector{Int})
    C = _range_lane_count(spec)
    C <= 1 && return 0
    n = length(outs)
    (n == 0 || n % C != 0) && return 0
    q = div(n, C)
    lane = _lane_slot_map(spec)
    @inbounds for c in 1:n
        s = outs[c]
        (1 <= s <= length(lane) && lane[s] == div(c - 1, q) + 1) || return 0
    end
    return q
end

function _range_lane_inner(spec::_LaneSpec, outs::AbstractVector{Int})
    C = _range_lane_count(spec)
    C <= 1 && return false
    n = length(outs)
    (n == 0 || n % C != 0) && return false
    lane = _lane_slot_map(spec)
    @inbounds for c in 1:n
        s = outs[c]
        (1 <= s <= length(lane) && lane[s] == (c - 1) % C + 1) || return false
    end
    return true
end

_lane_box_dim(spec::_LaneSpec, shape::Vector{String}, d::Int) =
    shape[d] in spec.sets ?
    (d == findfirst(s -> s in spec.sets, shape) ? (1:spec.C) : (1:1)) : nothing

# A lane program's state is each call's input, over lanes: it has no initial
# state, so the build evaluates neither the domain's defaults nor its field
# `ic` equations.
_range_initial_state(::_LaneSpec) = false

function _range_state_boxes!(spec::_LaneSpec, avi)
    for (n, (lo, hi)) in collect(avi)
        sh = get(spec.shapes, n, nothing)
        sh === nothing && continue
        lo2, hi2 = copy(lo), copy(hi)
        for d in eachindex(sh)
            r = _lane_box_dim(spec, sh, d)
            r === nothing && continue
            lo2[d], hi2[d] = first(r), last(r)
        end
        avi[n] = (lo2, hi2)
    end
    return avi
end

function _range_observed_box(spec::_LaneSpec, name, dims)
    name in spec.laned || return (ones(Int, length(dims)), copy(dims))
    sh = spec.obs_shapes[name]
    lo, hi = ones(Int, length(dims)), copy(dims)
    for d in eachindex(sh)
        r = _lane_box_dim(spec, sh, d)
        r === nothing || (lo[d] = first(r); hi[d] = last(r))
    end
    return (lo, hi)
end

# A lane-rewritten observed's definition runs over the lane box (its lane
# axes narrowed to `1..C` and `1`, `_lane_scope_ranges`), which is what it
# stores (`_range_observed_box`). Its buffer has its declared shape's extents,
# the first lane axis widened to `C` when that set has fewer cells. `nothing`
# (inlined) unless the definition, read as `_materialized_obs_dims` reads one
# (distinct output indices, dense `1..n` ranges), produces exactly the box
# along each lane axis and the declared extent along each other axis.
function _range_observed_dims(spec::_LaneSpec, name, def, shape, index_sets, derived_extents)
    name in spec.laned ||
        return _materialized_obs_dims(def, shape, index_sets, derived_extents)
    declared = _declared_shape_extents(shape, index_sets, derived_extents)
    produced = _materialized_obs_dims(def, nothing, index_sets, derived_extents)
    (declared === nothing || produced === nothing || length(produced) != length(declared)) &&
        return nothing
    sh = spec.obs_shapes[name]
    dims = copy(declared)
    for d in eachindex(dims)
        r = _lane_box_dim(spec, sh, d)
        produced[d] == (r === nothing ? declared[d] : length(r)) || return nothing
        r === nothing || (dims[d] = max(dims[d], last(r)))
    end
    return dims
end

function _range_fill_equations(spec::_LaneSpec, name, def, dims, box)
    eqs = _materialized_fill_equations(name, def, dims)
    name in spec.laned || return eqs
    lo, hi = box
    out = Equation[]
    for eq in eqs
        L = eq.lhs::OpExpr
        args = ((L.expr_body::OpExpr).args[1]::OpExpr).args[2:end]
        rd = Dict{String, Any}(String(k) => r for (k, r) in L.ranges)
        for (d, a) in enumerate(args)
            a isa VarExpr && haskey(rd, (a::VarExpr).name) &&
                (rd[(a::VarExpr).name] = Any[lo[d], hi[d]])
        end
        push!(out, Equation(reconstruct(L; ranges = rd), eq.rhs))
    end
    return out
end

# The lane rewrite of one scope. `lanevars` maps each loop variable bound to a
# lane set to that set; `first` is the variable carrying the lane index;
# `ranges` holds the document range of every loop variable in scope (the
# innermost binder's), which an array `faq` read at that variable is checked
# against. `guarded` marks a lazy operand and its descendants. `within` holds,
# per lane set, the cells at which the scope is evaluated when a region of a
# makearray narrows them (`_lane_membership_read`).
struct _LaneScope
    lanevars::Dict{String, String}
    first::String
    columns::Dict{String, UnitRange{Int}}
    ranges::Dict{String, Any}
    guarded::Bool
    within::Dict{String, UnitRange{Int}}
end

_LaneScope(lanevars, first, columns, ranges, guarded = false) =
    _LaneScope(lanevars, first, columns, ranges, guarded, Dict{String, UnitRange{Int}}())

# The scope `sc` in a lazy operand.
_lane_guarded(sc::_LaneScope) = _LaneScope(sc.lanevars, sc.first, sc.columns, sc.ranges, true, sc.within)

# The cells along lane set `set` at which the scope `sc` is evaluated.
_lane_cells(spec::_LaneSpec, sc::_LaneScope, set::String) = get(sc.within, set, 1:spec.ext[set])

function _lane_value(spec::_LaneSpec, sc::_LaneScope, set::String)
    return OpExpr("index", ASTExpr[VarExpr("__lane_" * set), VarExpr(sc.first)])
end

# The lane array the name `n` stands for where it is read: a lane array of the
# program in the equations, or the one a template parameter is bound to in a
# body (`_lane_call`). `nothing` for a loop variable in scope, or anything else.
# Nor for a 0-d observed of `t` computed per lane (`spec.promoted`): the document
# reads it as the scalar it declares, a template binding included, so the lane
# rewrite reads it at the lane index and never passes it as an array.
function _lane_array_root(spec::_LaneSpec, n::String, sc::_LaneScope)
    (haskey(sc.lanevars, n) || haskey(sc.ranges, n) || n in spec.promoted) && return nothing
    fr = spec.frame
    fr === nothing && return n in spec.laned ? n : nothing
    b = get(fr.params, n, nothing)
    return (b !== nothing && b[1] === :array) ? b[2] : nothing
end

# The lane set along which the subscript `s` is the lane's own cell: a loop
# variable bound to it, or a template parameter bound to one at the call.
function _lane_own_set(spec::_LaneSpec, s, sc::_LaneScope)
    s isa VarExpr || return nothing
    n = (s::VarExpr).name
    set = get(sc.lanevars, n, nothing)
    set === nothing || return set
    (haskey(sc.ranges, n) || spec.frame === nothing) && return nothing
    b = get(spec.frame.params, n, nothing)
    return (b !== nothing && b[1] === :cell) ? b[2] : nothing
end

const _LANE_TPL = "\0lane\0"

# A bare lane coordinate ranges from 1 to its set's extent. Every axis must
# be covered before a hoisted read can run outside the caller's guard.
function _lane_full_axis_read(spec::_LaneSpec, ctx, e::ASTExpr, sc::_LaneScope)
    e isa OpExpr && e.op == "index" && !isempty(e.args) || return false
    target = first(e.args)
    target isa VarExpr || return false
    arr = get(ctx.arrays, target.name, nothing)
    arr === nothing && return false
    length(e.args) == ndims(arr) + 1 || return false
    for d in 1:ndims(arr)
        sub = e.args[d + 1]
        sub isa VarExpr || return false
        set = get(sc.lanevars, sub.name, nothing)
        set === nothing && return false
        spec.ext[set] <= size(arr, d) || return false
    end
    return true
end

function _lane_index_param(tt::_TplTable)
    return _tpl_memo(
        tt, nothing, :lane_index_param, () -> begin
            used = Set{String}()
            for raw in values(tt.reg)
                decl = _TemplateDecl(raw)
                union!(used, decl.params)
                _used_names!(used, expression_from_json(decl.body))
            end
            name = "__lane_index"
            while name in used
                name *= "_"
            end
            name
        end
    )
end

# The template reference `o` in the lane scope, read through its body, never
# expanded (esm-spec §9.6.4): a binding that is a lane array passed whole stays
# (the call passes the array's lane box); every other binding is rewritten at
# the call site, which computes its value per lane. When the body reads a lane
# array parameter, it reads it at the lane, so the reference is pointed at a
# LANE INSTANCE of its template (`<name>\0lane\0<key>`), registered in the
# build's registry as a seam instance is: the body rewritten, with the lane
# index a fresh parameter bound to the caller's.
function _lane_call(spec::_LaneSpec, ctx, o::OpExpr, sc::_LaneScope, rule::String)
    tt = _build_templates()
    tt === nothing && throw(_no_call_table(o.name))
    name = String(o.name)
    def = _tpl_def(tt, name)
    def.closed === nothing && _lane_refuse(
        rule, "template '$name' has a parameter in a structural position; the lane " *
            "rewrite makes no lane instance of it"
    )
    decl = _TemplateDecl(tt.reg[name])
    newb = o.bindings === nothing ? Dict{String, ASTExpr}() : copy(o.bindings)
    fr = _LaneFrame(Dict{String, _LaneBinding}())
    # Keep potentially failing reads and subscripts under the caller's guard,
    # with the lane's global indices.
    callctx = sc.guarded && _call_has_lanes(o) ? merge(ctx, (; pregather = false)) : ctx
    for p in decl.params
        b = get(newb, p, nothing)
        b === nothing && continue
        root = b isa VarExpr ? _lane_array_root(spec, (b::VarExpr).name, sc) : nothing
        if root !== nothing
            fr.params[p] = (:array, root)
        else
            set = _lane_own_set(spec, b, sc)
            newb[p] = _lane_rewrite(spec, callctx, b, sc, rule)
            fr.params[p] = set === nothing ? (:value, nothing) : (:cell, set)
        end
    end
    # The reads the caller makes for the body (`"\0lane\0k"`, call.jl
    # `_tpl_with_lanes`) are the caller's expressions, so they are rewritten at
    # the call site like any: a read along a lane set at the lane's cell.
    for p in collect(keys(newb))
        startswith(p, _TPL_LANE) || continue
        b = newb[p]
        bctx = sc.guarded && ctx.pregather && _lane_full_axis_read(spec, ctx, b, sc) ?
            ctx : callctx
        newb[p] = _lane_rewrite(spec, bctx, b, sc, rule)
    end
    # Only the array and cell bindings affect the body rewrite. Ordinary
    # binding values still belong to each individual call site.
    key = (name, Tuple(get(fr.params, p, nothing) for p in decl.params))
    cache = _tpl_memo(
        tt, nothing, :lane_references,
        () -> Dict{Tuple{String, Tuple}, Tuple{String, Union{Nothing, String}}}()
    )
    sname, index_param = get!(cache, key) do
        _lane_rewrite_definition(spec, ctx, tt, name, decl, fr, rule)
    end
    index_param === nothing || (newb[index_param] = VarExpr(sc.first))
    return reconstruct(o; name = sname, bindings = newb)
end

function _lane_rewrite_definition(spec, ctx, tt, name, decl, fr, rule)
    body = expression_from_json(decl.body)
    index_param = _lane_index_param(tt)
    bsc = _LaneScope(
        Dict{String, String}(), index_param, Dict{String, UnitRange{Int}}(),
        Dict{String, Any}()
    )
    saved = spec.frame
    spec.frame = fr
    nb = try
        _lane_rewrite(spec, ctx, body, bsc, rule)
    finally
        spec.frame = saved
    end
    raw = serialize_expression(nb)
    _stable_json(raw) == _stable_json(serialize_expression(body)) && return (name, nothing)
    params = copy(decl.params)
    uses_index = index_param in free_variables(nb)
    uses_index && push!(params, index_param)
    nd = OrderedDict{String, Any}()
    for (k, v) in pairs(tt.reg[name])
        nd[string(k)] = v
    end
    nd["params"] = params
    nd["body"] = raw
    sname = string(name, _LANE_TPL, bytes2hex(SHA.sha1(_stable_json(nd))))
    haskey(tt.reg, sname) || _tpl_reg_add!(tt, sname, nd)
    return (sname, uses_index ? index_param : nothing)
end

function _lane_rewrite(spec::_LaneSpec, ctx, e::ASTExpr, sc::_LaneScope, rule::String)
    if e isa VarExpr
        n = (e::VarExpr).name
        haskey(sc.lanevars, n) && return _lane_value(spec, sc, sc.lanevars[n])
        if spec.frame !== nothing && !haskey(sc.ranges, n)
            # In a template body every name is a parameter (the call's
            # value, rewritten there) or one the body binds.
            b = get(spec.frame.params, n, nothing)
            if b !== nothing && b[1] === :array
                _lane_needs_whole!(spec, b[2]) && return e
                _lane_refuse(
                    rule, "it reads the whole array '$(b[2])' through the template parameter '$n'"
                )
            end
            b === nothing && n in spec.laned &&
                _lane_refuse(rule, "a template body reads the lane array '$n' by name")
            return e
        end
        # U19: the time is the lane's own, and so is a 0-d observed of it.
        n == "t" && spec.tbuf !== nothing &&
            return OpExpr("index", ASTExpr[VarExpr("__lane_t"), VarExpr(sc.first)])
        if !isempty(spec.inputs)
            k = findfirst(==(n), spec.inputs)
            k === nothing ||
                return OpExpr("index", ASTExpr[VarExpr(_lane_input_name(k)), VarExpr(sc.first)])
        end
        n in spec.promoted && return _lane_scalar_read(spec, n, sc)
        n in spec.laned && !_lane_needs_whole!(spec, n) &&
            _lane_refuse(rule, "it reads the whole array '$n'")
        return e
    end
    e isa OpExpr || return e
    o = e::OpExpr
    if o.op == "index" && !isempty(o.args)
        return _lane_rewrite_index(spec, ctx, o, sc, rule)
    end
    _tpl_is_call(o) && return _lane_call(spec, ctx, o, sc, rule)
    lazy_from = _op_lazy_from(o.op)
    if lazy_from > 0 && !sc.guarded
        guarded = _lane_guarded(sc)
        return reconstruct(
            o; args = ASTExpr[
                _lane_rewrite(spec, ctx, a, i < lazy_from ? sc : guarded, rule)
                    for (i, a) in enumerate(o.args)
            ]
        )
    end
    if _is_faq_op(o.op) && o.ranges !== nothing
        for k in keys(o.ranges)
            haskey(sc.lanevars, String(k)) && _lane_refuse(
                rule,
                "an aggregate rebinds the lane index '$k'"
            )
        end
        # The node's bound indices are in scope in the fields that see them.
        # `args` and the range bounds keep the outer scope; every other
        # expression field (`expr`, `filter`, `key`, …) is rewritten in the
        # node's scope, so no field is skipped that the in-place program
        # rewrites through `map_children`. In a fragment they also become
        # columns of a lane gather.
        _lane_chosen_terms(o, sc) && isempty(_output_idx_strings(o)) &&
            return _lane_span_sum(spec, ctx, o, String[], sc, rule, false)
        columns = sc.columns
        if spec.fragment
            columns = copy(sc.columns)
            _lane_column_ranges!(columns, spec, o.ranges)
        end
        ranges = copy(sc.ranges)
        for (k, r) in o.ranges
            ranges[String(k)] = r
        end
        body = _LaneScope(sc.lanevars, sc.first, columns, ranges, sc.guarded, sc.within)
        # An `args` list of operand names (esm-spec §4.3.1) carries no
        # meaning of its own (`_lane_faq_fields_ok`): it is kept as written,
        # not read as a whole-array reference. A template's operand passed
        # whole (`bracket_index_in_row`'s `axis`) is read by the body at the
        # lane's cell.
        names = !isempty(o.args) && all(a -> a isa VarExpr, o.args)
        r = _map_children_scoped(
            x -> _lane_rewrite(spec, ctx, x, sc, rule),
            x -> _lane_rewrite(spec, ctx, x, body, rule),
            names ? reconstruct(o; args = ASTExpr[]) : o, (:args, :ranges)
        )
        return names ? reconstruct(r; args = o.args) : r
    end
    return map_children(x -> _lane_rewrite(spec, ctx, x, sc, rule), o)
end

# `map_children` with two rewrites: `outer` for the fields named in
# `outer_fields`, `inner` for every other expression field of the node. The
# field walk is the one `map_children` runs, so a new expression field of
# `OpExpr` is never dropped.
function _map_children_scoped(outer::F, inner::G, o::OpExpr, outer_fields) where {F, G}
    kw = map(_MAPPED_FIELDS) do fld
        f = fld in outer_fields ? outer : inner
        mapper = getfield(@__MODULE__, getfield(_MAP_CHILD_FN, OPEXPR_FIELD_TABLE[fld].kind))
        fld => mapper(f, getfield(o, fld))
    end
    return reconstruct(o; kw...)
end

function _lane_rewrite_index(spec::_LaneSpec, ctx, o::OpExpr, sc::_LaneScope, rule::String)
    target = o.args[1]
    subs = ASTExpr[a for a in o.args[2:end]]
    root = target isa VarExpr ? _lane_array_root(spec, (target::VarExpr).name, sc) : nothing
    if root !== nothing
        n = (target::VarExpr).name
        sh = haskey(spec.shapes, root) ? spec.shapes[root] : spec.obs_shapes[root]
        length(sh) == length(subs) || return o
        # A lane array holds lane `l` at `l` on its first lane-set axis and at
        # 1 on its other lane-set axes (`_lane_box_dim`), whichever of the
        # scope's loop variables reads that axis: a read aligned by index-set
        # name (esm-spec §4.3.4), whose lane-set axes come in another order
        # than the scope's, still reads the lane's own cell.
        lane_axis = findfirst(s -> s in spec.sets, sh)
        new = ASTExpr[target]
        for d in eachindex(subs)
            s = subs[d]
            if sh[d] in spec.sets
                # Along a lane set of one cell, that cell is every lane's
                # own: a read at it is local too.
                ok = _lane_own_set(spec, s, sc) == sh[d] ||
                    (get(spec.ext, sh[d], -1) == 1 && _lane_int(s) == 1)
                ok || _lane_needs_whole!(spec, root) || _lane_refuse(
                    rule, "it reads '$n' at `$(s)` " *
                        "along the lane set '$(sh[d])', which leaves the " *
                        (spec.kind === :cells ? "cell" : "column")
                )
                push!(new, d == lane_axis ? VarExpr(sc.first) : IntExpr(1))
            else
                push!(new, _lane_rewrite(spec, ctx, s, sc, rule))
            end
        end
        return reconstruct(o; args = new)
    end
    if spec.frame === nothing && target isa VarExpr &&
            haskey(ctx.arrays, (target::VarExpr).name) && ctx.pregather
        n = (target::VarExpr).name
        refs = Set{String}()
        for s in subs
            _referenced_var_names(s, refs)
        end
        lane = [r for r in refs if haskey(sc.lanevars, r)]
        # Every subscript input must be const: a pre-gather reads it from the
        # build's data, not from a call's parameters or forcing set.
        other = [
            r for r in refs if !haskey(sc.lanevars, r) &&
                (haskey(sc.columns, r) || !(haskey(ctx.arrays, r) && !(r in ctx.livein)))
        ]
        if !isempty(lane) && all(r -> haskey(sc.columns, r), other) &&
                (!sc.guarded || _lane_subscripts_total(spec, ctx, sc, subs, lane, other)) &&
                (spec.fragment || _lane_read_in_range(spec, ctx, sc, ctx.arrays[n], subs))
            sort!(lane; by = r -> (findfirst(==(sc.lanevars[r]), spec.sets), r))
            columns = [r => sc.columns[r] for r in sort!(other)]
            k = length(spec.gathers) + 1
            shape = (spec.C, length.(last.(columns))...)
            buf = zeros(prod(shape))
            push!(
                spec.gathers, _LaneGather(
                    buf, ctx.arrays[n], collect(Int, size(ctx.arrays[n])), n, subs,
                    [r => findfirst(==(sc.lanevars[r]), spec.sets) for r in lane], ctx.arrays,
                    columns
                )
            )
            ctx.live["__lane_in_$k"] = isempty(columns) ? buf : reshape(buf, shape)
            idx = ASTExpr[VarExpr("__lane_in_$k"), VarExpr(sc.first)]
            for (r, range) in columns
                sub = VarExpr(r)
                shift = first(range) - 1
                push!(idx, shift == 0 ? sub : OpExpr("-", ASTExpr[sub, IntExpr(shift)]))
            end
            return OpExpr("index", idx)
        end
    end
    if _index_target_kind(target) === _IT_ELEMENTWISE
        cell = _lane_index_elementwise(spec, ctx, o, subs, sc, rule)
        cell === nothing || return cell
    end
    if _index_target_kind(target) === _IT_MAKEARRAY
        # An empty region holds no lane's element and its value is never read
        # (esm-spec §4.3.2), so the lane read leaves it out.
        ma = _makearray_without_empty(target::OpExpr)
        # A region that covers only part of a lane set along the axis a lane
        # subscript runs on (a coefficient that exists only at the surface,
        # region 1..1 along `lev`): which region holds a lane's element
        # depends on the lane's cell, so the read looks the region up
        # (`_lane_membership_read`).
        partial = any(ma.regions) do region
            any(eachindex(region)) do d
                s = subs[d]
                set = s isa VarExpr ? get(sc.lanevars, (s::VarExpr).name, nothing) : nothing
                set === nothing && return false
                lo = _region_int(ctx.need, region[d][1])
                hi = _region_int(ctx.need, region[d][2])
                !(lo == 1 && hi == get(spec.ext, set, -1))
            end
        end
        partial && return _lane_membership_read(spec, ctx, ma, subs, sc, rule)
        regions = Vector{Vector{Any}}[]
        bounds = Vector{Union{Nothing, Tuple{Int, Int}}}[]
        for region in ma.regions
            push!(
                bounds, Union{Nothing, Tuple{Int, Int}}[
                    _lane_bounds(_region_int(ctx.need, r[1]), _region_int(ctx.need, r[2]))
                        for r in region
                ]
            )
            nr = Vector{Any}[]
            for d in eachindex(region)
                s = subs[d]
                set = s isa VarExpr ? get(sc.lanevars, (s::VarExpr).name, nothing) : nothing
                if set === nothing
                    push!(nr, region[d])
                    continue
                end
                lo = _region_int(ctx.need, region[d][1])
                hi = _region_int(ctx.need, region[d][2])
                (lo == 1 && hi == get(spec.ext, set, -1)) || _lane_refuse(
                    rule,
                    "a region boundary along the lane set '$set' depends on the cell"
                )
                r = (s::VarExpr).name == sc.first ? (1:spec.C) : (1:1)
                push!(nr, Any[first(r), last(r)])
            end
            push!(regions, nr)
        end
        # A value that is an array `faq` exactly over its region (the
        # planner's Jacobian documents write one per band field) is read at
        # the subscripts, so it is the `faq`'s body there: the whole-domain
        # build reads a region value at the absolute subscripts
        # (`_resolve_index_of_makearray`), so the value's axes must be the
        # region's own.
        vals = ASTExpr[
            (v isa OpExpr && _is_faq_op((v::OpExpr).op) && _lane_array_faq(v::OpExpr)) ?
                _lane_faq_read(spec, ctx, v::OpExpr, subs, sc, rule, bounds[r]) :
                _lane_rewrite(spec, ctx, v, sc, rule) for (r, v) in enumerate(ma.values)
        ]
        newsubs = ASTExpr[
            (s isa VarExpr && haskey(sc.lanevars, (s::VarExpr).name)) ? s :
                _lane_rewrite(spec, ctx, s, sc, rule) for s in subs
        ]
        return reconstruct(
            o; args = ASTExpr[
                reconstruct(ma; regions = regions, values = vals),
                newsubs...,
            ]
        )
    end
    if target isa OpExpr && _is_faq_op((target::OpExpr).op) && _lane_array_faq(target::OpExpr)
        return _lane_faq_read(spec, ctx, target::OpExpr, subs, sc, rule)
    end
    if target isa OpExpr && _is_array_producer(target)
        _lane_refuse(rule, "an array producer is indexed inside the lane scope")
    end
    return reconstruct(o; args = ASTExpr[_lane_rewrite(spec, ctx, a, sc, rule) for a in o.args])
end

# Whether the subscripts `subs` have a value at every cell. A pre-gather reads
# its source at each lane's cell before the program runs, whichever branch the
# program then takes there, so a guarded read is pre-gathered only when no
# subscript can throw (a quotient by zero, a lookup outside its table) at a
# cell the guard skips. Otherwise it stays under its guard, at the lane's
# global indices. `lane` and `other` are the loop variables they read.
function _lane_subscripts_total(spec::_LaneSpec, ctx, sc::_LaneScope, subs, lane, other)
    vars = String[lane; other]
    index = Dict{String, Int}(v => 1 for v in vars)
    rest = ASTExpr[
        e for e in subs
            if _lane_affine(e, index, spec.params) === nothing && !_lane_region_subscript(e, index, spec.params)
    ]
    isempty(rest) && return true
    iters = UnitRange{Int}[haskey(sc.lanevars, v) ? (1:spec.ext[sc.lanevars[v]]) : sc.columns[v] for v in vars]
    prod(big.(length.(iters)); init = big(1)) <= _LANE_SUBSCRIPT_TABLE_MAX[] || return false
    env = copy(spec.params)
    for at in Iterators.product(iters...)
        for (v, i) in zip(vars, at)
            env[v] = i
        end
        try
            foreach(e -> _eval_const_int(e, env, ctx.arrays), rest)
        catch err
            _is_resource_error(err) && rethrow()
            return false
        end
    end
    return true
end

# Whether `e` has a value at every cell by its form alone: integer arithmetic
# that cannot throw over the loop variables `vars`, literals, build-time integer
# parameters and the tables of a region lookup (`_lane_membership_read`), which
# cover every cell that reads them.
function _lane_region_subscript(e::ASTExpr, vars, params)
    e isa IntExpr && return true
    e isa VarExpr && return haskey(vars, e.name) || haskey(params, e.name)
    e isa OpExpr || return false
    total(a) = _lane_region_subscript(a, vars, params)
    if e.op == "index"
        base = e.args[1]
        return base isa VarExpr && startswith(base.name, _LANE_REGION) && all(total, @view e.args[2:end])
    end
    return e.op in ("+", "-", "*", "neg", "min", "max") && !_tpl_is_call(e) && all(total, e.args)
end

# Whether the read of `src` at `subs` stays inside `src` at every cell the scope
# is evaluated at. A pre-gather has no way to raise for the lanes that take the
# read alone, so a program in place pre-gathers only such a read; any other
# stays a read at the lane's global indices, which raises where it is taken and
# out of range, as over the whole domain. (A fragment cannot raise: its read out
# of range is 0.0, as in every XLA program.)
#
# The bounds of a subscript's form settle most reads. Otherwise its values are
# enumerated, up to `_LANE_SUBSCRIPT_TABLE_MAX` of them. A cell where a
# subscript throws is no obstacle: the pre-gather raises that error.
function _lane_read_in_range(spec::_LaneSpec, ctx, sc::_LaneScope, src, subs)
    length(subs) == ndims(src) || return true
    for (d, e) in enumerate(subs)
        n = size(src, d)
        n >= 1 && _const_dim_boundary(src, d) in (:periodic, :clamp) && continue
        vars = [v for v in _referenced_var_names(e) if haskey(sc.lanevars, v)]
        cells = Dict{String, UnitRange{Int}}(v => _lane_cells(spec, sc, sc.lanevars[v]) for v in vars)
        b = _lane_subscript_bounds(e, cells, spec.params, ctx.arrays)
        b !== nothing && 1 <= b[1] && b[2] <= n && continue
        iters = [cells[v] for v in vars]
        prod(big.(length.(iters)); init = big(1)) <= _LANE_SUBSCRIPT_TABLE_MAX[] || return false
        env = copy(spec.params)
        for at in Iterators.product(iters...)
            for (v, i) in zip(vars, at)
                env[v] = i
            end
            i = try
                _eval_const_int(e, env, ctx.arrays)::Int
            catch err
                _is_resource_error(err) && rethrow()
                continue
            end
            1 <= i <= n || return false
        end
    end
    return true
end

# Integers `(lo, hi)` that bound the subscript `e` with each loop variable `v`
# in `cells[v]`, or `nothing` when its form gives none.
function _lane_subscript_bounds(e::ASTExpr, cells, params, arrays)
    c = _lane_int(e)
    c === nothing || return (c, c)
    if e isa VarExpr
        haskey(cells, e.name) && return (first(cells[e.name]), last(cells[e.name]))
        return haskey(params, e.name) ? (params[e.name], params[e.name]) : nothing
    end
    (e isa OpExpr && !_tpl_is_call(e) && !isempty(e.args)) || return nothing
    if e.op == "index"
        # An integer table's own extrema bound any read of it.
        base = e.args[1]
        a = base isa VarExpr ? get(arrays, base.name, nothing) : nothing
        (a isa AbstractArray{<:Real} && !isempty(a)) || return nothing
        lo, hi = extrema(a)
        return isinteger(lo) && isinteger(hi) && max(abs(lo), abs(hi)) < 2^52 ? (Int(lo), Int(hi)) : nothing
    end
    if e.op in ("floor", "ceil") && length(e.args) == 1
        # Rounding keeps an integer, and a quotient by a positive integer in order.
        x = e.args[1]
        x isa OpExpr && x.op == "/" && length(x.args) == 2 && !_tpl_is_call(x) ||
            return _lane_subscript_bounds(x, cells, params, arrays)
        k = _lane_int(x.args[2])
        b = _lane_subscript_bounds(x.args[1], cells, params, arrays)
        (b === nothing || k === nothing || k <= 0) && return nothing
        return e.op == "floor" ? fld.(b, k) : cld.(b, k)
    end
    e.op in ("+", "-", "*", "neg", "min", "max") || return nothing
    parts = Tuple{Int, Int}[]
    for a in e.args
        b = _lane_subscript_bounds(a, cells, params, arrays)
        b === nothing && return nothing
        push!(parts, b)
    end
    minus(p) = (-p[2], -p[1])
    e.op == "+" && return (sum(first, parts), sum(last, parts))
    (e.op == "neg" || (e.op == "-" && length(parts) == 1)) && return minus(only(parts))
    e.op == "-" && return (parts[1][1] - sum(last, parts[2:end]), parts[1][2] - sum(first, parts[2:end]))
    e.op == "min" && return (minimum(first, parts), minimum(last, parts))
    e.op == "max" && return (maximum(first, parts), maximum(last, parts))
    return foldl(parts) do p, q
        extrema((p[1] * q[1], p[1] * q[2], p[2] * q[1], p[2] * q[2]))
    end
end

# Rewrite a folded elementwise observation once per operand identity in
# this index and lane scope, so shared operands also share any pre-gather.
function _lane_index_elementwise(spec, ctx, o, subs, sc, rule)
    target = o.args[1]::OpExpr
    # Positional broadcasting needs the whole-domain resolver's extents.
    # Keep the index in that case and rewrite its subscripts to global
    # coordinates. A bare lane-local array still triggers the usual refusal.
    positional = _mentions_anonymous_array(target, IdDict{OpExpr, Bool}())
    function leaf(n)
        _lane_array_root(spec, n, sc) !== nothing && return true
        (haskey(sc.lanevars, n) || haskey(sc.ranges, n) || spec.frame !== nothing) && return false
        if haskey(ctx.arrays, n)
            _is_scalar_const_field(ctx.arrays[n]) || return true
            n in ctx.livein || return false
            # A one-cell live buffer can still back a declared array.
            v = get(ctx.variables, n, nothing)
            return v === nothing || _is_array_shape(v.shape)
        end
        return n in spec.whole
    end
    classified = IdDict{OpExpr, Bool}()
    arrayish(a) = _index_pushdown_arrayish(a, leaf, classified)
    positional || _anyof(arrayish, target.args) || return nothing
    rewrite(a, scope) = _lane_rewrite(spec, ctx, a, scope, rule)
    guarded = _lane_guarded(sc)
    rewritten = IdDict{ASTExpr, ASTExpr}()
    rewritten_guarded = IdDict{ASTExpr, ASTExpr}()
    function read(a, scope)
        return get!(scope.guarded ? rewritten_guarded : rewritten, a) do
            if _index_target_kind(a) === _IT_ELEMENTWISE
                op = a::OpExpr
                node = _map_children_scoped(
                    identity, positional ? x -> read(x, scope) : x -> rewrite(x, scope),
                    op, (:args,)
                )
                lazy_from = _op_lazy_from(op.op)
                return reconstruct(
                    node; args = ASTExpr[
                        read(arg, lazy_from > 0 && i >= lazy_from ? guarded : scope)
                            for (i, arg) in enumerate(op.args)
                    ]
                )
            end
            expr = !positional && arrayish(a) ? OpExpr("index", ASTExpr[a, subs...]) : a
            return rewrite(expr, scope)
        end
    end
    cell = read(target, sc)
    return positional ? reconstruct(o; args = ASTExpr[cell, (rewrite(s, sc) for s in subs)...]) : cell
end

_lane_array_faq(o::OpExpr) = o.output_idx !== nothing && !isempty(o.output_idx) &&
    o.expr_body !== nothing && o.ranges !== nothing

_lane_bounds(lo::Int, hi::Int) = (lo, hi)
_lane_bounds(lo, hi) = nothing

_lane_int(x::Integer) = Int(x)
_lane_int(x::IntExpr) = Int(x.value)
_lane_int(x) = nothing

# A range as its integer bounds `(lo, hi)`: a whole index set (`from` with no
# `of`) or a constant interval; `nothing` for any other range.
function _lane_range_bounds(spec::_LaneSpec, r)
    set = _lane_range_set(r)
    set === nothing || return haskey(spec.ext, set) ? (1, spec.ext[set]) : nothing
    if r isa AbstractVector && length(r) == 2
        return _lane_bounds(_lane_int(r[1]), _lane_int(r[2]))
    end
    return nothing
end

# The index set a `from` range runs over whole (no `of`), or `nothing`. A
# wire-form range that spells `of`, even as an empty list, is not a whole set,
# as in the Rust binding (`RangeSpec::IndexSetRef { of: None }`); a parsed
# `IndexSetRef` stores an absent `of` as an empty list.
function _lane_range_set(r)
    if r isa IndexSetRef
        return isempty(r.of) ? r.from : nothing
    elseif r isa AbstractDict && haskey(r, "from")
        haskey(r, "of") && return nothing
        return String(r["from"])
    end
    return nothing
end

# Whether a lane may read the array `faq` `F` by its body alone: no `key`,
# `join` or `distinct` (those are scoped to the node and name its output
# indices), and an `args` list, if any, that names only operand arrays —
# variables, none of them an index the node binds. Such a list is the arrays
# the body reads (esm-spec §4.3.1) and changes nothing. One rule for every
# array `faq` a lane reads: a whole-array right-hand side, an observed defined
# whole, and a `makearray` region value.
function _lane_faq_fields_ok(F::OpExpr)
    bound(n) = (F.ranges !== nothing && haskey(F.ranges, n)) ||
        (F.output_idx !== nothing && n in _output_idx_strings(F))
    return F.key === nothing && (F.join === nothing || isempty(F.join)) &&
        F.distinct !== true && all(a -> a isa VarExpr && !bound(a.name), F.args)
end

const _LANE_FAQ_FIELDS_REFUSAL = "carries `key`, `join`, `distinct`, or `args` that are not " *
    "only the names of its operand arrays"

# The axes of a rank-`n` read that the array `faq` `F` names an output index
# for, and those indices; `(nothing, …)` when `F` does not have that rank. An
# axis written as a literal has one cell and binds nothing. A region value
# (`region` holds its region's integer bounds) has its region's shape, or that
# shape with the region's axes of one cell left out (esm-spec §4.3.2): the
# makearray picks the value only inside its region, so a left-out axis is read
# at its one cell and the value is read at the other subscripts.
function _lane_faq_axes(F::OpExpr, n::Int, region = nothing)
    slots = _faq_subscript_slots(F, n)
    outs = _output_idx_strings(F)
    dims = if length(slots) == n
        [d for d in 1:n if slots[d] isa AbstractString]
    elseif region !== nothing
        [d for d in 1:n if !(region[d] !== nothing && region[d][1] == region[d][2])]
    else
        Int[]
    end
    return (length(slots) == n || region !== nothing) && length(dims) == length(outs) ?
        (dims, outs) : (nothing, outs)
end

# `index(faq{output_idx o, ranges, body}, s…)`: the array `faq` read at the
# subscripts `s`, each a loop variable. That is the body with each `o_d`
# renamed `s_d` (capture-avoiding); any other range of the `faq` (a
# contraction) stays a scalar `faq` over it. The planner's whole-array
# right-hand sides `D(x) = faq{…}`, lowered to an indexed `faq`, and its
# Jacobian documents' `makearray` values arrive here.
#
# Each output axis must run over exactly what reads it, as the whole-domain
# build reads the `faq` at the absolute subscript: along a lane set, the whole
# set (`from` it with no `of`, or `[1, extent]`); as a `makearray` region value
# (`region` holds that region's integer bounds), the region's bounds; otherwise
# the range the subscript runs over in the enclosing scope.
function _lane_faq_read(
        spec::_LaneSpec, ctx, F::OpExpr, subs, sc::_LaneScope, rule::String,
        region = nothing
    )
    dims, outs = _lane_faq_axes(F, length(subs), region)
    dims === nothing && _lane_refuse(
        rule, region === nothing ? "an array faq is read at the wrong rank" :
            "a makearray region value does not fit its region"
    )
    subs = subs[dims]
    region === nothing || (region = region[dims])
    gates = F.join_gates
    _lane_faq_fields_ok(gates === nothing ? F : reconstruct(F; join = nothing)) ||
        _lane_refuse(rule, "an array faq read inside the lane scope " * _LANE_FAQ_FIELDS_REFUSAL)
    renames = Dict{String, ASTExpr}()
    names = Set{String}()
    for (d, (o, s)) in enumerate(zip(outs, subs))
        r = get(F.ranges, o, nothing)
        r === nothing && _lane_refuse(rule, "an array faq's output index '$o' has no range")
        # An integer literal reads that element of an output axis that runs
        # from 1 (the build inlines an elementwise observed read at a fixed
        # element, `index(faq{…}, k, 2)`): the body with the index bound to it.
        c = region === nothing ? _lane_int(s) : nothing
        if c !== nothing
            rb = _lane_range_bounds(spec, r)
            (rb !== nothing && rb[1] == 1 && 1 <= c <= rb[2]) || _lane_refuse(
                rule, "an array faq is read at the element $c outside its axis '$o'"
            )
            renames[o] = IntExpr(c)
            continue
        end
        s isa VarExpr || _lane_refuse(rule, "an array faq is read at a computed subscript")
        sn = (s::VarExpr).name
        set = get(sc.lanevars, sn, nothing)
        rb = _lane_range_bounds(spec, r)
        # Along a lane set: that set by name, or the interval over it.
        lane_ok = set !== nothing && (
            _lane_range_set(r) === nothing ? rb == (1, get(spec.ext, set, -1)) :
                _lane_range_set(r) == set
        )
        fits = if region !== nothing
            rb !== nothing && region[d] == rb && (set === nothing || lane_ok)
        elseif set !== nothing
            lane_ok
        else
            sr = get(sc.ranges, sn, nothing)
            # Read by position, as Rust does: the subscript's range starts at 1.
            rb !== nothing && sr !== nothing && _lane_range_bounds(spec, sr) == rb && rb[1] == 1
        end
        fits || _lane_refuse(
            rule, "an array faq's axis '$o' does not run over the whole of what reads it"
        )
        sn == o || (renames[o] = s)
        push!(names, sn)
    end
    contracted = Dict{String, Any}(String(k) => v for (k, v) in F.ranges if !(String(k) in outs))
    any(k -> k in names, keys(contracted)) &&
        _lane_refuse(rule, "an array faq's contraction rebinds a subscript")
    if isempty(contracted)
        if gates !== nothing
            _, zerobar = _aggregate_oplus_identity(F.semiring, F.reduce)
            return _lane_pointwise_join(spec, ctx, F, zerobar, sc, rule; renames)
        elseif F.filter === nothing
            return _lane_rewrite(spec, ctx, _lane_rename(F.expr_body, renames, rule), sc, rule)
        end
    end
    # The filter identifies a reverse window while the output indices are
    # still bound. Encode its fold order in the range after the scope rewrite.
    reverse_window = F.filter !== nothing && _reverse_window(F.filter, collect(keys(contracted)), outs)
    G = reconstruct(F; output_idx = Any[], ranges = contracted, join = nothing, join_gates = nothing)
    G = _lane_rename(G, renames, rule)
    if gates !== nothing
        # A gate names the output indices it matches on: it is renamed with them.
        side(n) = (e = get(renames, n, nothing); e === nothing ? n : e isa VarExpr ? e.name : "")
        named = [
            _JoinGate(side(g.sym_l), side(g.sym_r), g.codes_l, g.codes_r, g.candidates) for g in gates
        ]
        any(g -> isempty(g.sym_l) || isempty(g.sym_r), named) &&
            _lane_refuse(rule, "a joined array faq is read at a fixed element")
        G = reconstruct(G; join_gates = named)
    end
    _lane_chosen_terms(G, sc) &&
        return _lane_span_sum(spec, ctx, G, String[], sc, rule, reverse_window)
    G = _lane_rewrite(spec, ctx, G, sc, rule)
    reverse_window || return G
    j, r = only((G::OpExpr).ranges)
    bounds = r isa AbstractVector ? r : _lane_range_bounds(spec, r)
    reversed = if bounds !== nothing && length(bounds) == 2
        Any[bounds[2], -1, bounds[1]]
    elseif bounds isa AbstractVector && length(bounds) == 3 && _is_const_int_range(bounds)
        bounds[2] < 0 && return G
        rev = reverse(_expand_int_range(bounds))
        Any[first(rev), step(rev), last(rev)]
    else
        _lane_refuse(rule, "a reverse faq window has a contraction range that cannot be reversed")
    end
    return reconstruct(G; ranges = Dict{String, Any}(j => reversed))
end

# `e` with each output index renamed to its subscript, capture-avoiding: a
# nested binder of an output index's name shadows it (`_sub_preserving`), and
# one that binds a subscript's name where the renamed index is free would
# capture it, which is refused.
function _lane_rename(e::ASTExpr, renames::Dict{String, ASTExpr}, rule::String)
    isempty(renames) && return e
    _lane_check_capture(e, renames, rule)
    return _sub_preserving(e, renames)
end

function _lane_check_capture(e::ASTExpr, renames::Dict{String, ASTExpr}, rule::String)
    e isa OpExpr || return nothing
    o = e::OpExpr
    bound = _bound_symbols(o)
    active = renames
    if !isempty(bound)
        active = Dict{String, ASTExpr}(k => v for (k, v) in renames if !(k in bound))
        isempty(active) && return nothing
        free = nothing
        for (k, v) in active
            vnames = v isa VarExpr ? (String[(v::VarExpr).name]) : collect(free_variables(v))
            caught = findfirst(in(bound), vnames)
            caught === nothing && continue
            free === nothing && (free = free_variables(o))
            k in free && _lane_refuse(
                rule, "a nested aggregate binds '$(vnames[caught])', which an array " *
                    "faq's output index '$k' is renamed to"
            )
        end
    end
    map_children(x -> (_lane_check_capture(x, active, rule); x), o)
    return nothing
end

# The lane rewrite of `faq(D(index(v, …)))` / an observed's `faq` definition:
# the lane loop variables narrowed to the lane index (`1..C`) and `1`.
function _lane_scope_ranges(
        spec::_LaneSpec, outs::Vector{String}, sets::Vector{String},
        ranges, rule
    )
    lanevars = Dict{String, String}()
    first = ""
    newr = Dict{String, Any}(String(k) => r for (k, r) in ranges)
    for (x, s) in zip(outs, sets)
        s in spec.sets || continue
        lanevars[x] = s
        if isempty(first)
            first = x
            newr[x] = Any[1, spec.C]
        else
            newr[x] = Any[1, 1]
        end
    end
    isempty(first) && _lane_refuse(rule, "it carries none of the lane sets")
    columns = Dict{String, UnitRange{Int}}()
    if spec.fragment
        _lane_column_ranges!(columns, spec, ranges)
        for n in keys(lanevars)
            delete!(columns, n)
        end
    end
    scope_ranges = Dict{String, Any}(String(k) => r for (k, r) in ranges)
    return _LaneScope(lanevars, first, columns, scope_ranges), newr
end

# Whether the cell chooses the terms the `faq` `o` folds: a gate of its `join`
# matches on a lane loop variable, or a bound of a range reads one.
function _lane_chosen_terms(o::OpExpr, sc::_LaneScope)
    lane(n) = haskey(sc.lanevars, n)
    o.join_gates !== nothing && any(g -> lane(g.sym_l) || lane(g.sym_r), o.join_gates) &&
        return true
    o.ranges === nothing && return false
    return any(values(o.ranges)) do r
        r isa IndexSetRef ? any(lane, r.of) :
            r isa AbstractVector && any(b -> b isa ASTExpr && _anyof(lane, free_variables(b)), r)
    end
end

_lane_refuse_terms(rule::String, why) =
    _lane_refuse(rule, "the cell chooses the terms of a sum, and " * why)

# The fold of a `faq` whose terms the cell chooses, at a lane's cell: a scalar
# `faq` over a run-time range (`_NK_RAGGED_LOOP`) whose bounds are the cell's.
# `outs` are the node's own output indices (its scope's loop variables) when it
# is the root of an equation, and `reverse` says that its filter is a reverse
# window (`_reverse_window`).
#
# One contracted index with no gate keeps its range: the bounds are rewritten
# like any subscript, so they are read at the lane's cell. Anything else lists
# its terms at build: the table the whole-domain build folds
# (`_array_contraction_table`), over the loop variables the gates and the
# bounds read. The table is const data: per cell, its first and last entries,
# and per entry, the value of each contracted index. The lane reads its cell's
# bounds and folds those entries. Both folds visit the terms the whole-domain
# build visits at the cell, in its order and from its seed, and only those: a
# call's work is that of its own cells' terms, whatever the domain's size.
function _lane_span_sum(
        spec::_LaneSpec, ctx, o::OpExpr, outs::Vector{String}, sc::_LaneScope,
        rule::String, reverse::Bool
    )
    if spec.once
        spec.whole_itself = true
        return o
    end
    spec.fragment && _lane_refuse_terms(
        rule, "an out-of-place fragment has no loop over a run-time range"
    )
    o.key === nothing && o.distinct !== true ||
        _lane_refuse_terms(rule, "the sum carries `key` or `distinct`")
    o.join !== nothing && !isempty(o.join) && o.join_gates === nothing &&
        error("internal error: lanes: a `join` of '$rule' reached the lane rewrite unresolved")
    oplus, zerobar = _aggregate_oplus_identity(o.semiring, o.reduce)
    _is_numeric_reducer(oplus) ||
        _lane_refuse_terms(rule, "the reducer '$oplus' folds no numbers")
    ranges = Dict{String, Vector{Any}}()
    for (k, r) in o.ranges
        b = r isa AbstractVector ? r : _lane_range_bounds(spec, r)
        b === nothing && _lane_refuse_terms(rule, "the range of '$k' is not resolved")
        ranges[String(k)] = collect(Any, b)
    end
    names = _contracted_index_names(ranges, outs)
    if isempty(names) && o.join_gates !== nothing
        return _lane_pointwise_join(spec, ctx, o, zerobar, sc, rule)
    end
    specs = Vector{Any}[ranges[n] for n in names]
    gates = o.join_gates
    body = o.filter === nothing ? o.expr_body :
        OpExpr("ifelse", ASTExpr[o.filter, o.expr_body, NumExpr(zerobar)])
    if gates === nothing && length(names) == 1
        q = only(names)
        r = map(b -> b isa ASTExpr ? _lane_rewrite(spec, ctx, b, sc, rule) : b, only(specs))
        if reverse
            step = length(r) == 3 ? _lane_int(r[2]) : 1
            step === nothing && _lane_refuse_terms(rule, "a range has a computed step")
            # A stepped range read from the top starts at its last element,
            # which is its upper bound only for a unit step.
            step == 1 || step < 0 ||
                _lane_refuse_terms(rule, "a reverse window has the step $step")
            step == 1 && (r = Any[r[end], -1, r[1]])
        end
    else
        q, r, subs = _lane_span_table(spec, ctx, names, specs, gates, oplus, zerobar, sc, rule, reverse)
        body = _lane_rename(body, subs, rule)
        r = map(b -> _lane_rewrite(spec, ctx, b, sc, rule), r)
    end
    inner = copy(sc.ranges)
    inner[q] = r
    # A cell may have no terms, and then its body is never evaluated.
    bsc = _LaneScope(sc.lanevars, sc.first, sc.columns, inner, true, sc.within)
    return OpExpr(
        "faq", ASTExpr[]; output_idx = Any[], semiring = o.semiring, reduce = o.reduce,
        ranges = Dict{String, Any}(q => r), expr_body = _lane_rewrite(spec, ctx, body, bsc, rule)
    )
end

# A pointwise join admits at most one term. The admitted term is returned
# directly, including its sign of zero, and the rejected term is never read.
function _lane_pointwise_join(
        spec::_LaneSpec, ctx, o::OpExpr, zerobar, sc::_LaneScope, rule::String;
        renames = Dict{String, ASTExpr}()
    )
    sides = sort!(collect(Set(s for g in o.join_gates for s in (g.sym_l, g.sym_r))))
    coords = ASTExpr[get(renames, s, VarExpr(s)) for s in sides]
    vars = unique(String[c.name for c in coords if c isa VarExpr])
    iters = [_lane_span_axis(spec, sc, n, rule) for n in vars]
    slots = [c isa VarExpr ? something(findfirst(==(c.name), vars)) : 0 for c in coords]
    binding = Dict{String, Int}()
    admitted = map(Iterators.product(iters...)) do cell
        for (s, c, slot) in zip(sides, coords, slots)
            binding[s] = slot == 0 ? (c::IntExpr).value : cell[slot]
        end
        Float64(_join_admits(o.join_gates, binding))
    end
    identity = NumExpr(zerobar)
    any(isone, admitted) || return identity
    body = o.filter === nothing ? o.expr_body :
        OpExpr("ifelse", ASTExpr[o.filter, o.expr_body, identity])
    body = _lane_rename(body, renames, rule)
    if !all(isone, admitted)
        name = "__span_$(length(ctx.consts) + 1)_admitted"
        ctx.consts[name] = ctx.arrays[name] = admitted
        at = _lane_span_subscripts(vars, iters)
        pred = OpExpr("index", ASTExpr[VarExpr(name), at...])
        body = OpExpr("ifelse", ASTExpr[pred, body, identity])
    end
    return _lane_rewrite(spec, ctx, body, sc, rule)
end

function _lane_span_axis(spec::_LaneSpec, sc::_LaneScope, n, rule)
    haskey(sc.lanevars, n) && return 1:spec.ext[sc.lanevars[n]]
    b = _lane_range_bounds(spec, sc.ranges[n])
    b === nothing &&
        _lane_refuse_terms(rule, "the range of '$n', which they also depend on, is not constant")
    return b[1]:b[2]
end

_lane_span_subscripts(vars, iters) = ASTExpr[
    first(it) == 1 ? VarExpr(v) : OpExpr("-", ASTExpr[VarExpr(v), IntExpr(first(it) - 1)])
        for (v, it) in zip(vars, iters)
]

# The term table of `_lane_span_sum` as const arrays: the entry counter's name,
# its bounds at the cell, and what each contracted index is at an entry.
function _lane_span_table(
        spec::_LaneSpec, ctx, names::Vector{String}, specs, gates, oplus, zerobar,
        sc::_LaneScope, rule::String, reverse::Bool
    )
    used = Set{String}()
    gates === nothing || foreach(g -> push!(used, g.sym_l, g.sym_r), gates)
    for r in specs, b in r
        b isa ASTExpr && _referenced_var_names(b, used)
    end
    # The loop variables that choose the terms, each over its own range.
    vars = String[]
    iters = UnitRange{Int}[]
    for n in sort!(collect(used))
        n in names && continue
        (haskey(sc.lanevars, n) || haskey(sc.ranges, n)) || continue
        push!(vars, n)
        push!(iters, _lane_span_axis(spec, sc, n, rule))
    end
    fold = try
        _array_contraction_table(
            Base.RefValue{Int}[], vars, iters, names, specs,
            Any[_is_const_int_range(r) ? _expand_int_range(r) : nothing for r in specs],
            gates, oplus, zerobar, ctx.consts; reverse
        )
    catch err
        err isa EarthSciASTError || rethrow()
        _lane_refuse_terms(rule, "they are not known at build: " * sprint(showerror, err))
    end
    id = "__span_$(length(ctx.consts) + 1)"
    function data(what, a)
        name = id * what
        ctx.consts[name] = a
        ctx.arrays[name] = a
        return VarExpr(name)
    end
    dims = Tuple(length.(iters))
    at = _lane_span_subscripts(vars, iters)
    seg = fold.seg
    lo = reshape(Float64[seg[c] for c in 1:(length(seg) - 1)], dims)
    hi = reshape(Float64[seg[c + 1] - 1 for c in 1:(length(seg) - 1)], dims)
    bounds = Any[
        OpExpr("index", ASTExpr[data("_lo", lo), at...]),
        OpExpr("index", ASTExpr[data("_hi", hi), at...]),
    ]
    # The last entry's successor keeps an empty table a readable array.
    subs = Dict{String, ASTExpr}(
        n => OpExpr(
            "index", ASTExpr[data("_at$d", push!(Float64.(fold.cols[d]), 0.0)), VarExpr(id)]
        ) for (d, n) in enumerate(names)
    )
    return id, bounds, subs
end

# A lane loop variable of a rewritten equation counts lanes: at run time it is
# the lane's position in the batch, `1..C` (or `1`), never the lane's cell. So
# the rewritten equation may use it only to address storage held by lane: as a
# subscript of a lane array, of a lane buffer or of a `makearray` whose regions
# were narrowed to the lanes, and as the lane index passed to a template's lane
# instance. Anything else that uses it takes the position for the cell, and the
# value it gives depends on which lane a cell happens to be in. The rewrite
# leaves no such use; this check of the finished equation holds it to that.
function _lane_check_positions(spec::_LaneSpec, sc::_LaneScope, rhs::ASTExpr, rule::String)
    tt = _build_templates()
    index_param = tt === nothing ? nothing : _lane_index_param(tt)
    lane(n) = haskey(sc.lanevars, n)
    bare(e) = e isa VarExpr && lane((e::VarExpr).name)
    held(n) = n in spec.laned || startswith(n, "__lane_")
    refuse(why) = _lane_refuse(rule, why * ", which is resolved for a loop position, not for the lane's cell")
    seen = IdDict{OpExpr, Nothing}()
    function walk(e)
        bare(e) && refuse("it uses the lane index '$((e::VarExpr).name)' as a value")
        e isa OpExpr || return nothing
        o = e::OpExpr
        haskey(seen, o) && return nothing
        seen[o] = nothing
        if o.join_gates !== nothing
            for g in o.join_gates, s in (g.sym_l, g.sym_r)
                lane(s) && refuse("a `join` matches on the lane index '$s'")
            end
        elseif o.join !== nothing && !isempty(o.join)
            error("internal error: lanes: a `join` of '$rule' reached the lane rewrite unresolved")
        end
        _is_faq_op(o.op) && (o.key !== nothing || o.distinct === true) &&
            any(lane, _output_idx_strings(o)) &&
            refuse("a `faq` over the lane index carries `key` or `distinct`")
        if o.ranges !== nothing
            for (k, r) in o.ranges
                r isa IndexSetRef && any(lane, r.of) &&
                    refuse("the range of '$k' depends on the lane index")
                r isa AbstractVector && foreach(walk, r)
            end
        end
        if o.op == "index" && !isempty(o.args)
            base = o.args[1]
            by_lane = base isa VarExpr ? held((base::VarExpr).name) :
                _index_target_kind(base) === _IT_MAKEARRAY
            walk(base)
            for s in o.args[2:end]
                (by_lane && bare(s)) || walk(s)
            end
            return nothing
        end
        if _tpl_is_call(o) && o.bindings !== nothing
            for (p, b) in o.bindings
                (p == index_param && bare(b)) || walk(b)
            end
            return nothing
        end
        # A `faq`'s operand names carry no meaning of their own
        # (`_lane_faq_fields_ok`).
        names = _is_faq_op(o.op) && all(a -> a isa VarExpr, o.args)
        foreach_child(walk, names ? reconstruct(o; args = ASTExpr[]) : o)
        return nothing
    end
    walk(rhs)
    return nothing
end

function _lane_column_ranges!(columns, spec, ranges)
    for (name, r) in pairs(ranges)
        n = String(name)
        if r isa AbstractDict && haskey(r, "from") && haskey(spec.ext, r["from"])
            columns[n] = 1:spec.ext[r["from"]]
        elseif r isa AbstractVector && length(r) == 2
            a, b = map(x -> x isa Integer ? Int(x) : x isa IntExpr ? x.value : nothing, r)
            if a !== nothing && b !== nothing
                columns[n] = a:b
            else
                delete!(columns, n)
            end
        else
            delete!(columns, n)
        end
    end
    return columns
end

# Resolve the subscript with the same compiler used for integer gather nodes.
# Index symbols become input slots of this small expression program.
function _compile_lane_subscripts(g::_LaneGather)
    names = [first.(g.vars); first.(g.columns)]
    slots = Dict(n => i for (i, n) in enumerate(names))
    rc = _ResolveCtx(Dict{String, Tuple{Vector{Int}, Vector{Int}}}(), slots, copy(g.consts))
    return [_compile(_resolve_indices(e, rc), slots, Set{Symbol}()) for e in g.subs]
end

# `(c0, coef)` with `e == c0 + Σ coef[v]·v` over the lane variables `vars`
# (integer arithmetic, as `_subscript_binop`), or `nothing` when `e` is not of
# that form. `env` binds the build-time integer parameters.
function _lane_affine(e::ASTExpr, vars::Dict{String, Int}, env::Dict{String, Int})
    if e isa IntExpr
        return (Int((e::IntExpr).value), Dict{String, Int}())
    elseif e isa NumExpr
        v = (e::NumExpr).value
        return isinteger(v) ? (Int(v), Dict{String, Int}()) : nothing
    elseif e isa VarExpr
        n = (e::VarExpr).name
        haskey(vars, n) && return (0, Dict{String, Int}(n => 1))
        haskey(env, n) && return (env[n], Dict{String, Int}())
        return nothing
    end
    e isa OpExpr || return nothing
    o = e::OpExpr
    _tpl_is_call(o) && return nothing
    parts = Any[_lane_affine(a, vars, env) for a in o.args]
    any(isnothing, parts) && return nothing
    scale(p, k) = (k * p[1], Dict{String, Int}(v => k * c for (v, c) in p[2]))
    function add(p, q)
        c = copy(p[2])
        for (v, x) in q[2]
            c[v] = get(c, v, 0) + x
        end
        return (p[1] + q[1], c)
    end
    if o.op == "+" && !isempty(parts)
        return foldl(add, parts)
    elseif (o.op == "-" || o.op == "neg") && length(parts) == 1
        return scale(parts[1], -1)
    elseif o.op == "-" && length(parts) >= 2
        return foldl((p, q) -> add(p, scale(q, -1)), @view(parts[2:end]); init = parts[1])
    elseif o.op == "*" && !isempty(parts)
        varying = [p for p in parts if !isempty(p[2])]
        length(varying) <= 1 || return nothing
        k = prod(p[1] for p in parts if isempty(p[2]); init = 1)
        return isempty(varying) ? (k, Dict{String, Int}()) : scale(varying[1], k)
    end
    return nothing
end

# The plan of pre-gathered input `g`: `S` the lane sets in `cells` row order,
# `ext` their extents, `params` the build-time integer parameters.
function _lane_gather_plan(g::_LaneGather, S::Vector{String}, ext, params::Dict{String, Int})
    isempty(g.columns) || error("internal error: lanes: an in-place pre-gather has columns")
    row = Dict{String, Int}(g.vars)
    nd = length(g.dims)
    strides = Vector{Int}(undef, nd)
    acc = 1
    for d in 1:nd
        strides[d] = acc
        acc *= g.dims[d]
    end
    policy = Symbol[_const_dim_boundary(g.src, d) for d in 1:nd]
    subs = map(enumerate(g.subs)) do (d, e)
        reads = [v for v in _referenced_var_names(e) if haskey(row, v)]
        sort!(reads; by = v -> row[v])
        rows = Int[row[v] for v in reads]
        exts = Int[ext[S[r]] for r in rows]
        aff = _lane_affine(e, Dict{String, Int}(v => 1 for v in reads), params)
        if aff !== nothing
            c0, coef = aff
            return _LaneSubscript(
                rows, exts, true, false, c0, Int[get(coef, v, 0) for v in reads], Int32[]
            )
        end
        ntab = prod(big.(exts); init = big(1))
        ntab > _LANE_SUBSCRIPT_TABLE_MAX[] &&
            return _LaneSubscript(rows, exts, false, false, 0, Int[], Int32[])
        table = Vector{Int32}(undef, Int(ntab))
        env = copy(params)
        for (k, c) in enumerate(CartesianIndices(Tuple(1:x for x in exts)))
            for (j, v) in enumerate(reads)
                env[v] = c[j]
            end
            i = try
                _eval_const_int(e, env, g.consts)::Int
            catch
                nothing
            end
            table[k] = i === nothing ? Int32(-1) : Int32(_lane_resolve(g, policy, d, i))
        end
        return _LaneSubscript(rows, exts, false, true, 0, Int[], table)
    end
    return _LaneGatherPlan(subs, copy(g.dims), strides, policy)
end

# The pre-gathers whose subscripts (affine or tabled), extents and boundary
# policies agree, so that each reads the same position of its source at every
# cell: groups of gather numbers, each ascending, in order of their first. A
# gather with a subscript evaluated per lane is a group of its own.
function _lane_gather_groups(gplans::Vector{_LaneGatherPlan})
    key(gp) = (
        [(s.rows, s.exts, s.affine, s.tabled, s.c0, s.coef, s.table) for s in gp.subs],
        gp.dims, gp.policy,
    )
    groups = Vector{Int}[]
    at = Dict{Any, Int}()
    for (k, gp) in enumerate(gplans)
        if all(s -> s.affine || s.tabled, gp.subs)
            g = get!(at, key(gp)) do
                push!(groups, Int[])
                length(groups)
            end
            push!(groups[g], k)
        else
            push!(groups, Int[k])
        end
    end
    return groups
end

# Const data as the flat `Float64` vector a pre-gather reads by linear
# position (its own memory when it is one already).
_lane_flat(a::Array{Float64}) = vec(a)
_lane_flat(a::BoundedConstArray) = vec(a.data)
_lane_flat(a::AbstractArray) = Float64[Float64(a[i]) for i in 1:length(a)]

# Axis position `i` of axis `d` resolved by its boundary policy, as
# `_resolve_const_index` resolves it, or 0 where that throws (the read is 0.0).
@inline function _lane_resolve(g::_LaneGather, policy::Vector{Symbol}, d::Int, i::Int)
    n = @inbounds g.dims[d]
    1 <= i <= n && return i
    return _lane_resolve_oob(g, policy, d, i)
end
@noinline function _lane_resolve_oob(g::_LaneGather, policy::Vector{Symbol}, d::Int, i::Int)
    return try
        _resolve_const_index_oob(policy[d], g.name, d, i, g.dims[d])
    catch err
        err isa TreeWalkError || rethrow()
        0
    end
end

# An observed the lane program does not compute per lane (a 0-d observed, an
# array observed with no lane set or in `spec.whole`) is evaluated once over
# the whole domain, where a lane array (a state, an observed computed per
# lane) holds only the chunk's lanes, so it must read none, through any of the
# observeds it reads. One that reads a state is refused. One that reads an
# observed computed per lane takes that observed, and every other it reads,
# over the whole domain with it (`spec.needwhole`). An out-of-place fragment (no time buffer)
# has no whole-domain evaluation and refuses it.
function _lane_check_whole_reads(spec::_LaneSpec, defs)
    whole = Set{String}()
    for n in sort!(collect(keys(defs)))
        n in spec.laned && continue
        reached = String[]
        stack = String[n]
        while !isempty(stack)
            x = pop!(stack)
            (x in reached || !haskey(defs, x)) && continue
            push!(reached, x)
            for r in _referenced_var_names(defs[x])
                haskey(spec.shapes, r) && _lane_refuse(
                    n, "the observed '$n' is computed over the whole domain but " *
                        "reads the lane array '$r'"
                )
                push!(stack, r)
            end
        end
        k = findfirst(in(spec.laned), reached)
        k === nothing && continue
        why = "the observed '$n' is computed over the whole domain but reads " *
            "'$(reached[k])', which is computed per lane"
        spec.tbuf === nothing && _lane_refuse(n, why)
        union!(whole, reached)
    end
    return whole
end

# The observeds of `defs` that read a name in `from`, directly or through others.
function _lane_readers(defs, from)
    readers = Dict{String, Vector{String}}()
    for (n, d) in defs, r in _referenced_var_names(d)
        push!(get!(() -> String[], readers, r), n)
    end
    found = Set{String}()
    stack = collect(String, from)
    while !isempty(stack)
        for n in get(readers, pop!(stack), String[])
            n in found || (push!(found, n); push!(stack, n))
        end
    end
    return found
end

function _lane_reachable(defs, stack::Vector{String})
    reached = Set{String}()
    while !isempty(stack)
        n = pop!(stack)
        n in reached && continue
        push!(reached, n)
        haskey(defs, n) && append!(stack, _referenced_var_names(defs[n]))
    end
    return reached
end

# The definition `R` of an observed over the sets `shape` as an array `faq` with
# an output index per axis, the form a lane reads at its cell. A `makearray`, or
# a `faq` that writes an axis of one cell as a literal, is read at the indices
# of such a `faq`. Anything else is returned as it is.
function _lane_array_definition(spec::_LaneSpec, R, shape::Vector{String})
    R isa OpExpr || return R
    faq = _is_faq_op(R.op)
    faq && length(_output_idx_strings(R)) == length(shape) && return R
    (faq ? length(something(R.output_idx, ())) == length(shape) : R.op == "makearray") || return R
    all(s -> haskey(spec.ext, s), shape) || return R
    outs = String["__lane_axis_$d" for d in eachindex(shape)]
    return OpExpr(
        "faq", ASTExpr[]; output_idx = Any[outs...],
        ranges = Dict{String, Any}(o => Any[1, spec.ext[s]] for (o, s) in zip(outs, shape)),
        expr_body = OpExpr("index", ASTExpr[R, (VarExpr(o) for o in outs)...])
    )
end

# Refuse the whole-domain evaluation of the observed `rule` of `t`, defined by
# `R` over the sets `shape`, when its cells choose the terms of a sum in it:
# cells stepped at their own times would each fold every cell's terms.
#
# The check follows which names the cell decides (`cell`), not how the build
# pairs subscripts with axes. The output indices along the lane sets are the
# cell's. Of an array written inside the definition, every output index is, if
# any subscript it is read at is; so is a template parameter whose binding is.
# A sum whose gates or bounds use such a name is refused. That can refuse a sum
# that uses the name only on another axis, and never misses one.
function _lane_check_time_fill(spec::_LaneSpec, R, shape::Vector{String}, rule::String)
    seen = Dict{Tuple{Set{String}, Bool}, IdDict{OpExpr, Nothing}}()
    bodies = Dict{String, Tuple{Vector{String}, ASTExpr}}()
    refuse(why) = _lane_refuse_terms(
        rule, "'$rule', read at another cell or with no lane form, would be computed " *
            "over the whole domain at each call's time ($why)"
    )
    uses(e, cell) = e isa ASTExpr && _anyof(in(cell), _referenced_var_names(e))
    # `at`: the array `e` is read at a subscript the cell decides.
    function walk(e, cell::Set{String}, at::Bool, axes = nothing)
        e isa OpExpr && (at || !isempty(cell)) || return nothing
        o = e::OpExpr
        done = get!(IdDict{OpExpr, Nothing}, seen, (cell, at))
        haskey(done, o) && return nothing
        done[o] = nothing
        if _tpl_is_call(o)
            bindings = something(o.bindings, Dict{String, ASTExpr}())
            foreach(b -> walk(b, cell, at), values(bindings))
            params, body = get!(bodies, String(o.name)) do
                decl = _TemplateDecl(_build_templates().reg[String(o.name)])
                (decl.params, expression_from_json(decl.body))
            end
            walk(body, Set{String}(p for p in params if uses(get(bindings, p, nothing), cell)), at)
        elseif o.op == "index" && !isempty(o.args)
            subs = @view o.args[2:end]
            walk(o.args[1], cell, any(s -> uses(s, cell), subs))
            foreach(s -> walk(s, cell, at), subs)
        elseif _is_faq_op(o.op)
            outs = _output_idx_strings(o)
            inner = setdiff(cell, _bound_symbols(o))
            at && union!(inner, axes === nothing ? outs : axes)
            ranges = something(o.ranges, Dict{String, Any}())
            if any(k -> !(String(k) in outs), keys(ranges)) && !isempty(inner)
                for g in something(o.join_gates, ()), n in (g.sym_l, g.sym_r)
                    n in inner && refuse("a `join` matches on the lane index '$n'")
                end
                # A template body's `join` is resolved where it is called.
                o.join_gates === nothing && o.join !== nothing && !isempty(o.join) &&
                    refuse("a template's `join` is read at the lane index")
            end
            for (k, r) in ranges
                (r isa IndexSetRef ? any(in(inner), r.of) : r isa AbstractVector && any(b -> uses(b, inner), r)) &&
                    refuse("the range of '$k' depends on the lane index")
            end
            foreach(a -> walk(a, cell, at), o.args)
            foreach_child(x -> walk(x, inner, at), reconstruct(o; args = ASTExpr[]))
        else
            foreach_child(x -> walk(x, cell, at), o)
        end
        return nothing
    end
    D = _lane_array_definition(spec, R, shape)
    outs = D isa OpExpr && _is_faq_op(D.op) ? _output_idx_strings(D) : String[]
    axes = length(outs) == length(shape) ? String[o for (o, s) in zip(outs, shape) if s in spec.sets] : nothing
    walk(D, Set{String}(), true, axes)
    return nothing
end

# The array `faq` `R`, a rewritten equation's right-hand side, at the lanes: its
# output indices `outs` over the narrowed ranges, its body (and filter) at each
# lane's cell. When the cell chooses its terms, the fold becomes the body.
function _lane_rewrite_root(spec::_LaneSpec, ctx, R::OpExpr, outs, sets, rule::String)
    sc, narrowed = _lane_scope_ranges(spec, outs, sets, R.ranges, rule)
    out = if _lane_chosen_terms(R, sc)
        reverse = _reverse_window(R.filter, _contracted_index_names(R.ranges, outs), outs)
        body = _lane_span_sum(spec, ctx, R, outs, sc, rule, reverse)
        reconstruct(
            R; ranges = Dict{String, Any}(n => narrowed[n] for n in outs), expr_body = body,
            filter = nothing, join = nothing, join_gates = nothing, semiring = nothing,
            reduce = nothing
        )
    else
        reconstruct(
            R; ranges = narrowed, expr_body = _lane_rewrite(spec, ctx, R.expr_body, sc, rule),
            filter = R.filter === nothing ? nothing : _lane_rewrite(spec, ctx, R.filter, sc, rule)
        )
    end
    spec.whole_itself || _lane_check_positions(spec, sc, out, rule)
    return out
end

function _range_restrict_parts(
        spec::_LaneSpec, model, cls, parts, index_sets,
        const_arrays, param_arrays, const_registry
    )
    # ---- the context: arrays, extents, observeds ----
    arrays = Dict{String, Any}(const_registry)
    for (k, v) in param_arrays
        arrays[String(k)] = v
    end
    for (k, v) in parts.param_scope
        # A lane's own parameter is no build-time integer.
        String(k) in spec.inputs && continue
        # An integer value a range bound can take (not a number concentration
        # of 2e19, which is no `Int`).
        n = v isa Real ? _as_int64(v) : nothing
        n === nothing || (spec.params[String(k)] = n)
    end
    states = Set{String}(parts.state_var_names)
    defs = Dict{String, ASTExpr}()
    for eq in parts.equations
        eq.lhs isa VarExpr || continue
        defs[(eq.lhs::VarExpr).name] = eq.rhs
    end
    # The lane caller supplies the state. Only RHS readers and the compiler's
    # own fills (including discrete-cadence fills) can execute a definition.
    roots = collect(cls.mat_array_vars)
    for eq in _array_obs_root_equations(model, parts.equations, false)
        append!(roots, _referenced_var_names(eq.lhs))
        append!(roots, _referenced_var_names(eq.rhs))
    end
    for rhs in values(parts.discrete_defs)
        append!(roots, _referenced_var_names(rhs))
    end
    reachable = _lane_reachable(defs, roots)
    filter!(kv -> first(kv) in reachable, defs)
    # Every array observed on a lane set is evaluated per lane, a state-free one
    # included: its lane value is its value at the lane's cell, the same
    # expression of the same global indices. A state-free one with no lane form
    # (it reads another cell of a lane set) can be computed over the whole
    # domain and read at each lane's cell (`spec.whole`, below).
    for (n, _) in defs
        v = get(model.variables, n, nothing)
        (v !== nothing && _is_array_shape(v.shape) && !(n in spec.whole)) || continue
        sh = String[string(s) for s in v.shape]
        any(s -> s in sh, spec.sets) || continue
        spec.obs_shapes[n] = sh
        push!(spec.laned, n)
    end
    for n in keys(spec.shapes)
        push!(spec.laned, n)
    end
    union!(spec.statedep, _lane_readers(defs, states))
    union!(spec.needwhole, _lane_check_whole_reads(spec, defs))
    live = Dict{String, Any}()
    needctx = _NeedCtx(
        :lane, _AxisModel(
            Dict{String, Tuple{String, Bool}}(), Dict{String, Int}(),
            Dict{String, Union{Nothing, Int}}()
        ), Dict{String, UnitRange{Int}}(),
        Dict{String, UnitRange{Int}}(), Dict{String, Vector{String}}(),
        Dict{String, Vector{Int}}(), Set{String}(),
        Dict{String, ASTExpr}(), Dict{String, ASTExpr}(), Set{String}(),
        spec.params, arrays, Set{String}(), Dict{Tuple{String, String}, Tuple{Int, Int}}(),
        Set{String}(), Dict{String, Vector{_Bind}}(), String[], Set{String}()
    )
    livein = Set{String}(String(k) for k in keys(param_arrays))
    ctx = (; arrays, live, livein, variables = model.variables, need = needctx, pregather = true, consts = const_registry)
    eqs = Equation[]
    for eq in parts.equations
        tgt = _d_target(eq.lhs)
        if tgt !== nothing
            haskey(spec.shapes, tgt) || _lane_refuse(
                tgt,
                "the operator writes the 0-d state '$tgt', which no lane owns"
            )
            L = eq.lhs
            (L isa OpExpr && _is_faq_op((L::OpExpr).op)) || _lane_refuse(
                tgt,
                "its left-hand side is not an array equation"
            )
            L = L::OpExpr
            inner = (L.expr_body::OpExpr).args[1]::OpExpr
            outs = String[]
            for a in inner.args[2:end]
                a isa VarExpr || _lane_refuse(tgt, "its left-hand side subscript is not a loop index")
                push!(outs, (a::VarExpr).name)
            end
            sc, newr = _lane_scope_ranges(spec, outs, spec.shapes[tgt], L.ranges, tgt)
            rhs = eq.rhs
            if rhs isa OpExpr && _is_faq_op((rhs::OpExpr).op) &&
                    length(_output_idx_strings(rhs::OpExpr)) == length(outs)
                rhs = _lane_rewrite_root(
                    spec, ctx, rhs, _output_idx_strings(rhs::OpExpr), spec.shapes[tgt], tgt
                )
            else
                rhs = _lane_rewrite(spec, ctx, rhs, sc, tgt)
                _lane_check_positions(spec, sc, rhs, tgt)
            end
            push!(eqs, Equation(reconstruct(L; ranges = newr), rhs; _comment = eq._comment))
        elseif eq.lhs isa VarExpr && haskey(spec.obs_shapes, (eq.lhs::VarExpr).name)
            n = (eq.lhs::VarExpr).name
            n in spec.needwhole && continue
            R = eq.rhs
            spec.whole_itself = false
            spec.once = spec.tbuf !== nothing && !(n in spec.tnames) && !(n in spec.statedep)
            spec.once || (R = _lane_array_definition(spec, R, spec.obs_shapes[n]))
            newrhs = try
                (
                    R isa OpExpr && _is_faq_op((R::OpExpr).op) &&
                        length(_output_idx_strings(R::OpExpr)) == length(spec.obs_shapes[n])
                ) ||
                    _lane_refuse(n, "the observed '$n' is not defined by an array aggregate")
                _lane_rewrite_root(spec, ctx, R, _output_idx_strings(R), spec.obs_shapes[n], n)
            catch err
                (err isa TreeWalkError && err.code == ERROR_CODES.COMPILER_REFUSED_RULE) || rethrow()
                _lane_needs_whole!(spec, n) || rethrow()
                continue
            finally
                spec.once = false
            end
            if spec.whole_itself
                push!(spec.needwhole, n)
                spec.whole_itself = false
                continue
            end
            push!(eqs, Equation(eq.lhs, newrhs; _comment = eq._comment))
        else
            push!(eqs, eq)
        end
    end
    if !isempty(spec.needwhole)
        # A 0-d observed of `t` that reads one is the same at every lane of a
        # call, and may fold the whole of it: it is computed once with it.
        for n in spec.promoted
            haskey(defs, n) && any(in(spec.needwhole), _referenced_var_names(defs[n])) &&
                push!(spec.needwhole, n)
        end
        # With each, every observed it reads that a lane program computes per
        # lane: an array on a lane set, or one of `t`.
        whole = Set{String}(
            n for n in _lane_reachable(defs, collect(spec.needwhole))
                if n in spec.laned || (haskey(defs, n) && n in spec.tnames)
        )
        for n in intersect(whole, spec.tnames)
            shape = get(spec.obs_shapes, n, nothing)
            shape === nothing || _lane_check_time_fill(spec, defs[n], shape, n)
        end
        throw(_LaneWholeFallback(whole))
    end
    # The pre-gathered buffers join the live forcing buffers the build binds.
    for (k, v) in live
        param_arrays[k] = v
    end
    return _with_equations(parts, eqs)
end

# Whether `e` is identically zero, the rows of a state an operator carries
# without changing it (API_SPEC §5.8, "Lanes"): a literal `0` (integer or
# float), the negation of a zero, a `faq` summing zeros (⊕ is `+`) over any
# ranges, a makearray of zeros, or a read of a zero array. The Rust binding's
# `is_zero` accepts the same forms.
function _lane_is_zero(e)
    (e isa NumExpr || e isa IntExpr) && return iszero(e.value)
    e isa OpExpr || return false
    o = e::OpExpr
    o.op == "-" && length(o.args) == 1 && return _lane_is_zero(o.args[1])
    # A read of a zero array, and a makearray of zeros (the zero rows a
    # planner's derived document writes for a state its operator does not
    # change).
    o.op == "index" && !isempty(o.args) && return _lane_is_zero(o.args[1])
    o.op == "makearray" && return o.values !== nothing && !isempty(o.values) &&
        all(_lane_is_zero, o.values)
    _is_faq_op(o.op) && o.expr_body !== nothing || return false
    sums = o.semiring === nothing ? (o.reduce === nothing || o.reduce == "+") :
        o.semiring == "sum_product"
    return sums && _lane_is_zero(o.expr_body)
end

# The variable an equation that is not a `D` equation defines (`x = …`, one
# element `x[1] = …`, or an aggregate over `x[i…]`), or `nothing`.
function _lane_def_name(lhs)
    lhs isa VarExpr && return (lhs::VarExpr).name
    body = lhs isa OpExpr && _is_faq_op((lhs::OpExpr).op) ? (lhs::OpExpr).expr_body : lhs
    (
        body isa OpExpr && (body::OpExpr).op == "index" && !isempty((body::OpExpr).args) &&
            (body::OpExpr).args[1] isa VarExpr
    ) && return ((body::OpExpr).args[1]::VarExpr).name
    return nothing
end

# The states of `op` a lane program over `S` carries (API_SPEC §5.8, "Lanes"):
# each that does not fit the lanes (it lacks a lane set, or, for `:cells`, is
# over another set too, or is 0-d beside lane sets) and that no rule reads, directly or through
# an observed, and whose own rows are zero. A lane program leaves such a state
# out: no lane block, no per-lane storage. One that does not fit and that a
# rule reads, or whose rows are not zero, is `range_box_invalid`, naming the
# state and the rule. Returns the carried states and, with them, every
# observed that reads one (which no kept rule reads), for the build to drop.
# The 0-d states in `held` are held per lane (shares.jl).
Base.@nospecializeinfer function _lane_carried(
        @nospecialize(op::RhsProgram), kind::Symbol, S::Vector{String}, shapes, shared_aux, held
    )
    # A 0-d state has the empty shape. A state with no recorded shape at all
    # is not carried: the layout check in `_lanes` refuses it.
    scalars = op.internal.scalars
    function carries(n)
        (n in shared_aux || n in held) && return false
        sh = haskey(scalars, n) ? String[] : get(shapes, n, nothing)
        sh === nothing && return false
        return !(all(in(sh), S) && (kind !== :cells || all(in(S), sh)))
    end
    carried = Set{String}(n for n in vcat(op.writes, op.aux_names) if carries(n))
    isempty(carried) && return carried, carried
    # Read through every surviving template reference without expanding it
    # (esm-spec §9.6.4 rule 2), as `select` does.
    eqs = _tpl_augmented_equations(op.flat.equations, op.flat.template_registry)
    defs = Dict{String, Vector{ASTExpr}}()
    for eq in eqs
        _d_target(eq.lhs) === nothing || continue
        n = _lane_def_name(eq.lhs)
        n === nothing || push!(get!(() -> ASTExpr[], defs, n), eq.rhs)
    end
    # Each observed that reads a carried state, with the state.
    taint = Dict{String, String}()
    function hit(e)
        for r in sort!(collect(_referenced_var_names(e)))
            r in carried && return r, nothing
            haskey(taint, r) && return taint[r], r
        end
        return nothing, nothing
    end
    grew = true
    while grew
        grew = false
        for (n, ds) in defs
            (haskey(taint, n) || n in carried) && continue
            for d in ds
                st, _ = hit(d)
                st === nothing && continue
                taint[n] = st
                grew = true
                break
            end
        end
    end
    function refuse(st, why)
        sh = get(shapes, st, String[])
        return _range_error(
            ERROR_CODES.RANGE_BOX_INVALID,
            "lanes: the state '$st' (on $(isempty(sh) ? "no index set" : join(sh, ", "))) " *
                "is not over the lane sets $(join(S, ", ")) alone, and $why; a lane program " *
                "leaves out only such a state that no rule reads and whose own rows are " *
                "zero (API_SPEC §5.8, \"Lanes\")"
        )
    end
    through(via) = via === nothing ? "" : " through the observed '$via'"
    for eq in eqs
        tgt = _d_target(eq.lhs)
        if tgt === nothing
            # An equation defining no observed (a constraint) is read whole.
            _lane_def_name(eq.lhs) === nothing || continue
            for side in (eq.lhs, eq.rhs)
                st, via = hit(side)
                st === nothing && continue
                throw(refuse(st, "an equation of the operator reads it" * through(via)))
            end
            continue
        end
        rule = "D($tgt)"
        if tgt in carried
            _lane_is_zero(eq.rhs) ||
                throw(refuse(tgt, "its rule '$rule' writes rows that are not zero"))
            continue
        end
        # The left-hand side's ranges and filter are read too.
        for side in (eq.lhs, eq.rhs)
            st, via = hit(side)
            st === nothing && continue
            throw(refuse(st, "the rule '$rule' reads it" * through(via)))
        end
    end
    return carried, union(carried, keys(taint))
end

# `front` (a program's recorded front-door product) without the variables in
# `dropped` and every equation that defines one or gives one's initial value:
# what a lane program that carries states builds from (`_lane_carried`).
function _lane_front(front, dropped::Set{String})
    isempty(dropped) && return front
    file, model_name, recorded = front
    gone(eq) = (
        (t = _d_target(eq.lhs); t !== nothing && t in dropped) ||
            (n = _lane_def_name(eq.lhs); n !== nothing && n in dropped) ||
            (
            eq.lhs isa OpExpr && (eq.lhs::OpExpr).op == "ic" &&
                _anyof(in(dropped), _referenced_var_names(eq.lhs))
        )
    )
    function prune(m::Model)
        return _reconstruct_fields(
            m;
            variables = OrderedDict{String, ModelVariable}(
                k => v for (k, v) in m.variables if !(k in dropped)
            ),
            equations = Equation[eq for eq in m.equations if !gone(eq)],
            initialization_equations = Equation[
                eq for eq in m.initialization_equations
                    if !_anyof(in(dropped), _referenced_var_names(eq.lhs))
            ],
            guesses = Dict{String, Union{Float64, ASTExpr}}(
                k => v for (k, v) in m.guesses if !(k in dropped)
            )
        )
    end
    models = OrderedDict{String, Model}(k => prune(m) for (k, m) in file.models)
    return (reconstruct(file; models = models), model_name, recorded)
end

"""
    lanes(op::RhsProgram, kind::Symbol, sets; chunk = 64, inputs = String[], shares = false) -> LaneProgram

The operator over a run-time list of cells (`kind = :cells`, `sets` every index
set of the written variables' shape) or columns (`kind = :columns`, `sets` the
horizontal sets) (API_SPEC §5.8, "Lanes"). `sets` orders the rows of a call's
`cells` matrix. For every lane `l ≤ n` and written variable `v`,
`du_L[v, l]` equals the whole-domain evaluation at `cells[:, l]` bitwise.
`:cells` lanes over no index set (`sets` empty, `cells` an `[0, L]` matrix)
run a model of 0-d states: each lane is the whole model. These lanes share
`p` and reject nonempty `inputs` with an `ArgumentError`.

`inputs` names scalar parameters each lane has its own value of: a call gives
them as a matrix, a row per name and a column per lane, and lane `l` equals the
whole-domain evaluation at a parameter vector that holds column `l`. A name that
is no scalar parameter of the program is an `ArgumentError`.

`shares = true` admits 0-d states of the operator (API_SPEC §5.8, "Shares of a
total"), each one value per lane. One whose rule is a total over the lane sets
has a block of [`lane_layout`](@ref) with `share` set: its `du` at a lane is that
cell's term of the total, so the sum over every cell is the whole program's
`du`. One that other rules read and whose own rows are zero has a block too: a
call is given its value for each lane. One of zero rows that no rule reads is
left out. Any other is `range_box_invalid`, naming the state and why its rule is
not a total. An array state that does not fit the lanes and whose rule is a total
over the lane sets, each of its positions fixed, free or the lane's own cell plus a
constant, has a block with `share` for each list of positions
([`LaneBlock`](@ref)); [`add_shares!`](@ref) adds a call's to the state.

A read that leaves the cell (or the column) raises `compiler_refused_rule`
naming the rule; lane sets that do not fit the program raise
`range_box_invalid`.
"""
Base.@nospecializeinfer lanes(
    @nospecialize(op::RhsProgram), kind::Symbol, sets; chunk::Int = _LANE_CHUNK, inputs = String[],
    shares::Bool = false
) = _lanes(op, kind, sets, chunk; inputs = String[String(n) for n in inputs], scalar_states = shares)

Base.@nospecializeinfer function _lanes(
        @nospecialize(op::RhsProgram), kind::Symbol, sets, chunk::Int; form = :inplace, shared_aux = Set{String}(),
        inputs::Vector{String} = String[], scalar_states::Bool = false
    )
    _require_native(op, "lanes")
    kind in (:cells, :columns) || throw(
        _box_invalid(
            string(kind),
            "a lane kind is :cells or :columns"
        )
    )
    S = String[String(s) for s in sets]
    # `:cells` lanes over no index set run a model of 0-d states, one whole
    # model per lane; an out-of-place fragment has no such form.
    isempty(S) && !(kind === :cells && form === :inplace) &&
        throw(_box_invalid("", "no lane sets were given"))
    islots = _lane_input_slots(op, S, inputs)
    shapes = _array_shapes(op)
    named, axes = _lane_named_axes(op, kind, S, shapes)
    declared = _program_axes(op)
    shares, scalars, placed, partial = scalar_states && !isempty(S) ?
        _lane_scalar_states(op, kind, S, axes, inputs, shapes, declared) :
        (Set{String}(), Set{String}(), Dict{String, Vector{_SharePiece}}(), Set{String}())
    # A share is an array over the lane sets, a 0-d state that is only read one
    # over the first (shares.jl).
    foreach(n -> shapes[n] = S[1:1], scalars)
    foreach(n -> shapes[n] = S, shares)
    held = union(shares, scalars, partial, keys(placed))
    carried, dropped = _lane_carried(op, kind, S, shapes, shared_aux, held)
    writes = String[n for n in op.writes if !(n in carried)]
    # A state held as contributions is the states that hold them.
    contribution = Dict{String, Tuple{String, _SharePiece}}(
        _placed_name(n, k) => (n, p) for (n, ps) in placed for (k, p) in enumerate(ps)
    )
    writes = reduce(
        vcat, (haskey(placed, n) ? _placed_name.(n, eachindex(placed[n])) : [n] for n in writes);
        init = String[]
    )
    for (name, (_, p)) in contribution
        shapes[name] = _placed_shape(p, S)
    end
    foreach(n -> delete!(shapes, n), keys(placed))
    aux_names = String[n for n in op.aux_names if !(n in carried)]
    isempty(S) && return _scalar_lanes(op, chunk, writes, aux_names)
    for n in vcat(writes, aux_names)
        (n in shared_aux || n in held || haskey(contribution, n)) && continue
        sh = get(shapes, n, nothing)
        sh === nothing && throw(
            _box_invalid(
                join(S, ", "),
                "the state '$n' has no shape in the program's layout"
            )
        )
        for s in S
            s in sh || throw(
                _box_invalid(
                    s, "the state '$n' (on $(join(sh, ", "))) " *
                        "does not carry the lane set '$s'"
                )
            )
        end
        others = [s for s in sh if !(s in S)]
        kind === :cells && !isempty(others) && throw(
            _box_invalid(
                join(others, ", "),
                "a :cells lane spans every index set of '$n'; add it to the lane sets " *
                    "or use :columns"
            )
        )
    end
    inst = _naming_states() do
        _lane_instance(
            op, kind, S, chunk; form, dropped, inputs, shapes, shares, scalars, named, axes, placed, declared
        )
    end
    internal = inst.internal
    whole = op.internal
    # ---- the lane layout and its copy plans ----
    function blocks(names)
        out = LaneBlock[]
        plans = _LaneCopy[]
        off = 0
        for n in names
            if n in shared_aux
                push!(out, LaneBlock(n, String[], Int[], off))
                push!(plans, _LaneCopy(off, [internal.scalars[n]], 0))
                off += 1
                continue
            end
            sh = shapes[n]
            ib = _layout_block(internal, n)
            nl = [d for d in eachindex(sh) if !(sh[d] in S)]
            state, p = get(contribution, n, (n, nothing))
            extents = p !== nothing ? Int[m for (_, m) in p.free] :
                isempty(nl) ? Int[] : Int[_layout_block(whole, n).hi[d] for d in nl]
            push!(
                out, p === nothing ? LaneBlock(n, sh[nl], extents, off, n in shares) :
                    LaneBlock(state, first.(p.free), extents, off, true, p.positions)
            )
            fd = findfirst(s -> s in S, sh)
            slot1 = Int[]
            g = ones(Int, length(sh))
            for c in CartesianIndices(Tuple(1:x for x in extents))
                for (k, d) in enumerate(nl)
                    g[d] = c[k]
                end
                g[fd] = 1
                push!(slot1, _block_slot(ib, g))
            end
            push!(plans, _LaneCopy(off, slot1, ib.strides[fd]))
            off += isempty(extents) ? 1 : prod(extents)
        end
        return out, plans, off
    end
    ub, uplan, nu = blocks(writes)
    ab, aplan, na = blocks(aux_names)
    layout = LaneLayout(ub, ab, S, nu, na)
    lane_bufs = vcat(
        inst.index_bufs, Vector{Float64}[g.buf for g in inst.gathers], inst.ibufs,
        inst.tbuf === nothing ? Vector{Float64}[] : Vector{Float64}[inst.tbuf]
    )
    # A gather of a live buffer reads the call's forcing set: the live buffers
    # are the forcing slots, by name.
    slots = op.shared.slots
    gslots = Int[something(findfirst(s -> s.name == g.name, slots), 0) for g in inst.gathers]
    for (g, k) in zip(inst.gathers, gslots)
        k == 0 && haskey(inst.pa, g.name) && error(
            "internal error: lanes: the pre-gathered input '$(g.name)' is a live buffer " *
                "but no forcing slot"
        )
    end
    form === :oop && return (; inst..., layout, uplan, aplan, gslots)
    ext = _program_sets(op)
    gplans = _LaneGatherPlan[_lane_gather_plan(g, S, ext, inst.params) for g in inst.gathers]
    gflat = Vector{Float64}[
        k == 0 ? _lane_flat(g.src) : Float64[] for (g, k) in zip(inst.gathers, gslots)
    ]
    return LaneProgram(
        op, S, chunk, inst.f!, internal, layout, inst.index_bufs,
        inst.gathers, gslots, gplans, _lane_gather_groups(gplans), gflat,
        Int[ext[s] for s in S], uplan, _read_plans(op, ub, uplan), aplan, inst.params,
        _derived_shared(
            op.shared, inst.f!, length(internal), inst.cap,
            inst.pa, lane_bufs, Vector{Int}[g for (g, _) in inst.geos], inst.lepoch
        ), inst.tbuf, inst.tshared, inst.treaders, false, inst.passes,
        Vector{NTuple{3, Int}}[e for (_, e) in inst.geos], inst.pad_lanes,
        inputs, islots, inst.ishared,
        Dict{String, Vector{Int}}(
            [n => Int[] for n in shares]..., [n => Int[ext[s] for s in declared[n]] for n in keys(placed)]...
        )
    )
end

# The copy plans of the blocks `ub` whose state `op` reads (`state_reads`): a
# call copies no other in.
_read_plans(op, ub, uplan) = _LaneCopy[pl for (b, pl) in zip(ub, uplan) if b.name in op.reads]

# The positions in the parameter vector of the scalar parameters `inputs`.
Base.@nospecializeinfer function _lane_input_slots(@nospecialize(op::RhsProgram), S::Vector{String}, inputs::Vector{String})
    isempty(inputs) && return Int[]
    isempty(S) && throw(ArgumentError("lanes: lanes over no index set take no `inputs`"))
    allunique(inputs) || throw(ArgumentError("lanes: `inputs` names a parameter twice"))
    return map(inputs) do n
        k = findfirst(s -> s.name == n, op.shared.params)
        k === nothing && throw(
            ArgumentError("lanes: `inputs` names '$n', which is no scalar parameter of the program")
        )
        any(==(k) ∘ first, op.shared.fixed) && throw(
            ArgumentError(
                "lanes: `inputs` names '$n', but the build read its value (it decides an index set, " *
                    "the rows of a join or an array filled at setup), so lanes cannot have their own"
            )
        )
        k
    end
end

# `:cells` lanes over no index set (API_SPEC §5.8, "Lanes over no index
# set"): every state the lanes hold is 0-d (`_lane_carried` has carried or
# refused every other), so a lane is the whole model, and its value is the
# operator's own program at the lane's state, auxiliaries and time, bit for
# bit. `cells` has no rows. The lane layout lists the kept states in the
# operator's flat-layout order, one element each.
Base.@nospecializeinfer function _scalar_lanes(@nospecialize(op::RhsProgram), chunk::Int, writes, aux_names)
    scalars = op.internal.scalars
    function blocks(names)
        out = LaneBlock[]
        plans = _LaneCopy[]
        for (k, n) in enumerate(names)
            slot = get(scalars, n, nothing)
            slot === nothing && error(
                "internal error: lanes: the state '$n' of lanes over no index set is not 0-d"
            )
            push!(out, LaneBlock(n, String[], Int[], k - 1))
            push!(plans, _LaneCopy(k - 1, Int[slot], 0))
        end
        return out, plans
    end
    ub, uplan = blocks(writes)
    ab, aplan = blocks(aux_names)
    layout = LaneLayout(ub, ab, String[], length(ub), length(ab))
    return LaneProgram(
        op, String[], chunk, op.f!, op.internal, layout, Vector{Float64}[],
        _LaneGather[], Int[], _LaneGatherPlan[], Vector{Int}[], Vector{Float64}[], Int[],
        uplan, _read_plans(op, ub, uplan), aplan,
        Dict{String, Int}(), op.shared, nothing, String[], String[], true, op.passes,
        Vector{NTuple{3, Int}}[], false, String[], Int[], Vector{String}[]
    )
end

# The lanes `1..n` of lanes over no index set, lane `l` at time `tof(l)`:
# the operator's program at each lane's state in turn, as its whole-domain
# `rhs!` evaluates it.
function _scalar_lane_rhs!(du, lp::LaneProgram, ws::RhsWorkspace, u, aux, p, tof::F, fs, n, L) where {F}
    _prime!(ws, fs)
    U = ws.u
    D = ws.du
    for l in 1:Int(n)
        @inbounds for pl in lp.uread
            U[pl.slot1[1]] = u[pl.offset * L + l]
        end
        @inbounds for pl in lp.acopy
            U[pl.slot1[1]] = aux[pl.offset * L + l]
        end
        _ws_eval!(ws, p, tof(l))
        @inbounds for pl in lp.ucopy
            du[pl.offset * L + l] = D[pl.slot1[1]]
        end
    end
    return du
end

# One compiled lane program: its right-hand side, the live lane buffers it
# reads, its gathers and its build's forcing epoch.
#
# One pass over the equations finds every observed that must be computed over
# the whole domain, with all it reads, so a build is retried once for them.
Base.@nospecializeinfer function _lane_instance(
        @nospecialize(op::RhsProgram), kind::Symbol, S::Vector{String}, chunk::Int; form = :inplace,
        dropped = Set{String}(), inputs::Vector{String} = String[], shapes = _array_shapes(op),
        shares = Set{String}(), scalars = Set{String}(), named = Dict{String, Vector{String}}(), axes = op.shapes,
        placed = Dict{String, Vector{_SharePiece}}(), declared = Dict{String, Vector{String}}()
    )
    whole = Set{String}()
    front = _lane_front(op.front, dropped)
    shapes = filter(kv -> !(first(kv) in dropped), shapes)
    while true
        r = _lane_instance(op, kind, S, chunk, whole, front, shapes; form, inputs, shares, scalars, named, axes, placed, declared)
        r isa _LaneWholeFallback || return r
        issubset(r.names, whole) && error("internal error: lanes: retry found no new whole-domain observeds")
        union!(whole, r.names)
    end
    return
end

Base.@nospecializeinfer function _lane_instance(
        @nospecialize(op::RhsProgram), kind::Symbol, S::Vector{String}, chunk::Int, whole::Set{String},
        front, shapes; form = :inplace, inputs::Vector{String} = String[], shares = Set{String}(),
        scalars = Set{String}(), named = Dict{String, Vector{String}}(), axes = op.shapes,
        placed = Dict{String, Vector{_SharePiece}}(), declared = Dict{String, Vector{String}}()
    )
    index_bufs = Dict{String, Vector{Float64}}(s => zeros(chunk) for s in S)
    tbuf = form === :oop ? nothing : zeros(chunk)
    unshaped = Set{String}(
        n for part in (op.flat.state_variables, op.flat.observed_variables)
            for (n, v) in part if v.shape === nothing && !(n in shares || n in scalars)
    )
    spec = _LaneSpec(
        kind, S, chunk, shapes, index_bufs, _LaneGather[],
        Set{String}(), Dict{String, Vector{String}}(), Dict{String, Int}(),
        _program_sets(op), form === :oop, tbuf, Set{String}(), String[], Set{String}(),
        copy(whole), nothing, unshaped
    )
    spec.inputs = inputs
    spec.shares, spec.scalars = shares, scalars
    spec.named = named
    isempty(shares) && isempty(placed) || (spec.axes = axes)
    spec.placed, spec.declared = placed, declared
    for ps in values(placed), p in ps, (_, m) in p.free
        spec.ext[_placed_set(m)] = m
    end
    spec.ibufs = Vector{Float64}[zeros(chunk) for _ in inputs]
    spec.ishared = Vector{String}[String[] for _ in inputs]
    # The lane-index buffers are live forcing buffers of the build.
    file, model_name, recorded = front
    opts = _relower_options(recorded, _problem_plan(op))
    opts.form = form
    pa = Dict{String, Any}(
        String(k) => v for (k, v) in something(opts.param_arrays, Dict{String, Any}())
    )
    for (s, b) in index_bufs
        pa["__lane_" * s] = b
    end
    tbuf === nothing || (pa["__lane_t"] = tbuf)
    for (k, b) in enumerate(spec.ibufs)
        pa[_lane_input_name(k)] = b
    end
    opts.param_arrays = pa
    cap = _WsCapture()
    built, passes = try
        _capturing_passes() do
            _with_ws_capture(cap) do
                _with_range_spec(spec) do
                    _build_selected(file, model_name, opts)
                end
            end
        end
    catch err
        err isa _LaneWholeFallback && return err
        rethrow()
    end
    f!, _u0, _p, _ts, internal = built
    return (;
        f!, internal, index_bufs = Vector{Float64}[index_bufs[s] for s in S],
        gathers = spec.gathers, params = spec.params, cap, pa, tbuf, tshared = spec.tshared,
        treaders = spec.treaders, ibufs = spec.ibufs, ishared = spec.ishared,
        passes = vcat(_document_records(op.passes), passes),
        geos = spec.geos, lepoch = spec.lepoch, pad_lanes = spec.pad_lanes,
    )
end

"""
    lane_layout(lanes::LaneProgram) -> LaneLayout

The `u`/`aux` lane layout (API_SPEC §5.8, "Lanes"): element `e` of variable `v`
for lane `l` of an `L`-lane batch is at slot `(offset_v + e - 1)·L + l`.
"""
lane_layout(lp::LaneProgram) = lp.layout

parameters(lp::LaneProgram) = lp.shared.params

pass_records(lp::LaneProgram) = lp.passes

rhs_workspace(lp::LaneProgram) = _instantiate(lp.shared)

"""
    lane_inputs(lanes::LaneProgram, L::Integer) -> LaneInputs

Buffers for the non-state inputs of an `L`-lane batch: each lane set's global
index and every pre-gathered array read. Fill them with
[`gather_lane_inputs!`](@ref). Non-affine subscripts with more than 1,048,576
possible lane index tuples are evaluated when gathered and can allocate.
"""
lane_inputs(lp::LaneProgram, L::Integer) =
    LaneInputs(
    [zeros(Int(L)) for _ in lp.index_bufs],
    [zeros(Int(L)) for _ in lp.gathers], Int(L),
    Base.RefValue{Union{Nothing, ForcingSet}}(nothing), lp.shared
)

# The data pre-gathered input `k` reads: the call's forcing buffer, or const
# data.
@inline function _lane_gather_src(lp::LaneProgram, k::Int, fs::ForcingSet)
    slot = @inbounds lp.gather_slots[k]
    return slot == 0 ? (@inbounds lp.gflat[k]) : (@inbounds fs.bufs[slot])
end

# Every pre-gathered input of lanes `c = 1..w`, lane `c` at the cell of lane
# `s0 + c` of `cells` (padding copies the chunk's first cell), stored into
# `bufs[off + k][d0 + c]`: per group of
# gathers that read the same position (`_lane_gather_groups`), the position
# once, then each gather's value there. The first gather of a group is the
# first of the group in gather order, so a subscript that throws raises the
# error the gather-by-gather order raises.
function _lane_gather_chunk!(
        bufs::Vector{Vector{Float64}}, off::Int, lp::LaneProgram, fs::ForcingSet,
        cells::AbstractMatrix, s0::Int, m::Int, w::Int, d0::Int = 0
    )
    @inbounds for grp in lp.ggroups
        k1 = grp[1]
        for c in 1:w
            pos = _lane_gather_pos(lp, k1, cells, s0 + (c <= m ? c : 1))
            for k in grp
                bufs[off + k][d0 + c] = pos == 0 ? 0.0 : _lane_gather_src(lp, k, fs)[pos]
            end
        end
    end
    return nothing
end

# The linear position (from 1) in its source, linear over the source's shape,
# that pre-gathered input `k` reads at the cell of lane `l` of `cells`, whose
# indices are in their sets' ranges (`_lane_check_cells`); 0 where the read is
# 0.0. The subscripts are evaluated in order: one that throws raises its
# error, and the first that resolves outside its axis makes the read 0.0.
function _lane_gather_pos(lp::LaneProgram, k::Int, cells::AbstractMatrix, l::Int)
    gp = @inbounds lp.gplans[k]
    lin = 0
    @inbounds for d in eachindex(gp.subs)
        s = gp.subs[d]
        if s.affine
            i = s.c0
            for j in eachindex(s.rows)
                i += s.coef[j] * Int(cells[s.rows[j], l])
            end
            1 <= i <= gp.dims[d] || (i = _lane_resolve_oob(lp.gathers[k], gp.policy, d, i))
        elseif !s.tabled
            i = _lane_resolve(lp.gathers[k], gp.policy, d, _lane_subscript_eval(lp, k, d, cells, l))
        else
            e = 0
            st = 1
            for j in eachindex(s.rows)
                e += (Int(cells[s.rows[j], l]) - 1) * st
                st *= s.exts[j]
            end
            i = Int(s.table[e + 1])
            i < 0 && _lane_subscript_throw(lp, k, d, cells, l)
        end
        i == 0 && return 0
        lin += (i - 1) * gp.strides[d]
    end
    return lin + 1
end

# Subscript `d` of pre-gathered input `k` at the cell of lane `l`, evaluated
# (not resolved on its axis): a subscript too large to table, or one whose
# table says it throws here.
@noinline function _lane_subscript_eval(lp::LaneProgram, k::Int, d::Int, cells, l::Int)
    g = lp.gathers[k]
    env = Dict{String, Int}(lp.params)
    for (v, row) in g.vars
        env[v] = Int(cells[row, l])
    end
    return _eval_const_int(g.subs[d], env, g.consts)::Int
end

# A subscript whose evaluation throws at this cell: raise its error.
@noinline function _lane_subscript_throw(lp::LaneProgram, k::Int, d::Int, cells, l::Int)
    _lane_subscript_eval(lp, k, d, cells, l)
    g = lp.gathers[k]
    return error("internal error: lanes: the subscript $d of the pre-gathered read of '$(g.name)' threw at build but not now")
end

# Every index of lanes `1..n` of `cells` in its lane set's range.
function _lane_check_cells(lp::LaneProgram, cells::AbstractMatrix, n::Integer, call::String)
    @inbounds for l in 1:Int(n), k in eachindex(lp.exts)
        v = cells[k, l]
        1 <= v <= lp.exts[k] || _lane_cell_out_of_range(lp, call, k, l, v)
    end
    return nothing
end
@noinline _lane_cell_out_of_range(lp::LaneProgram, call, k, l, v) = throw(
    ArgumentError(
        "$call: cells[$k, $l] = $v is outside the lane set '$(lp.sets[k])' " *
            "(1..$(lp.exts[k]))"
    )
)

"""
    gather_lane_inputs!(li::LaneInputs, lanes::LaneProgram, p, t, fs, cells, n) -> li

Fill `li` for the first `n` lanes of `cells` (an `Int32` `[D, L]` matrix, rows in
the program's lane-set order); lanes past `n` take lane `n`'s inputs. `li` must
come from [`lane_inputs`](@ref)`(lanes, L)` and `fs` be a [`ForcingSet`](@ref)
of `lanes`. A gather that throws leaves `li` holding no gather, so `rhs!`
refuses it until a gather finishes.
"""
function gather_lane_inputs!(
        li::LaneInputs, lp::LaneProgram, p, t, fs::ForcingSet,
        cells::AbstractMatrix, n::Integer
    )
    li.owner === lp.shared || throw(
        ArgumentError(
            "gather_lane_inputs!: the lane inputs were made by lane_inputs of another program"
        )
    )
    _check_forcing_set(lp.shared.slots, fs, "gather_lane_inputs!")
    L = li.L
    size(cells, 1) == length(lp.sets) || throw(
        DimensionMismatch(
            "gather_lane_inputs!: `cells` has $(size(cells, 1)) rows; the lane sets are " *
                join(lp.sets, ", ")
        )
    )
    size(cells, 2) == L || throw(
        DimensionMismatch(
            "gather_lane_inputs!: `cells` has $(size(cells, 2)) lanes; the inputs hold $L"
        )
    )
    1 <= n <= L || throw(
        DimensionMismatch(
            "gather_lane_inputs!: n = $n lanes of an L = $L batch"
        )
    )
    _lane_check_cells(lp, cells, n, "gather_lane_inputs!")
    li.fs[] = nothing
    for l in 1:L
        src = min(l, Int(n))
        for k in eachindex(li.index)
            li.index[k][l] = Float64(cells[k, src])
        end
        _lane_gather_chunk!(li.gathered, 0, lp, fs, cells, src - 1, 1, 1, l - 1)
    end
    li.fs[] = fs
    return li
end

function _lane_check(lp::LaneProgram, ws::RhsWorkspace, du, u, aux, p, cells, n)
    _check_workspace(lp.shared, ws)
    _check_parameters(lp.shared, p, "rhs!")
    L = size(cells, 2)
    size(cells, 1) == length(lp.sets) || throw(
        DimensionMismatch(
            "rhs!: `cells` has $(size(cells, 1)) rows; the lane sets are $(join(lp.sets, ", "))"
        )
    )
    # A lane count out of range is a length, as in `gather_lane_inputs!`.
    (1 <= n <= L) || throw(DimensionMismatch("rhs!: n = $n lanes of an L = $L batch"))
    _lane_check_cells(lp, cells, n, "rhs!")
    length(u) == lp.layout.n_u * L || throw(
        DimensionMismatch(
            "rhs!: `u` has $(length(u)) elements; the lane layout needs $(lp.layout.n_u * L)"
        )
    )
    length(aux) == lp.layout.n_aux * L || throw(
        DimensionMismatch(
            "rhs!: `aux` has $(length(aux)) elements; the lane layout needs $(lp.layout.n_aux * L)"
        )
    )
    length(du) == lp.layout.n_u * L || throw(
        DimensionMismatch(
            "rhs!: `du` has $(length(du)) elements; the lane layout needs $(lp.layout.n_u * L)"
        )
    )
    return L
end

# The lanes of a chunk of `m` active lanes whose inputs a call writes: the
# active ones, or all `C` on the first call or when a section evaluates
# inactive lanes. In that case all preceding fills also cover the padding.
@inline _lane_width(lp::LaneProgram, ws::RhsWorkspace, m::Int) =
    (lp.pad_lanes || ws.glanes == 0) ? lp.C : m

# When a chunk's lanes hold other cells than the workspace's last chunk (or
# another number of them), the values of the lane cadence tier, which read the
# lanes' cells, are filled again (rhs_assembly.jl): bump the lane epoch.
@inline function _lane_cells_moved!(ws::RhsWorkspace, moved::Bool)
    moved && ws.lepoch !== nothing && _bump_epoch!(ws.lepoch)
    return nothing
end

# Set the workspace's geometry tables to `w` active lanes (range_hooks.jl,
# "The active lanes of a lane program's call").
function _lane_geometry!(lp::LaneProgram, ws::RhsWorkspace, w::Int)
    ws.glanes == w && return nothing
    @inbounds for k in eachindex(lp.geo)
        g = ws.gbufs[k]
        for (pos, kind, v) in lp.geo[k]
            g[pos] = kind == _CG_LANE_LAST ? v + w - 1 : kind == _CG_LANE_LEN ? w : v * w
        end
    end
    ws.glanes = w
    return nothing
end

# Run lanes `s0+1 … s0+m` of the batch through the program, after its lane
# buffers hold the inputs of its first `w` lanes (`_lane_width`).
function _lane_chunk!(
        du, lp::LaneProgram, ws::RhsWorkspace, u, aux, p, t, L::Int,
        s0::Int, m::Int, w::Int
    )
    _lane_load!(ws.u, lp.uread, u, L, s0, m, w)
    _lane_load!(ws.u, lp.acopy, aux, L, s0, m, w)
    # The lane buffers are per-call inputs: no memoized value reads one
    # (`_range_lane_inputs`), so a chunk leaves every cadence stamp standing.
    _lane_geometry!(lp, ws, w)
    _ws_eval!(ws, p, t)
    _lane_store!(du, lp.ucopy, ws.du, L, s0, m)
    return nothing
end

# Lanes `s0+1 … s0+m` of the batch buffer `buf` into the workspace's state `U`,
# whose first `w` lanes are filled: a padding lane copies the chunk's first.
function _lane_load!(U, plans::Vector{_LaneCopy}, buf, L::Int, s0::Int, m::Int, w::Int)
    for pl in plans
        @inbounds for e in eachindex(pl.slot1)
            base = (pl.offset + e - 1) * L + s0
            s1 = pl.slot1[e]
            for c in 1:w
                U[s1 + (c - 1) * pl.lstride] = buf[base + (c <= m ? c : 1)]
            end
        end
    end
    return nothing
end

# The workspace's output `D` into lanes `s0+1 … s0+m` of the batch buffer `du`.
function _lane_store!(du, plans::Vector{_LaneCopy}, D, L::Int, s0::Int, m::Int)
    for pl in plans
        @inbounds for e in eachindex(pl.slot1)
            base = (pl.offset + e - 1) * L + s0
            s1 = pl.slot1[e]
            for c in 1:m
                du[base + c] = D[s1 + (c - 1) * pl.lstride]
            end
        end
    end
    return nothing
end

"""
    rhs!(du, lanes::LaneProgram, ws, u, aux, p, t, fs::ForcingSet, cells, n) -> du
    rhs!(du, lanes::LaneProgram, ws, u, aux, p, t, li::LaneInputs, cells, n) -> du

Evaluate the first `n` lanes of an `L`-lane batch (API_SPEC §5.8, "Lanes"):
`u`, `aux`, `du` in [`lane_layout`](@ref), `cells` an `[D, L]` matrix of global
indices (rows in the lane-set order). The second form takes every pre-gathered
input from `li` ([`gather_lane_inputs!`](@ref)) instead of gathering it here,
and evaluates against the forcing set `li` was gathered from. Every per-call
buffer is the workspace's: reentrant across distinct workspaces.

A program built with `inputs` ([`lanes`](@ref)) reads each lane's values of
those parameters from column `l` of the keyword `inputs`, a matrix with a row
per name and at least `n` columns; without it every lane has the values of `p`.
With it the entries of `p` for those parameters are not read, so a caller may
put NaN there.
The exception is an observed of such a parameter that has no per-lane form,
evaluated once per call at `p`: every lane's value must then be the one in `p`, or the call throws
an `ArgumentError` naming the observed.
"""
function rhs!(
        du::AbstractVector, lp::LaneProgram, ws::RhsWorkspace, u::AbstractVector,
        aux::AbstractVector, p, t::Real, fs::ForcingSet, cells::AbstractMatrix, n::Integer; inputs = nothing
    )
    L = _lane_check(lp, ws, du, u, aux, p, cells, n)
    _lane_check_inputs(lp, p, inputs, n)
    return _lane_rhs!(du, lp, ws, u, aux, p, _ -> Float64(t), fs, cells, n, L, _LaneValues(lp, p, inputs))
end

# Each lane's values of the program's `inputs`: column `l` of `values`, or those
# of the parameter vector when a call gives none.
struct _LaneValues{P, M <: Union{Nothing, AbstractMatrix}}
    p::P
    slots::Vector{Int}
    values::M
end
_LaneValues(lp::LaneProgram, p, values) = _LaneValues(p, lp.islots, values)
@inline _lane_value_of(v::_LaneValues, k::Int, l::Int) =
    Float64(v.values === nothing ? v.p[v.slots[k]] : v.values[k, l])

# `inputs` for lanes `1..n`: a row per name of the program's `inputs`, and the
# values of `p` where an observed of the parameter is evaluated once per call.
function _lane_check_inputs(lp::LaneProgram, p, inputs, n)
    inputs === nothing && return nothing
    K = length(lp.inputs)
    (size(inputs, 1) == K && size(inputs, 2) >= n) || throw(
        DimensionMismatch(
            "rhs!: `inputs` is $(size(inputs, 1)) by $(size(inputs, 2)); the program has $K " *
                "inputs of a lane" * (K == 0 ? "" : " ($(join(lp.inputs, ", ")))") * " and the call $n lanes"
        )
    )
    for k in 1:K
        names = lp.ishared[k]
        isempty(names) && continue
        whole = Float64(p[lp.islots[k]])
        all(l -> Float64(inputs[k, l]) === whole, 1:n) || throw(
            ArgumentError(
                "rhs!: a lane's '$(lp.inputs[k])' differs from the parameter vector's, but the " *
                    "observed(s) $(join(("'$x'" for x in names), ", ")) depend on it and have no " *
                    "per-lane form, so the lane program evaluates them once per call; give every " *
                    "lane the parameter vector's value"
            )
        )
    end
    return nothing
end

# The lanes `1..n` in chunks of the program's `C` lanes, lane `l` at time
# `tof(l)`; a padding lane copies the chunk's first active lane, including
# its time.
function _lane_rhs!(du, lp::LaneProgram, ws::RhsWorkspace, u, aux, p, tof::F, fs::ForcingSet, cells, n, L, vals::V) where {F, V <: _LaneValues}
    lp.scalar && return _scalar_lane_rhs!(du, lp, ws, u, aux, p, tof, fs, n, L)
    _prime!(ws, fs)
    C = lp.C
    ni = length(lp.index_bufs)
    lb = ws.lbufs
    tb = lp.tbuf === nothing ? nothing : lb[end]
    ng, np = ni + length(lp.gathers), length(lp.inputs)
    for s0 in 0:C:(n - 1)
        m = min(C, n - s0)
        w = _lane_width(lp, ws, m)
        moved = w != ws.glanes
        for c in 1:w
            l = s0 + (c <= m ? c : 1)
            for k in 1:ni
                v = Float64(cells[k, l])
                moved |= lb[k][c] != v
                lb[k][c] = v
            end
            tb === nothing || (tb[c] = tof(l))
            for k in 1:np
                lb[ng + k][c] = _lane_value_of(vals, k, l)
            end
        end
        _lane_cells_moved!(ws, moved)
        _lane_gather_chunk!(lb, ni, lp, fs, cells, s0, m, w)
        _lane_chunk!(du, lp, ws, u, aux, p, tof(s0 + 1), L, s0, m, w)
    end
    return du
end

function rhs!(
        du::AbstractVector, lp::LaneProgram, ws::RhsWorkspace, u::AbstractVector,
        aux::AbstractVector, p, t::Real, li::LaneInputs, cells::AbstractMatrix, n::Integer; inputs = nothing
    )
    L = _lane_check(lp, ws, du, u, aux, p, cells, n)
    _lane_check_inputs(lp, p, inputs, n)
    return _lane_gathered_rhs!(du, lp, ws, u, aux, p, _ -> Float64(t), li, n, L, _LaneValues(lp, p, inputs))
end

# The pre-gathered form of `_lane_rhs!`: every lane input from `li`, lane `l`
# at time `tof(l)` and a padding lane copying the chunk's first lane.
function _lane_gathered_rhs!(
        du, lp::LaneProgram, ws::RhsWorkspace, u, aux, p, tof::F, li::LaneInputs, n, L,
        vals::V
    ) where {F, V <: _LaneValues}
    li.owner === lp.shared || throw(
        ArgumentError(
            "rhs!: the lane inputs were made by lane_inputs of another program"
        )
    )
    li.L == L || throw(DimensionMismatch("rhs!: the lane inputs hold $(li.L) lanes; the batch has $L"))
    fs = li.fs[]
    fs === nothing && throw(
        ArgumentError(
            "rhs!: the lane inputs hold no gather (gather_lane_inputs! was never called, or " *
                "its last call threw)"
        )
    )
    lp.scalar && return _scalar_lane_rhs!(du, lp, ws, u, aux, p, tof, fs, n, L)
    _prime!(ws, fs)
    C = lp.C
    ni = length(lp.index_bufs)
    lb = ws.lbufs
    tb = lp.tbuf === nothing ? nothing : lb[end]
    ng, np = ni + length(lp.gathers), length(lp.inputs)
    for s0 in 0:C:(n - 1)
        m = min(C, n - s0)
        w = _lane_width(lp, ws, m)
        moved = w != ws.glanes
        for c in 1:w
            l = s0 + (c <= m ? c : 1)
            for k in 1:ni
                v = li.index[k][l]
                moved |= lb[k][c] != v
                lb[k][c] = v
            end
            for k in eachindex(lp.gathers)
                lb[ni + k][c] = li.gathered[k][l]
            end
            tb === nothing || (tb[c] = tof(l))
            for k in 1:np
                lb[ng + k][c] = _lane_value_of(vals, k, l)
            end
        end
        _lane_cells_moved!(ws, moved)
        _lane_chunk!(du, lp, ws, u, aux, p, tof(s0 + 1), L, s0, m, w)
    end
    return du
end

"""
    rhs!(du, lanes::LaneProgram, ws, u, aux, p, ts::AbstractVector, fs::ForcingSet, cells, n) -> du

Each lane at its own time (U19): lane `l ≤ n` evaluates at `ts[l]`, and its
value equals the whole-domain program's at `cells[:, l]` and time `ts[l]`,
bit for bit, whatever the other lanes' times. `ts` holds at least `n` and at
most `L` times. Each internal padding lane copies the first lane of its chunk.

One pass over the batch, whatever its times: the lane program reads `t` from a
lane buffer of times, and every 0-d observed that depends on `t` is computed
per lane ([`_range_promote_model`](@ref)). With equal times the call equals
the one-time call. An observed of `t` that carries no lane set is evaluated
once per call, at one time: when the state equations read one, the times of
lanes `1..n` must be equal, or the call throws an `ArgumentError` naming it.
"""
function rhs!(
        du::AbstractVector, lp::LaneProgram, ws::RhsWorkspace, u::AbstractVector,
        aux::AbstractVector, p, ts::AbstractVector{<:Real}, fs::ForcingSet,
        cells::AbstractMatrix, n::Integer; inputs = nothing
    )
    L = _lane_check(lp, ws, du, u, aux, p, cells, n)
    _lane_check_inputs(lp, p, inputs, n)
    _lane_check_times(lp, ts, n, L)
    return _lane_rhs!(du, lp, ws, u, aux, p, l -> Float64(ts[l]), fs, cells, n, L, _LaneValues(lp, p, inputs))
end

"""
    rhs!(du, lanes::LaneProgram, ws, u, aux, p, ts::AbstractVector, li::LaneInputs, cells, n) -> du

The pre-gathered call ([`gather_lane_inputs!`](@ref)) with each lane at its
own time: as the call with a time per lane and a forcing set, every
non-state input taken from `li`.
"""
function rhs!(
        du::AbstractVector, lp::LaneProgram, ws::RhsWorkspace, u::AbstractVector,
        aux::AbstractVector, p, ts::AbstractVector{<:Real}, li::LaneInputs,
        cells::AbstractMatrix, n::Integer; inputs = nothing
    )
    L = _lane_check(lp, ws, du, u, aux, p, cells, n)
    _lane_check_inputs(lp, p, inputs, n)
    _lane_check_times(lp, ts, n, L)
    return _lane_gathered_rhs!(du, lp, ws, u, aux, p, l -> Float64(ts[l]), li, n, L, _LaneValues(lp, p, inputs))
end

# `ts` for lanes `1..n` of an `L`-lane batch: at least `n` and at most `L`
# times, a program built with a time per lane, and equal times when an
# observed of `t` is evaluated once per call.
function _lane_check_times(lp::LaneProgram, ts, n, L)
    n <= length(ts) <= L || throw(
        DimensionMismatch("rhs!: $(length(ts)) times for n = $n lanes of an L = $L batch")
    )
    lp.tbuf === nothing && !lp.scalar && throw(
        ArgumentError("rhs!: this lane program was built without a time per lane")
    )
    if !isempty(lp.tshared) && any(l -> ts[l] != ts[1], 2:n)
        quoted(names) = join(("'$x'" for x in names), ", ")
        readers = isempty(lp.treaders) ? "" : " (read by $(quoted(lp.treaders)))"
        throw(
            ArgumentError(
                "rhs!: the lanes' times differ, but the observed(s) " *
                    quoted(lp.tshared) * readers * " depend on `t` and have " *
                    "no per-lane form (no lane set, or a read of another cell), so the lane " *
                    "program evaluates them once per call at one time; give every lane the " *
                    "same time"
            )
        )
    end
    return nothing
end

# ---------------------------------------------------------------------------
# A time per lane (U19): 0-d observeds of `t` computed per lane.

_range_promote_model(spec, model, index_sets) = (model, index_sets)

"""
    _range_name_faq_axes(spec::_LaneSpec, model, index_sets) -> model

An observed declared with no shape whose one definition is an array `faq` over
intervals `[1, n]` (the planner's derivative observeds, `_dt_x`) takes, at
shape promotion, an anonymous interval index set (`x__r`) for each axis
whose output index does not name a matching set. In a lane build each such
anonymous axis takes instead the one index
set of the axis's extent the `faq` body reads its output index along as a
subscript of a variable whose axes are known; those sets become the
observed's shape and its `faq`'s ranges, so one along a lane set is computed
per lane (and, when it depends on `t`, at each lane's own time) like a
declared array observed. The extents are unchanged, so the values are: a lane
equals the whole-domain program at its cell bit for bit. An axis the body
reads along no such set (an offset subscript alone, a bare loop index, the
planner's Jacobian column index), or along two, keeps its anonymous set, as
in Rust, without keeping the other axes from their names; an observed none of
whose axes has a name is left as it is, and so is every axis of an observed
with two definitions, which the validator reports.

A shapeless producer over mixed ranges gets its shape here as well. Its named
ranges supply their own axes, and an inline range cannot reuse one of those
axes. Any synthetic axes are added to the lane build's index-set registry.
"""
function _range_name_faq_axes(spec::_LaneSpec, model, index_sets)
    named(s) = haskey(spec.ext, s)
    function extent(s)
        named(s) && return spec.ext[s]
        is = get(index_sets, s, nothing)
        return is isa IndexSet && is.size !== nothing ? Int(is.size) : nothing
    end
    axes = Dict{String, Vector{String}}()
    for (n, v) in model.variables
        _is_array_shape(v.shape) && all(named, v.shape) && (axes[n] = String[v.shape...])
    end
    # The defining equation of each observed declared with no shape and
    # defined once.
    defs = Dict{String, Int}()
    twice = Set{String}()
    for (k, eq) in enumerate(model.equations)
        eq.lhs isa VarExpr || continue
        n = (eq.lhs::VarExpr).name
        v = get(model.variables, n, nothing)
        (v === nothing || !(v.shape === nothing || n in spec.unshaped)) && continue
        haskey(defs, n) && push!(twice, n)
        defs[n] = k
    end
    names = Set{String}(n for n in keys(defs) if !(n in twice))
    found = Dict{String, Tuple{Vector{String}, OpExpr}}()
    # In dependency order, as Rust's observed rules are: an observed's axes
    # are named once those of every observed it reads are.
    order = String[]
    seen = Set{String}()
    function visit(n)
        n in seen && return
        push!(seen, n)
        for r in sort!(collect(_referenced_var_names(model.equations[defs[n]].rhs)))
            r in names && visit(r)
        end
        push!(order, n)
        return
    end
    foreach(visit, sort!(collect(names)))
    shapes = Dict{String, Vector{String}}(
        k => String[v.shape...] for (k, v) in model.variables if _is_array_shape(v.shape)
    )
    arrayvars = Set{String}(keys(shapes))
    # Anonymous axes align positionally across elementwise operands.
    anonymous = Dict{Tuple{Int, Int}, String}()
    # The positions of a shaped observed's axes that come from inline ranges.
    # Their index-set names are the pass's choice, not the document's.
    inline = Dict{String, Set{Int}}()
    for n in order
        haskey(axes, n) && continue
        r = _range_faq_output_sets(
            spec, model.equations[defs[n]].rhs, axes, extent, model.variables[n].shape,
            n, index_sets, anonymous
        )
        if r === nothing
            model.variables[n].shape === nothing || continue
            rhs = model.equations[defs[n]].rhs
            refs = _referenced_var_names(rhs)
            any(r -> haskey(found, r), refs) || continue
            aligned = _range_align_inline_axes(spec, refs, shapes, inline, extent)
            r = _range_lift_downstream(rhs, aligned, arrayvars)
            r === nothing && continue
            inline[n] = Set{Int}(
                d for (d, s) in enumerate(r[1]) if !(s in spec.sets) && all(refs) do ref
                        sh = get(aligned, ref, nothing)
                        sh === nothing || length(sh) != length(r[1]) || d in get(inline, ref, ())
                end
            )
        else
            rd = _ranges_dict(model.equations[defs[n]].rhs)
            inline[n] = Set{Int}(
                d for (d, o) in enumerate(_output_idx_strings(r[2]))
                    if _lane_range_set(rd[o]) === nothing && !(r[1][d] in spec.sets)
            )
        end
        axes[n] = shapes[n] = r[1]
        push!(arrayvars, n)
        found[n] = r
    end
    isempty(found) && return model
    vars = copy(model.variables)
    eqs = copy(model.equations)
    for (n, (sh, F)) in found
        vars[n] = reconstruct(model.variables[n]; shape = sh)
        eq = eqs[defs[n]]
        eqs[defs[n]] = Equation(eq.lhs, F; _comment = eq._comment)
    end
    return reconstruct(model; variables = vars, equations = eqs)
end

# `shapes` with the inline axes of the operands `refs` named alike: elementwise
# operands align by position, so an inline axis takes the name another operand
# has there for the same extent, that of a declared axis first. Never a lane
# set's name, nor one the operand already has: either would tie the axis to
# another one.
function _range_align_inline_axes(spec::_LaneSpec, refs, shapes, inline, extent)
    names = sort!(String[r for r in refs if haskey(shapes, r)])
    any(r -> !isempty(get(inline, r, ())), names) || return shapes
    chosen = Dict{Tuple{Int, Int, Int}, String}()
    for fixed in (true, false), r in names, (d, s) in enumerate(shapes[r])
        fixed == (d in get(inline, r, ())) && continue
        s in spec.sets && continue
        n = extent(s)
        n === nothing || get!(chosen, (length(shapes[r]), d, n), s)
    end
    # Inference and lifting only look up operands of this expression.
    out = Dict(r => shapes[r] for r in names)
    for r in names, d in get(inline, r, ())
        s = get(chosen, (length(out[r]), d, extent(out[r][d])), out[r][d])
        s in out[r] && continue
        out[r] = copy(out[r])
        out[r][d] = s
    end
    return out
end

# The shape and lifted definition of the unshaped observed `n` whose
# elementwise definition `rhs` reads an observed the pass has just shaped
# (`found`), or `nothing`. Shape promotion saw that observed without a shape,
# so it could neither shape nor lift what reads it.
function _range_lift_downstream(rhs, shapes, arrayvars)
    _contains_template_reference(rhs) && return nothing
    shape = _infer_expr_shape(rhs, shapes)
    isempty(shape) && return nothing
    lifted = _lift_to_faq(rhs, shape, arrayvars, shapes)
    return shape, lifted
end

# The index set of each output axis of the array `faq` `body` and the `faq`
# ranging over them, or `nothing` when `body` is no array `faq`, repeats an
# output index (a diagonal, not an array of that rank), or no axis has such a
# set (`_range_name_faq_axes`). An axis with none keeps its anonymous set of
# the promoted shape `promoted` (`x__r`) and its range, as Rust's
# `faq_output_sets` leaves it anonymous without obscuring the named axes; with
# no promoted shape, mixed ranges can supply a new anonymous axis.
function _range_faq_output_sets(spec::_LaneSpec, body, axes, extent, promoted, name, index_sets, anonymous)
    (body isa OpExpr && _is_faq_op((body::OpExpr).op)) || return nothing
    F = body::OpExpr
    outs = _output_idx_strings(F)
    (isempty(outs) || length(outs) != length(F.output_idx) || !allunique(outs)) &&
        return nothing
    F.expr_body === nothing && return nothing
    rd = _ranges_dict(F)
    inline_axes = promoted === nothing ? _inline_producer_axes(F) : nothing
    named_axes = Set{String}()
    if inline_axes !== nothing
        union!(named_axes, (s for (_, s) in inline_axes if s isa String))
    end
    mixed = !isempty(named_axes)
    sets = String[]
    newr = Dict{String, Any}(rd)
    for (d, o) in enumerate(outs)
        r = get(rd, o, nothing)
        r === nothing && return nothing
        set = _lane_range_set(r)
        set !== nothing && (mixed || haskey(spec.ext, set)) && (push!(sets, set); continue)
        hi = if set !== nothing
            extent(set)
        elseif mixed
            _inline_axis_extent(r)
        elseif r isa AbstractVector && length(r) == 2 && _lane_int(r[1]) == 1
            _lane_int(r[2])
        else
            nothing
        end
        hi === nothing && return nothing
        axis = promoted !== nothing && length(promoted) == length(outs) ? promoted[d] : nothing
        if mixed && !(o in named_axes)
            is = get(index_sets, o, nothing)
            is isa IndexSet && is.kind == "interval" && is.size == hi && (axis = o)
        end
        if axis !== nothing && get(spec.ext, axis, nothing) == hi
            push!(sets, axis)
            newr[o] = IndexSetRef(axis)
            continue
        end
        read = filter!(
            s -> !(o in named_axes) && !(s in named_axes) && extent(s) == hi,
            _range_subscript_sets!(Set{String}(), F.expr_body, o, axes)
        )
        if length(read) == 1
            push!(sets, only(read))
            newr[o] = IndexSetRef(only(read))
        elseif axis !== nothing
            push!(sets, axis)
            mixed && (newr[o] = Any[1, hi])
        elseif mixed
            anon = get!(anonymous, (d, hi)) do
                key = string(name, "__", o)
                while haskey(index_sets, key)
                    key *= "_"
                end
                index_sets[key] = IndexSet("interval"; size = hi)
                key
            end
            push!(sets, anon)
            newr[o] = Any[1, hi]
        else
            return nothing
        end
    end
    any(s -> haskey(spec.ext, s), sets) || return nothing
    return sets, reconstruct(F; ranges = newr)
end

# The index sets axis `d` of the rank-`rank` array `base` runs along: a
# variable's recorded axis; for an array `faq` (the lifted form
# `index(faq{r…}, o…)`) the set its output index there runs over, or the sets
# its body reads that index along; for a `makearray` those of each region
# value (an array `faq` region value carries its region's axes, esm-spec
# §4.3.2), so an observed assembled from regions keeps the axes its values
# read along. The Rust binding's `array_axis_sets` is the same rule.
function _range_array_axis_sets!(out::Set{String}, base, d::Int, rank::Int, axes)
    if base isa VarExpr
        a = get(axes, (base::VarExpr).name, nothing)
        (a !== nothing && d <= length(a)) && push!(out, a[d])
    elseif base isa OpExpr && _is_faq_op((base::OpExpr).op)
        G = base::OpExpr
        gouts = _output_idx_strings(G)
        length(gouts) == rank || return out
        set = _lane_range_set(get(_ranges_dict(G), gouts[d], nothing))
        if set !== nothing
            push!(out, set)
        elseif G.expr_body !== nothing
            _range_subscript_sets!(out, G.expr_body, gouts[d], axes)
        end
    elseif base isa OpExpr && (base::OpExpr).op == "makearray" && (base::OpExpr).values !== nothing
        foreach(v -> _range_array_axis_sets!(out, v, d, rank, axes), (base::OpExpr).values)
    end
    return out
end

# The index sets a definition's right-hand side `e` reads along its axis `d`:
# those of its loop there, whichever set that is `from`, of each region of a
# `makearray`, or of each elementwise operand's axis there. An operand that is a
# variable aligns by the sets it is declared over (`declared`, esm-spec §4.3.4),
# as the result does (`own`), and any other by position.
function _lane_definition_axis_sets!(out::Set{String}, e, d::Int, own::Vector{String}, declared, axes)
    if e isa VarExpr
        sh = get(declared, e.name, nothing)
        sh === nothing && return out
        at = sh == own ? d : count(==(own[d]), own) == 1 ? findfirst(==(own[d]), sh) : nothing
        return at === nothing ? out : _range_array_axis_sets!(out, e, at, length(sh), axes)
    end
    e isa OpExpr || return out
    o = e::OpExpr
    if _is_faq_op(o.op)
        outs = _output_idx_strings(o)
        length(outs) == length(own) && o.expr_body !== nothing &&
            _range_subscript_sets!(out, o.expr_body, outs[d], axes)
    elseif o.op == "makearray"
        _range_array_axis_sets!(out, o, d, length(own), axes)
    elseif o.op != "index"
        foreach_child(c -> _lane_definition_axis_sets!(out, c, d, own, declared, axes), o)
    end
    return out
end

# The axes of the observeds of a state that are declared over index sets of
# their own (a derivative's shared factors, over sets named by their lengths),
# named for the lanes: a subscript is a position, so such an axis that the
# definition reads an array along, over one lane set of its length, is that lane
# set's, and the observed is read and computed at the lane's own cell. `:cells`
# lanes have no other form for it. Columns can hold the whole axis where no
# state's array is read along it, so there only those count. The Rust binding's
# `name_lane_axes` is the same rule. `shapes` holds the states'.
#
# An observed of `t` and no state that `:cells` lanes can hold whole this way is
# named too, so that a call computes it at its cells and not over the domain; a
# reader that needs other cells has it computed whole as ever (`spec.whole`).
#
# Returns those axes and every array's, those of the other observeds of no state
# named alike: they keep their own in the build, as no lane computes them.
# `_program_axes(op)`: the index sets every array of `op` is declared over.
Base.@nospecializeinfer function _lane_named_axes(
        @nospecialize(op::RhsProgram), kind::Symbol, S::Vector{String}, shapes
    )
    named = Dict{String, Vector{String}}()
    isempty(S) && return named, op.shapes
    declared = _program_axes(op)
    per_lane = union!(Set{String}(keys(shapes)), vcat(op.writes, op.aux_names))
    of_time = Set{String}(["t"])
    known = kind === :cells ? merge(declared, shapes) : copy(shapes)
    defs = Dict{String, Equation}()
    for eq in _tpl_augmented_equations(op.flat.equations, op.flat.template_registry)
        (_d_target(eq.lhs) === nothing && !_is_ic_node(eq.lhs)) || continue
        n = _lane_def_name(eq.lhs)
        n === nothing || haskey(shapes, n) || (defs[n] = eq)
    end
    any(n -> haskey(declared, n) && !all(in(S), declared[n]), keys(defs)) || return named, declared
    ext = _program_sets(op)
    seen = Set{String}()
    function visit(n)
        n in seen && return
        push!(seen, n)
        eq = defs[n]
        reads = _referenced_var_names(eq.rhs)
        for r in sort!(collect(reads))
            haskey(defs, r) && visit(r)
        end
        of_state = any(in(per_lane), reads)
        of_state && push!(per_lane, n)
        timed = any(in(of_time), reads)
        timed && push!(of_time, n)
        own = get(declared, n, String[])
        (isempty(own) || !(of_state || kind === :cells)) && return
        axes = copy(own)
        for (d, s) in enumerate(own)
            (s in S || !haskey(ext, s)) && continue
            at = _lane_def_axis(eq.lhs, d)
            at === nothing && continue
            found = _lane_definition_axis_sets!(Set{String}(), eq.rhs, at, own, declared, known)
            filter!(x -> x in S && ext[x] == ext[s], found)
            length(found) == 1 && !(only(found) in axes) && (axes[d] = only(found))
        end
        known[n] = axes
        axes != own && (of_state || (timed && all(in(S), axes))) && (named[n] = axes)
        return
    end
    foreach(visit, sort!(collect(keys(defs))))
    return named, merge(declared, known)
end

Base.@nospecializeinfer function _program_axes(@nospecialize(op::RhsProgram))
    declared = copy(op.shapes)
    for part in (op.flat.state_variables, op.flat.observed_variables, op.flat.parameters), (n, v) in part
        _is_array_shape(v.shape) && get!(() -> String[string(s) for s in v.shape], declared, n)
    end
    return declared
end

# The axis of a definition's right-hand side that is axis `d` of the array its
# left-hand side `lhs` names, or `nothing`.
function _lane_def_axis(lhs, d::Int)
    lhs isa OpExpr && _is_faq_op((lhs::OpExpr).op) || return d
    body = (lhs::OpExpr).expr_body
    (body isa OpExpr && length((body::OpExpr).args) > d) || return nothing
    x = (body::OpExpr).args[d + 1]
    return x isa VarExpr ? findfirst(==((x::VarExpr).name), _output_idx_strings(lhs::OpExpr)) : nothing
end

# `model` with the axes `spec.named`: of each such observed's shape and of the
# output loops of its definition that run over the set an axis had. Elementwise
# operands align by the names they are declared with (esm-spec §4.3.4), so an
# elementwise definition of or over such an observed takes its loops first.
function _lane_named_model(spec::_LaneSpec, model)
    isempty(spec.named) && return model
    vars = copy(model.variables)
    shapes = Dict{String, Vector{String}}(
        k => String[string(s) for s in v.shape] for (k, v) in vars if _is_array_shape(v.shape)
    )
    arrays = Set{String}(keys(shapes))
    function looped(eq)
        eq.lhs isa VarExpr && haskey(shapes, (eq.lhs::VarExpr).name) || return eq.rhs
        rhs = eq.rhs
        rhs isa OpExpr && (_is_faq_op(rhs.op) || rhs.op in ("makearray", "index")) && return rhs
        _anyof(in(keys(spec.named)), _referenced_var_names(rhs)) || return rhs
        return _lift_to_faq(rhs, shapes[(eq.lhs::VarExpr).name], arrays, shapes)
    end
    old = Dict{String, Vector{String}}()
    for (n, sh) in spec.named
        v = get(vars, n, nothing)
        (v === nothing || !_is_array_shape(v.shape)) && continue
        old[n] = String[v.shape...]
        vars[n] = reconstruct(v; shape = sh)
    end
    eqs = map(model.equations) do eq
        rhs = looped(eq)
        n = _d_target(eq.lhs) === nothing ? _lane_def_name(eq.lhs) : nothing
        if n === nothing || !haskey(old, n)
            return rhs === eq.rhs ? eq : Equation(eq.lhs, rhs; _comment = eq._comment)
        end
        renamed(e) = _lane_renamed_loops(e, old[n], spec.named[n])
        return Equation(renamed(eq.lhs), renamed(rhs); _comment = eq._comment)
    end
    return reconstruct(model; variables = vars, equations = eqs)
end

function _lane_renamed_loops(e, old::Vector{String}, new::Vector{String})
    (e isa OpExpr && _is_faq_op((e::OpExpr).op)) || return e
    F = e::OpExpr
    outs = _output_idx_strings(F)
    length(outs) == length(old) || return e
    ranges = Dict{String, Any}(_ranges_dict(F))
    for (o, a, b) in zip(outs, old, new)
        a != b && haskey(ranges, o) && _lane_range_set(ranges[o]) == a && (ranges[o] = IndexSetRef(b))
    end
    return reconstruct(F; ranges)
end

# The index sets `e` reads the loop symbol `o` along: the axis of each
# `index(v, …)` subscript that is `o` itself, `v` a variable with known axes.
# A nested binder of `o` hides it.
function _range_subscript_sets!(out::Set{String}, e, o::String, axes)
    e isa OpExpr || return out
    E = e::OpExpr
    E.ranges !== nothing && haskey(E.ranges, o) && return out
    if E.op == "index" && !isempty(E.args)
        rank = length(E.args) - 1
        for (d, x) in enumerate(E.args[2:end])
            (x isa VarExpr && (x::VarExpr).name == o) &&
                _range_array_axis_sets!(out, E.args[1], d, rank, axes)
        end
    end
    # Every expression field, a template reference's bindings included (a
    # planner's Jacobian field reads a state through one).
    foreach_child(c -> _range_subscript_sets!(out, c, o, axes), E)
    return out
end

"""
    _range_promote_model(spec::_LaneSpec, model, index_sets) -> (model, index_sets)

Before a lane build classifies its variables, in every lane build (an
out-of-place fragment's, and for observeds free of `t`, too, since one that
reads the state has no whole-domain form), the interval `faq` observeds'
axes take index-set names ([`_range_name_faq_axes`](@ref)). Then, in a build
with a time per lane: every 0-d observed that depends
on `t` (through any observeds) becomes one value per lane, an array observed
over the first lane set whose definition is an array `faq` over it with the
0-d body, so a lane program computes it once per lane at the lane's own time.
The lane rewrite reads it at the lane index wherever the 0-d name is read
([`_lane_rewrite`](@ref)), so every position a 0-d observed can be read in is
read per lane, and each lane equals the whole-domain program bit for bit.
A parameter of the program's `inputs` is treated as `t` is throughout.

A 0-d observed read by a retained definition the lane rewrite does not reach
(an array observed with no lane set, or another 0-d observed that stays 0-d)
stays 0-d.
It, and every array observed with no lane set that depends on `t`, is
evaluated once per call at one time; they are recorded in `spec.tshared`
(those the state equations read), and a call at mixed times refuses them.
"""
function _range_promote_model(spec::_LaneSpec, model, index_sets)
    index_sets = copy(index_sets)
    model = _share_model(spec, _lane_named_model(spec, model), index_sets)
    model = _range_name_faq_axes(spec, model, index_sets)
    spec.tbuf === nothing && return model, index_sets
    defs = Dict{String, ASTExpr}()
    for eq in model.equations
        eq.lhs isa VarExpr && (defs[(eq.lhs::VarExpr).name] = eq.rhs)
    end
    deps = [_range_dependent(defs, n) for n in vcat("t", spec.inputs, sort!(collect(spec.scalars)))]
    tdep = reduce(union, deps)
    shape(n) = (v = get(model.variables, n, nothing); v === nothing ? nothing : v.shape)
    laned(n) = !(n in spec.whole) &&
        (s = shape(n); _is_array_shape(s) && any(x -> String(x) in spec.sets, s))
    # One the lane rewrite found no lane form for (`spec.whole`) stays 0-d.
    P = Set{String}(n for n in tdep if !_is_array_shape(shape(n)) && !(n in spec.whole))
    function reach!(seen, stack)
        while !isempty(stack)
            n = pop!(stack)
            (n in seen || !haskey(defs, n)) && continue
            push!(seen, n)
            append!(stack, _referenced_var_names(defs[n]))
        end
        return seen
    end
    stack, ic_stack = String[], String[]
    for eq in model.equations
        eq.lhs isa VarExpr && continue
        append!(_is_ic_node(eq.lhs) ? ic_stack : stack, _referenced_var_names(eq.rhs))
    end
    reach = reach!(Set{String}(), stack)
    for eq in model.initialization_equations
        append!(ic_stack, _referenced_var_names(eq.lhs))
        append!(ic_stack, _referenced_var_names(eq.rhs))
    end
    # Prune time-dependent observeds used only by initialization. Keep any
    # read by a retained definition or a runtime left-hand side.
    init_only = setdiff!(intersect!(reach!(Set{String}(), ic_stack), tdep), reach)
    if !isempty(init_only)
        append!(stack, (n for n in keys(defs) if !(n in init_only)))
        for eq in model.equations
            (eq.lhs isa VarExpr || _is_ic_node(eq.lhs)) && continue
            append!(stack, _referenced_var_names(eq.lhs))
        end
        setdiff!(init_only, reach!(copy(reach), stack))
        setdiff!(P, init_only)
    end
    # Only a lane-rewritten definition has a lane index to read one at.
    changed = true
    while changed
        changed = false
        for (n, d) in defs
            (n in init_only || n in P || laned(n)) && continue
            for r in _referenced_var_names(d)
                r in P && (delete!(P, r); changed = true)
            end
        end
    end
    once(dep) = sort!([n for n in dep if n in reach && !(n in P) && !laned(n)])
    spec.tshared = once(deps[1])
    spec.ishared = Vector{String}[once(dep) for dep in @view deps[2:(1 + length(spec.inputs))]]
    spec.treaders = sort!(
        [
            n for n in deps[1] if n in reach && !(n in spec.tshared) &&
                any(in(spec.tshared), _referenced_var_names(defs[n]))
        ]
    )
    spec.tnames = union!(Set{String}(["t"]), spec.inputs, spec.scalars, tdep)
    spec.promoted = union(P, spec.scalars)
    isempty(P) && isempty(init_only) && return model, index_sets
    L1 = spec.sets[1]
    vars = copy(model.variables)
    foreach(n -> delete!(vars, n), init_only)
    for n in P
        vars[n] = reconstruct(model.variables[n]; shape = [L1])
    end
    # Leave out any explicit `ic` that reads a promoted or pruned observed,
    # directly or transitively. The lane caller supplies the state.
    reads_P = union(P, init_only)
    grew = true
    while grew
        grew = false
        for (n, d) in defs
            n in reads_P && continue
            if _anyof(in(reads_P), _referenced_var_names(d))
                push!(reads_P, n)
                grew = true
            end
        end
    end
    eqs = Equation[]
    for eq in model.equations
        if _is_ic_node(eq.lhs) && _anyof(in(reads_P), _referenced_var_names(eq.rhs))
            continue
        elseif eq.lhs isa VarExpr && (eq.lhs::VarExpr).name in P
            F = OpExpr(
                "faq", ASTExpr[]; output_idx = Any[_LANE_PROMOTED_IDX],
                ranges = Dict{String, Any}(_LANE_PROMOTED_IDX => IndexSetRef(L1)),
                expr_body = eq.rhs
            )
            push!(eqs, Equation(eq.lhs, F; _comment = eq._comment))
        elseif !(eq.lhs isa VarExpr && (eq.lhs::VarExpr).name in init_only)
            push!(eqs, eq)
        end
    end
    return reconstruct(model; variables = vars, equations = eqs, initialization_equations = Equation[]), index_sets
end

# The loop variable of a promoted observed's definition.
const _LANE_PROMOTED_IDX = "__lane_i"

# The observeds (any shape) whose definitions depend on `name` (`t` or a
# parameter), directly or through other observeds.
function _range_dependent(defs::Dict{String, ASTExpr}, name::String)
    memo = Dict{String, Bool}()
    function tdep(n, seen)
        haskey(memo, n) && return memo[n]
        n in seen && return false
        push!(seen, n)
        r = _anyof(
            x -> x == name || (haskey(defs, x) && tdep(x, seen)),
            _referenced_var_names(defs[n])
        )
        memo[n] = r
        return r
    end
    return Set{String}(n for n in keys(defs) if tdep(n, Set{String}()))
end

# Whether the hoist pass (tree_walk/hoist.jl) keeps a nested reduction with
# free names `free` in place rather than lift it over the sets `sets`: in a
# lane build with a time per lane, one that depends on `t` and would land on no
# lane set, which the lane program would evaluate once per call at one time.
_range_hoist_keep(spec, free, sets) = false
_range_hoist_keep(spec::_LaneSpec, free, sets) =
    !isempty(spec.tnames) && any(in(spec.tnames), free) && !any(in(spec.sets), sets)


# `index(makearray(regions, values), subs…)` where a region covers part of a
# lane set: the value of the last region that holds the lane's cell, and 0 where
# none does (esm-spec §4.3.2). Which region that is, is worked out here for
# every cell and kept in a table, so a lane looks its region up and never tests
# one: a cell's work does not grow with the number of regions, however they
# overlap.
#
#  - The table (`_lane_region_owners`). Along each axis the region bounds cut the
#    subscript's range into intervals. The table has an entry per box of
#    intervals and each axis a table from the subscript to its interval, so the
#    tables hold no more entries than the domain has cells, and far fewer when
#    a few regions cut a large domain.
#  - The values (`_lane_region_forms`). Regions whose values are one expression
#    up to its literals share one compiled branch, which reads its literals from
#    a table by region. The table numbers the regions so that those of a branch
#    are consecutive, and a lane finds its branch among the `F` different ones
#    by `log2(F)` comparisons of that number. A region no cell takes its value
#    from has no branch.
#
# The regions must start at 1 along every axis (the Rust binding reads a
# makearray relative to where its regions start, this one at the absolute
# subscript; at 1 both agree) and their bounds must be known at build.
function _lane_membership_read(spec::_LaneSpec, ctx, ma::OpExpr, subs, sc, rule::String)
    all_bounds = Vector{Tuple{Int, Int}}[]
    for region in ma.regions
        length(region) == length(subs) || _lane_refuse(rule, "a makearray is read at the wrong rank")
        bounds = Tuple{Int, Int}[]
        for r in region
            lo = _region_int(ctx.need, r[1]); hi = _region_int(ctx.need, r[2])
            (lo isa Integer && hi isa Integer) || _lane_refuse(rule, "a makearray has a symbolic region bound")
            push!(bounds, (Int(lo), Int(hi)))
        end
        push!(all_bounds, bounds)
    end
    for d in eachindex(subs)
        isempty(all_bounds) || minimum(b[d][1] for b in all_bounds) == 1 ||
            _lane_refuse(rule, "a makearray's regions do not start at 1")
    end
    # The names the subscripts mention: a binder of one of them in a region
    # value would capture the subscript once it is substituted in.
    sub_names = Set{String}()
    for s in subs
        union!(sub_names, free_variables(s))
    end
    axes = [_lane_region_axis(spec, sc, s, maximum(b[d][2] for b in all_bounds)) for (d, s) in enumerate(subs)]
    owners, cuts = _lane_region_owners(all_bounds, last.(axes))
    reads = Dict{Int, ASTExpr}(
        r => r == 0 ? NumExpr(0.0) :
            _lane_region_value(spec, ma.values[r], all_bounds[r], subs, sub_names, sc, rule)
            for r in unique(owners)
    )
    # The scope of the cells that take their value from one of `regions`: along
    # each axis a lane set's own index subscripts, those the regions span.
    function region_scope(regions, guarded)
        within = copy(sc.within)
        for (d, s) in enumerate(subs)
            set = s isa VarExpr ? get(sc.lanevars, s.name, nothing) : nothing
            (set === nothing || 0 in regions) && continue
            lo, hi = minimum(all_bounds[r][d][1] for r in regions), maximum(all_bounds[r][d][2] for r in regions)
            within[set] = intersect(_lane_cells(spec, sc, set), lo:hi)
        end
        return _LaneScope(sc.lanevars, sc.first, sc.columns, sc.ranges, guarded, within)
    end
    if length(reads) == 1
        r, read = only(reads)
        return _lane_rewrite(spec, ctx, read, region_scope((r,), sc.guarded), rule)
    end
    forms = _lane_region_forms(spec, ctx, reads, sub_names, sc)
    # The regions numbered from 1, those of one form in a row.
    number = Dict{Int, Int}()
    firsts = Int[]
    for f in forms
        push!(firsts, length(number) + 1)
        for r in f.regions
            number[r] = length(number) + 1
        end
    end
    lookup = _lane_region_lookup(ctx, map(r -> number[r], owners), cuts, axes)
    region = _lane_rewrite(spec, ctx, lookup, sc, rule)
    several = length(forms) > 1
    # A pre-gather is read for every lane, whichever branch the lane takes.
    actx = !spec.fragment && length(forms) > _LANE_PREGATHER_BRANCHES ? merge(ctx, (; pregather = false)) : ctx
    # A program in place reads a literal's table at the region number the lane
    # already holds, which stands in the branch under a name of its own until
    # the branch is rewritten. A fragment has no read at a computed position, so
    # there it is one more input gathered at the lane's cell.
    held = _LANE_REGION * "number"
    branches = map(zip(forms, firsts)) do (f, from)
        at = spec.fragment ? lookup : VarExpr(held)
        from == 1 || (at = OpExpr("-", ASTExpr[at, IntExpr(from - 1)]))
        e = _lane_region_branch(ctx, f, at)
        asc = region_scope(f.regions, several || sc.guarded)
        return _lane_rename(_lane_rewrite(spec, actx, e, asc, rule), Dict{String, ASTExpr}(held => region), rule)
    end
    function pick(a, b)
        a == b && return branches[a]
        m = (a + b + 1) ÷ 2
        return OpExpr(
            "ifelse", ASTExpr[OpExpr("<", ASTExpr[region, IntExpr(firsts[m])]), pick(a, m - 1), pick(m, b)]
        )
    end
    return pick(1, length(branches))
end

# The prefix of the names of a region lookup's tables.
const _LANE_REGION = "__region_"

# The most branches of a region lookup whose reads are pre-gathered. A
# pre-gather is one read for every lane at every new cell, so past this many
# a branch reads its arrays itself, at the lane's global indices, and a cell's
# work stays that of its own branch.
const _LANE_PREGATHER_BRANCHES = 8

# The subscript `s` of a region lookup along one axis, as the expression a table
# is read at and the coordinates that table covers: `(at, coordinates)`. A
# literal is one coordinate, and a loop variable its own range. Anything else is
# clamped to one cell beyond the regions, which end at `hi`, on either side; the
# table then starts at coordinate 0.
function _lane_region_axis(spec::_LaneSpec, sc::_LaneScope, s, hi::Int)
    c = _lane_int(s)
    c === nothing || return (nothing, c:c)
    if s isa VarExpr
        n = (s::VarExpr).name
        haskey(sc.lanevars, n) && return (s, 1:spec.ext[sc.lanevars[n]])
        b = haskey(sc.ranges, n) ? _lane_range_bounds(spec, sc.ranges[n]) : nothing
        b !== nothing && 1 <= b[1] <= b[2] && return (s, 1:b[2])
    end
    clamped = OpExpr("min", ASTExpr[OpExpr("max", ASTExpr[s, IntExpr(0)]), IntExpr(hi + 1)])
    return (OpExpr("+", ASTExpr[clamped, IntExpr(1)]), 0:(hi + 1))
end

# The region that gives each box of cells its value: `(owners, cuts)`. `cuts[d]`
# holds the first coordinate of each interval of axis `d`, whose coordinates are
# `coords[d]`, and `owners[k…]` the last region of `bounds` that holds the box of
# intervals `k…`, 0 for none, as a `T`.
#
# Map each boundary directly to its interval. In one dimension visit regions
# backwards, skipping runs already assigned. In higher dimensions a shared
# lower bound makes an axis a chain of prefixes: write just the upper endpoint
# and pass the latest owner down the chain. Other axes use a binary tree,
# costing up to O(log K) nodes per region per such axis of K intervals.
# The optional probe counts boundary lookups, successor hops and decomposition
# steps independently of the owner writes and comparisons.
function _lane_region_owners(bounds, coords::Vector{UnitRange{Int}}, ::Type{T} = Int32, probe = () -> nothing) where {T}
    cuts = map(enumerate(coords)) do (d, c)
        at = Int[first(c)]
        for b in bounds, x in (b[d][1], b[d][2] + 1)
            x in c && push!(at, x)
        end
        return sort!(unique!(at))
    end
    index = [Dict(x => i for (i, x) in enumerate(cut)) for cut in cuts]
    function intervals(d, (lo, hi))
        c = coords[d]
        lo, hi = max(lo, first(c)), min(hi, last(c))
        lo > hi && return 1:0
        probe()
        a = index[d][lo]
        probe()
        return a:(hi == last(c) ? length(cuts[d]) : index[d][hi + 1] - 1)
    end
    if length(coords) == 1
        owners = zeros(T, length(only(cuts)))
        successor = collect(1:(length(owners) + 1))
        function unassigned(i)
            while successor[i] != i
                probe()
                successor[i] = successor[successor[i]]
                i = successor[i]
            end
            return i
        end
        for r in reverse(eachindex(bounds))
            span = intervals(1, only(bounds[r]))
            i = unassigned(first(span))
            while i <= last(span)
                owners[i] = r
                i = successor[i] = unassigned(i + 1)
            end
        end
        return owners, cuts
    end
    # A clamped subscript can include a gap before the common start.
    start = map(eachindex(coords)) do d
        lo = first(coords[d])
        isempty(bounds) && return 1
        x = max(lo, first(bounds)[d][1])
        all(b -> max(lo, b[d][1]) == x, bounds) ? get(index[d], x, 0) : 0
    end
    sizes = [start[d] > 0 ? length(c) : 2length(c) - 1 for (d, c) in enumerate(cuts)]
    owners = zeros(T, Tuple(sizes))
    for (r, b) in enumerate(bounds)
        nodes = map(eachindex(coords)) do d
            span = intervals(d, b[d])
            start[d] > 0 || return _lane_interval_nodes(span, length(cuts[d]), probe)
            return isempty(span) ? Int[] : [last(span)]
        end
        view(owners, nodes...) .= r
    end
    for (d, cut) in enumerate(cuts)
        if start[d] > 0
            for i in (length(cut) - 1):-1:start[d]
                node = selectdim(owners, d, i)
                node .= max.(node, selectdim(owners, d, i + 1))
            end
            continue
        end
        leaves = length(cut):(2length(cut) - 1)
        for i in 2:last(leaves)
            node = selectdim(owners, d, i)
            node .= max.(node, selectdim(owners, d, i >> 1))
        end
        owners = copy(selectdim(owners, d, leaves))
    end
    return owners, cuts
end

# Interval k is leaf K - 1 + k. Collect the nodes covering the span.
function _lane_interval_nodes(span, K, probe)
    nodes = Int[]
    a, b = K - 1 + first(span), K + last(span)
    while a < b
        probe()
        isodd(a) && (push!(nodes, a); a += 1)
        isodd(b) && push!(nodes, b -= 1)
        a, b = a >> 1, b >> 1
    end
    return nodes
end

# The read of the table `numbers` over the intervals `cuts` at the lane's cell.
# An axis of one interval is left out, one whose intervals are its coordinates
# is read at the subscript itself, and a table with one axis left is written out
# per coordinate, so it is read once.
function _lane_region_lookup(ctx, numbers, cuts, axes)
    keep = findall(c -> length(c) > 1, cuts)
    table = reshape(Float64.(numbers), Tuple(length(cuts[d]) for d in keep))
    interval(d) = [searchsortedlast(cuts[d], x) for x in last(axes[d])]
    if length(keep) == 1
        d = only(keep)
        return OpExpr("index", ASTExpr[_lane_region_table(ctx, table[interval(d)]), first(axes[d])])
    end
    at = map(keep) do d
        sub, coords = axes[d]
        length(cuts[d]) == length(coords) && return sub
        return OpExpr("index", ASTExpr[_lane_region_table(ctx, Float64.(interval(d))), sub])
    end
    return OpExpr("index", ASTExpr[_lane_region_table(ctx, table), at...])
end

# `values` as const data of the build under a name of its content, so equal
# tables are one.
function _lane_region_table(ctx, values::Array{Float64})
    base = name = _LANE_REGION * string(_inline_const_hash(values); base = 16)
    i = 0
    while (v = get(ctx.consts, name, nothing)) !== nothing && !isequal(v, values)
        name = string(base, "_", i += 1)
    end
    ctx.consts[name] = ctx.arrays[name] = values
    return VarExpr(name)
end

# One branch of a region lookup: the regions that take it and their values,
# which are `shape` with literal `k` of region `regions[i]`, `literals[i][k]`,
# in place of the name `_lane_literal_name(k)`.
struct _LaneRegionForm
    shape::ASTExpr
    regions::Vector{Int}
    literals::Vector{Vector{ASTExpr}}
end

_lane_literal_name(k::Int) = _LANE_REGION * "literal_$k"

# The values `reads` (by region) grouped by their shape, in region order.
function _lane_region_forms(spec::_LaneSpec, ctx, reads::Dict{Int, ASTExpr}, sub_names::Set{String}, sc::_LaneScope)
    forms = _LaneRegionForm[]
    at = Dict{ASTExpr, Int}()       # a shape is interned, so it is its own key
    interned = _InternCtx()
    for r in sort!(collect(keys(reads)))
        literals = ASTExpr[]
        shape = _lane_literals_out!(literals, spec, ctx, reads[r], sub_names, sc)
        if length(literals) > _LANE_REGION_LITERALS_MAX
            shape = reads[r]
            empty!(literals)
        end
        k = get!(at, _intern_expr(shape, interned)) do
            push!(forms, _LaneRegionForm(shape, Int[], Vector{ASTExpr}[]))
            length(forms)
        end
        push!(forms[k].regions, r)
        push!(forms[k].literals, literals)
    end
    return forms
end

# The most literals taken out of a region's value. The walk visits a value as a
# tree, and one that shares its parts can be far larger as a tree than as
# written; past this it is a branch of its own.
const _LANE_REGION_LITERALS_MAX = 1024

# The value of the regions of `f`, read at the region's place `at` among them. A
# literal that is the same in all of them stays a literal.
function _lane_region_branch(ctx, f::_LaneRegionForm, at::ASTExpr)
    isempty(f.literals[1]) && return f.shape
    values = Dict{String, ASTExpr}()
    for k in eachindex(f.literals[1])
        x = f.literals[1][k]
        values[_lane_literal_name(k)] = all(l -> l[k] === x, f.literals) ? x :
            OpExpr("index", ASTExpr[_lane_region_table(ctx, Float64[l[k].value for l in f.literals]), at])
    end
    # Interned, so parts that are equal again are one object again.
    return _intern_expr(_sub_preserving(f.shape, values), _InternCtx())
end

# `e` with each literal that may be read from a table instead replaced by a name
# (`_lane_literal_name`) and pushed to `out`. A table gives the same `Float64`,
# so a literal may go wherever an operand is a computed value: an operand of a
# scalar operator, a template binding, and a subscript of an array whose element
# there exists. These stay, and regions that differ in one are different
# branches: an exponent; a bound that is a constant; anything whose meaning is
# more than its value (a subscript of a state, a nested array).
# `sub_names` are the loop variables the lookup reads: under a binder of one of
# them its table could not be read.
function _lane_literals_out!(
        out::Vector{ASTExpr}, spec::_LaneSpec, ctx, e::ASTExpr, sub_names::Set{String}, sc::_LaneScope
    )
    length(out) > _LANE_REGION_LITERALS_MAX && return e
    walk(x) = _lane_literals_out!(out, spec, ctx, x, sub_names, sc)
    function hole(x)
        push!(out, x)
        return VarExpr(_lane_literal_name(length(out)))
    end
    e isa Union{NumExpr, IntExpr} && return hole(e)
    e isa OpExpr || return e
    o = e::OpExpr
    o.op == "const" && o.value isa Real && !(o.value isa Bool) && return hole(NumExpr(Float64(o.value)))
    # An integer of a subscript that is a sum: it moves the read, which the array
    # then resolves at run time as it does at build.
    offset(x) = x isa IntExpr ? hole(x) :
        x isa OpExpr && x.op in ("+", "-") && !_tpl_is_call(x) ?
        reconstruct(x; args = ASTExpr[offset(a) for a in x.args]) : x
    if _tpl_is_call(o)
        # A fragment may use a binding as a position, which must be a literal.
        (spec.fragment || o.bindings === nothing) && return o
        names = sort!(collect(keys(o.bindings)))
        any(n -> startswith(n, '\0'), names) && return o
        return reconstruct(o; bindings = Dict{String, ASTExpr}(n => walk(o.bindings[n]) for n in names))
    elseif o.op == "index"
        base = o.args[1]
        dims = base isa VarExpr ? _lane_read_dims(spec, ctx, base.name) : nothing
        (dims !== nothing && length(dims) == length(o.args) - 1) || return o
        subs = map(enumerate(@view o.args[2:end])) do (d, s)
            s isa IntExpr && return 1 <= s.value <= dims[d] ? hole(s) : s
            return offset(s)
        end
        return reconstruct(o; args = ASTExpr[base, subs...])
    elseif _is_faq_op(o.op)
        # A sum over its own indices, with the terms of its range.
        isempty(_output_idx_strings(o)) && o.expr_body !== nothing && o.ranges !== nothing &&
            o.key === nothing && o.distinct !== true && o.join === nothing && o.join_gates === nothing &&
            !any(n -> String(n) in sub_names, _bound_symbols(o)) || return o
        ranges = o.ranges
        if !spec.fragment && length(ranges) == 1
            # One index whose bounds the lane's cell gives: they are read at
            # the cell, as a subscript is (`_lane_span_sum`).
            n, r = only(ranges)
            if r isa AbstractVector &&
                    any(b -> b isa ASTExpr && any(v -> haskey(sc.lanevars, v), free_variables(b)), r)
                ranges = Dict{String, Any}(n => Any[b isa ASTExpr ? offset(b) : b for b in r])
            end
        end
        return reconstruct(
            o; ranges, expr_body = walk(o.expr_body), filter = o.filter === nothing ? nothing : walk(o.filter)
        )
    end
    _is_scalar_op(o.op) && o.op != "Pre" && o.value === nothing && o.expr_body === nothing && o.values === nothing ||
        return o
    # A fragment compares a binary64 key exactly only with a literal.
    spec.fragment && o.op in ("==", "!=") && return o
    fixed = o.op in ("^", "pow") ? 2 : 0
    return reconstruct(o; args = ASTExpr[i == fixed ? a : walk(a) for (i, a) in enumerate(o.args)])
end

# The extents of the array `n` a lane may read at a computed position: const or
# live data, or an observed computed over the whole domain. `nothing` for any
# other name (a lane array is read at the lane's own cell).
function _lane_read_dims(spec::_LaneSpec, ctx, n::String)
    n in spec.laned && return nothing
    haskey(ctx.arrays, n) && return ctx.arrays[n] isa AbstractArray ? size(ctx.arrays[n]) : nothing
    (n in spec.whole && !spec.fragment) || return nothing
    v = get(ctx.variables, n, nothing)
    v !== nothing && _is_array_shape(v.shape) || return nothing
    return all(s -> haskey(spec.ext, string(s)), v.shape) ? Tuple(spec.ext[string(s)] for s in v.shape) : nothing
end

# The value `v` of a makearray's region `bounds` at the subscripts `subs`. A
# region value is a scalar expression (the same at every element) or an array
# `faq` whose output indices span either every dimension of its region or only
# its non-singleton ones, each over a unit stride range exactly as long as its
# region dimension; it is read at `sub − lo + start` on each dimension it
# spans. A `faq` value carrying `args`, `key`, `join` or `distinct`, one whose
# contraction runs over a set of an output index, and one whose contraction
# (or any nested binder) would capture a subscript are refused. Inside a
# region one cell thick along a lane set (`lo == hi`), the lane's coordinate
# there is `lo`, so a read of a lane array at the literal `lo` on that axis is
# written as the read at the lane's own subscript (a lane reads a state only
# at its own cell). The Rust binding lowers the same way.
function _lane_region_value(spec::_LaneSpec, v::ASTExpr, bounds, subs, sub_names::Set{String}, sc, rule::String)
    read = if v isa OpExpr && _is_faq_op((v::OpExpr).op) && _lane_array_faq(v::OpExpr)
        _lane_faq_fields_ok(v::OpExpr) ||
            _lane_refuse(rule, "a faq region value " * _LANE_FAQ_FIELDS_REFUSAL)
        dims, outs = _lane_faq_axes(v, length(bounds), bounds)
        dims === nothing && _lane_refuse(rule, "a faq region value does not fit its region")
        # The value's element at the read: its body with each output
        # index renamed to the subscript, shifted onto the value's own
        # range (`sub - lo + start`). Each output range must be exactly as
        # long as its region dimension, so the shifted subscript stays
        # inside it.
        renames = Dict{String, ASTExpr}()
        for (o, d) in zip(outs, dims)
            lo, hi = bounds[d]
            r = get(v.ranges, o, nothing)
            b = r === nothing ? nothing : _lane_range_bounds(spec, r)
            b === nothing && _lane_refuse(
                rule, "a faq region value's axis '$o' does not run over a unit stride range"
            )
            b[2] - b[1] == hi - lo || _lane_refuse(
                rule, "a faq region value's axis '$o' does not run over its region $lo..$hi"
            )
            shift = b[1] - lo
            renames[o] = shift == 0 ? subs[d] : OpExpr("+", ASTExpr[subs[d], IntExpr(shift)])
        end
        contracted = Dict{String, Any}(String(k) => x for (k, x) in v.ranges if !(String(k) in outs))
        any(k -> k in sub_names, keys(contracted)) &&
            _lane_refuse(rule, "a faq region value's contraction rebinds a subscript")
        for r in values(contracted)
            of = r isa IndexSetRef ? r.of :
                (r isa AbstractDict ? something(get(r, "of", nothing), String[]) : String[])
            any(p -> String(p) in outs, of) && _lane_refuse(
                rule, "a faq region value's contraction runs over a set of one of its output indices"
            )
        end
        if isempty(contracted) && v.filter === nothing
            _lane_rename(v.expr_body, renames, rule)
        else
            # The filter names a reverse window by the output indices, so
            # the range takes its fold order before they are renamed.
            if _reverse_window(v.filter, collect(keys(contracted)), outs)
                k, w = only(contracted)
                b = _lane_range_bounds(spec, w)
                b === nothing &&
                    _lane_refuse(rule, "a reverse faq window has a contraction range that cannot be reversed")
                contracted = Dict{String, Any}(k => Any[b[2], -1, b[1]])
            end
            _lane_rename(reconstruct(v; output_idx = Any[], ranges = contracted), renames, rule)
        end
    elseif v isa OpExpr && (_is_faq_op((v::OpExpr).op) || _index_target_kind(v) === _IT_MAKEARRAY)
        _lane_refuse(rule, "a makearray holds an array region value a lane cannot read")
    else
        v
    end
    # Retargeted after the rename, so a subscript it writes in is not
    # renamed again.
    thin = Tuple{String, Int, ASTExpr}[]
    for (d, s) in enumerate(subs)
        set = s isa VarExpr ? get(sc.lanevars, (s::VarExpr).name, nothing) : nothing
        set !== nothing && bounds[d][1] == bounds[d][2] && push!(thin, (set, bounds[d][1], s))
    end
    return isempty(thin) ? read : _lane_retarget_thin(spec, read, thin, Set{String}(), rule)
end

# `e` with every lane-array read at the literal `lo` of a `thin` entry on an
# axis of its lane set read at that entry's subscript instead
# (`_lane_membership_read`). `bound` holds the names the binders enclosing `e`
# bind; writing a subscript in under a binder of its name would capture it,
# which is refused.
function _lane_retarget_thin(spec::_LaneSpec, e::ASTExpr, thin, bound::Set{String}, rule::String)
    e isa OpExpr || return e
    bs = _bound_symbols(e::OpExpr)
    inner = isempty(bs) ? bound : union(bound, Set{String}(String(b) for b in bs))
    o = map_children(c -> _lane_retarget_thin(spec, c, thin, inner, rule), e)
    if o.op == "index" && !isempty(o.args) && o.args[1] isa VarExpr
        n = (o.args[1]::VarExpr).name
        sh = haskey(spec.shapes, n) ? spec.shapes[n] : get(spec.obs_shapes, n, nothing)
        if sh !== nothing && length(sh) == length(o.args) - 1
            args = copy(o.args)
            changed = false
            for (p, set) in enumerate(sh)
                a = args[p + 1]
                k = a isa IntExpr ? Int(a.value) : a isa Integer ? Int(a) : nothing
                k === nothing && continue
                i = findfirst(x -> x[1] == set && x[2] == k, thin)
                i === nothing && continue
                any(in(bound), free_variables(thin[i][3])) && _lane_refuse(
                    rule, "a region value's binder would capture a lane subscript"
                )
                args[p + 1] = thin[i][3]
                changed = true
            end
            changed && return reconstruct(o; args = args)
        end
    end
    return o
end
