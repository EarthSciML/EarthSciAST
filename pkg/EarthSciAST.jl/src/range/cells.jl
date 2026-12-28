# Evaluation at cells (API_SPEC §5.8, "Evaluation at cells"): a program
# evaluated at a run-time list of cells, in the program's own layout.
#
# A cell is one combination of indices on a list of index sets, the cell sets.
# A call takes the program's whole-domain inputs and a list of cells and writes,
# for each listed cell, every element of every written state that lies on that
# cell, each equal bit for bit to the whole-domain evaluation (`rhs!` of the
# program); every other element of `du` is left as it was. It computes only
# what the listed cells depend on.
#
# The program is the lane program over the cell sets with every other axis
# whole in each lane (`lanes(op, :columns, sets)`): a lane is one cell. A state
# over exactly the cell sets is one element per lane, a state over more a
# column per lane; a state that does not carry every cell set is left out when
# the program neither reads it nor writes it anything but zero, and a call
# does not write it. A call copies the cells from the whole-domain inputs into
# the lane program's workspace, evaluates them, and copies the written states
# back.

# Where a lane block's values sit in the whole-domain layout: per element of
# its column (in the lane layout's element order) the whole-domain slot at the
# cell sets' first indices, and each cell set's whole-domain stride and
# storage origin.
struct _CellCopy
    offset::Int                       # in the lane layout, in units of lanes
    column::Vector{Int}
    strides::Vector{Int}
    origins::Vector{Int}
end

function _CellCopy(whole::TileBlock, offset::Int, sets::Vector{String}, what)
    strides = zeros(Int, length(sets))
    origins = ones(Int, length(sets))
    inner = Tuple{Int, UnitRange{Int}}[]
    for (d, s) in enumerate(whole.sets)
        k = findfirst(==(s), sets)
        if k === nothing
            push!(inner, (whole.strides[d], whole.storage[d]))
        else
            strides[k] = whole.strides[d]
            origins[k] = first(whole.storage[d])
        end
    end
    all(s -> s in whole.sets, sets) || throw(
        _box_invalid(
            join(sets, ", "),
            "cell_program: the $what block '$(whole.name)' does not carry every cell set"
        )
    )
    # The column, first inner axis fastest (the lane layout's order).
    column = Int[whole.base]
    for (stride, r) in inner
        column = Int[c + j * stride for j in 0:(length(r) - 1) for c in column]
    end
    return _CellCopy(offset, column, strides, origins)
end

@inline function _cell_offset(c::_CellCopy, cells::AbstractMatrix, l::Int)
    o = 0
    @inbounds for k in eachindex(c.strides)
        o += (Int(cells[k, l]) - c.origins[k]) * c.strides[k]
    end
    return o
end

# A lane block's values between the whole-domain layout and the lane program's
# workspace: `slot1` and `lstride` are the internal slots of the elements of
# `at.column` (`_LaneCopy`).
struct _CellMove
    at::_CellCopy
    slot1::Vector{Int}
    lstride::Int
end
function _CellMove(c::_CellCopy, pl::_LaneCopy)
    (c.offset == pl.offset && length(c.column) == length(pl.slot1)) ||
        error("internal error: cell_program: a block and its lane copy plan differ")
    return _CellMove(c, pl.slot1, pl.lstride)
end

# A whole-domain buffer at a list of cells, as a lane program's input or
# output: lane `l` is the cell in column `l` of `cells`. `buffers` is `nothing`,
# or the column of `values` that lane `l` reads and writes, a whole-domain buffer
# of `len` elements each.
struct _CellBuffer{B <: AbstractVecOrMat, C <: AbstractMatrix, I <: Union{Nothing, AbstractVector{<:Integer}}}
    values::B
    moves::Vector{_CellMove}
    cells::C
    buffers::I
    len::Int
end
_CellBuffer(values::AbstractVector, moves, cells) = _CellBuffer(values, moves, cells, nothing, length(values))

# Lane `l`'s offset in `b.values` (a test of `buffers`' type, not of a value).
@inline function _cell_offset(b::_CellBuffer, mv::_CellMove, l::Int)
    off = _cell_offset(mv.at, b.cells, l)
    b.buffers === nothing && return off
    return off + (Int(b.buffers[l]) - 1) * b.len
end

function _lane_load!(U, ::Vector{_LaneCopy}, b::_CellBuffer, L::Int, s0::Int, m::Int, w::Int)
    vals = b.values
    for mv in b.moves
        column, slot1 = mv.at.column, mv.slot1
        for c in 1:m
            off = _cell_offset(b, mv, s0 + c)
            to = (c - 1) * mv.lstride
            @inbounds for e in eachindex(column)
                U[slot1[e] + to] = vals[column[e] + off]
            end
        end
        for c in (m + 1):w
            to = (c - 1) * mv.lstride
            @inbounds for slot in slot1
                U[slot + to] = U[slot]
            end
        end
    end
    return nothing
end

function _lane_store!(b::_CellBuffer, ::Vector{_LaneCopy}, D, L::Int, s0::Int, m::Int)
    vals = b.values
    for mv in b.moves
        column, slot1 = mv.at.column, mv.slot1
        for c in 1:m
            off = _cell_offset(b, mv, s0 + c)
            from = (c - 1) * mv.lstride
            @inbounds for e in eachindex(column)
                vals[column[e] + off] = D[slot1[e] + from]
            end
        end
    end
    return nothing
end

"""
    CellProgram

A program evaluated at a run-time list of cells ([`cell_program`](@ref)).
Evaluate it with [`rhs!`](@ref) on whole-domain buffers in the program's
[`tile_layout`](@ref), with a workspace from [`rhs_workspace`](@ref).
Reentrant across distinct workspaces.
"""
struct CellProgram{P}
    lanes::P
    sets::Vector{String}
    exts::Vector{Int}
    u::Vector{_CellMove}
    aux::Vector{_CellMove}
    du::Vector{_CellMove}
    n_u::Int
    n_aux::Int
end

"""
    CellWorkspace

The buffers of one [`CellProgram`](@ref) call: the lane program's workspace.
"""
mutable struct CellWorkspace{W}
    const ws::W
    seen::Dict{Int, Int}
end
CellWorkspace(ws) = CellWorkspace(ws, Dict{Int, Int}())

"""
    cell_program(op::RhsProgram, sets; chunk = 64, inputs = String[]) -> CellProgram

The program `op` at a run-time list of cells of the index sets `sets` (API_SPEC
§5.8, "Evaluation at cells"), evaluated `chunk` cells at a time. A rule that
reads another cell of a state along a cell set raises `compiler_refused_rule`;
a set that is not an index set of the program, or a state that lacks a cell
set and that the program reads or writes rows other than zero,
`range_box_invalid`. `inputs` names scalar parameters each cell of a call may
have its own value of, as in [`lanes`](@ref).
"""
Base.@nospecializeinfer function cell_program(@nospecialize(op::RhsProgram), sets; chunk::Int = _LANE_CHUNK, inputs = String[])
    S = String[String(s) for s in sets]
    isempty(S) && throw(_box_invalid("", "cell_program: at least one cell set is needed"))
    chunk > 0 || throw(_box_invalid(join(S, ", "), "cell_program: chunk must be positive"))
    lp = lanes(op, :columns, S; chunk, inputs)
    whole = tile_layout(op)
    lay = lane_layout(lp)
    find(n) = begin
        k = findfirst(b -> b.name == n, vcat(whole.u, whole.aux))
        k === nothing && throw(
            _box_invalid(join(S, ", "), "cell_program: the lane block '$n' has no whole-domain block")
        )
        vcat(whole.u, whole.aux)[k]
    end
    # The lane program holds one copy plan per block, in the layout's order.
    all_u = _CellMove[_CellMove(_CellCopy(find(b.name), b.offset, S, "state"), pl) for (b, pl) in zip(lay.u, lp.ucopy)]
    # Gather only read states, but scatter every written state.
    u = _CellMove[c for (b, c) in zip(lay.u, all_u) if b.name in op.reads]
    aux = _CellMove[_CellMove(_CellCopy(find(b.name), b.offset, S, "auxiliary"), pl) for (b, pl) in zip(lay.aux, lp.acopy)]
    writes = Set{String}(op.writes)
    du = _CellMove[c for (b, c) in zip(lay.u, all_u) if b.name in writes]
    return CellProgram(lp, S, copy(lp.exts), u, aux, du, whole.n_u, whole.n_aux)
end

pass_records(cp::CellProgram) = pass_records(cp.lanes)

rhs_workspace(cp::CellProgram) = CellWorkspace(rhs_workspace(cp.lanes))

"""
    rhs!(du, cp::CellProgram, cw::CellWorkspace, u, aux, p, t, fs, cells; inputs = nothing) -> du

Evaluate `cp` at `cells` (an integer `[D, n]` matrix, column `c` cell `c`'s
1-based index on each cell set, rows in [`cell_program`](@ref)'s set order),
`u`, `aux` and `du` in the program's whole-domain [`tile_layout`](@ref). For
each listed cell, every element of every written state on that cell is set to
the whole-domain evaluation's value, bit for bit; every other element of `du`
is left as it was. Repeated cells in the same buffer must have identical times
and parameter values or the call raises an `ArgumentError`.

`t` is one time, or a vector with the time of each cell. `inputs` gives each
cell its own values of the parameters the program was built with as `inputs`: a
row per name and a column per cell; without it every cell has the values of
`p`. A cell then equals the whole-domain evaluation at its own time and values.
An observed of either that has no per-lane form refuses cells that differ in it
(an `ArgumentError`), as in a lane program's call.
"""
function rhs!(
        du::AbstractVector, cp::CellProgram, cw::CellWorkspace, u::AbstractVector,
        aux::AbstractVector, p, t::Union{Real, AbstractVector{<:Real}}, fs::ForcingSet,
        cells::AbstractMatrix; inputs = nothing
    )
    return _cell_rhs!(du, cp, cw, u, aux, p, t, fs, cells, nothing, inputs)
end

"""
    rhs!(du, cp::CellProgram, cw::CellWorkspace, u, aux, p, t, fs, cells, buffers; inputs = nothing) -> du

The call at cells that take their inputs from different states: `u`, `aux` and
`du` are matrices whose columns are whole-domain buffers, and cell `c` reads and
writes column `buffers[c]` of each. The same cell may so be evaluated at several
states in one call. Within a column, repeated cells must agree on time and parameters.
"""
function rhs!(
        du::AbstractMatrix, cp::CellProgram, cw::CellWorkspace, u::AbstractMatrix,
        aux::AbstractMatrix, p, t::Union{Real, AbstractVector{<:Real}}, fs::ForcingSet,
        cells::AbstractMatrix, buffers::AbstractVector{<:Integer}; inputs = nothing
    )
    n, K = size(cells, 2), size(u, 2)
    (size(du, 2) == K && size(aux, 2) == K) || throw(
        DimensionMismatch(
            "rhs!: `u`, `aux` and `du` have $K, $(size(aux, 2)) and $(size(du, 2)) buffers"
        )
    )
    length(buffers) == n || throw(
        DimensionMismatch("rhs!: $(length(buffers)) buffer numbers for $n cells")
    )
    all(b -> 1 <= b <= K, buffers) ||
        throw(ArgumentError("rhs!: a cell's buffer is outside 1:$K"))
    return _cell_rhs!(du, cp, cw, u, aux, p, t, fs, cells, buffers, inputs)
end

# One block carrying all cell sets gives a unique offset per cell and buffer.
function _check_cell_repeats!(cw::CellWorkspace, b::_CellBuffer, t, inputs, n)
    # empty! scans every slot, even after a batch with few distinct cells.
    # Keep room for normal Dict growth but discard oversized tables untouched.
    if length(cw.seen.slots) > 16n
        cw.seen = Dict{Int, Int}()
    else
        empty!(cw.seen)
    end
    seen = cw.seen
    mv = first(b.moves)
    for l in 1:n
        prev = get!(seen, _cell_offset(b, mv, l), l)
        prev == l && continue
        if (t isa AbstractVector && Float64(t[l]) !== Float64(t[prev])) ||
                (inputs !== nothing && any(k -> Float64(inputs[k, l]) !== Float64(inputs[k, prev]), axes(inputs, 1)))
            throw(ArgumentError("rhs!: repeated cell in the same buffer has different times or parameters"))
        end
    end
    return
end

# Scatter the packed lane output only after all chunks have read their inputs.
function _scatter_cells!(b::_CellBuffer, packed, n)
    for mv in b.moves, l in 1:n
        off = _cell_offset(b, mv, l)
        for (e, slot) in enumerate(mv.at.column)
            b.values[slot + off] = packed[(mv.at.offset + e - 1) * n + l]
        end
    end
    return
end

function _cell_rhs!(du, cp::CellProgram, cw::CellWorkspace, u, aux, p, t, fs::ForcingSet, cells, buffers, inputs)
    size(u, 1) == cp.n_u || throw(
        DimensionMismatch("rhs!: `u` has $(size(u, 1)) elements; the layout has $(cp.n_u)")
    )
    size(aux, 1) == cp.n_aux || throw(
        DimensionMismatch("rhs!: `aux` has $(size(aux, 1)) elements; the layout has $(cp.n_aux)")
    )
    size(du, 1) == cp.n_u || throw(
        DimensionMismatch("rhs!: `du` has $(size(du, 1)) elements; the layout has $(cp.n_u)")
    )
    size(cells, 1) == length(cp.sets) || throw(
        DimensionMismatch(
            "rhs!: `cells` has $(size(cells, 1)) rows; the cell sets are $(join(cp.sets, ", "))"
        )
    )
    n = size(cells, 2)
    lp = cp.lanes
    t isa Real || length(t) == n ||
        throw(DimensionMismatch("rhs!: $(length(t)) times for $n cells"))
    n == 0 && return du
    _lane_check_cells(lp, cells, n, "rhs!")
    # An output view can overlap a later batch's inputs, including when a
    # cell is repeated and the caller uses its state buffer as output.
    apart(x) = x isa AbstractArray && Base.mightalias(du, x) ? copy(x) : x
    return _cell_rhs_apart!(
        du, cp, cw, u, aux, apart(p), apart(t), fs, apart(cells), apart(buffers), apart(inputs), n
    )
end

# `_cell_rhs!` with arguments that do not overlap `du`, but for `u` and `aux`. A
# function of its own because its closures would box arguments that are reassigned,
# and a call would then allocate.
function _cell_rhs_apart!(du, cp::CellProgram, cw::CellWorkspace, u, aux, p, t, fs::ForcingSet, cells, buffers, inputs, n)
    lp = cp.lanes
    _check_workspace(lp.shared, cw.ws)
    _check_parameters(lp.shared, p, "rhs!")
    t isa Real || _lane_check_times(lp, t, n, n)
    _lane_check_inputs(lp, p, inputs, n)
    buf(x, moves, len) = _CellBuffer(x, moves, cells, buffers, len)
    dest = buf(du, cp.du, cp.n_u)
    if !isempty(cp.du) && (t isa AbstractVector || inputs !== nothing)
        _check_cell_repeats!(cw, dest, t, inputs, n)
    end
    overlap = Base.mightalias(du, u) || Base.mightalias(du, aux)
    # One call per kind of output: `dest` and `packed` in one variable would be a
    # union, and storing `dest` in it allocates on every call.
    run!(out) = _lane_rhs!(
        out, lp, cw.ws, buf(u, cp.u, cp.n_u), buf(aux, cp.aux, cp.n_aux),
        p, t isa Real ? (_ -> Float64(t)) : (l -> Float64(t[l])), fs, cells, n, n,
        _LaneValues(lp, p, inputs)
    )
    if overlap
        packed = Vector{Float64}(undef, lp.layout.n_u * n)
        run!(packed)
        _scatter_cells!(dest, packed, n)
    else
        run!(dest)
    end
    return du
end
