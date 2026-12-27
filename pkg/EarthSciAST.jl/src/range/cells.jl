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
# does not write it. A call gathers the cells from the whole-domain inputs into
# the lane layout, evaluates them, and scatters the lanes back.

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
    u::Vector{_CellCopy}
    aux::Vector{_CellCopy}
    du::Vector{_CellCopy}
    n_u::Int
    n_aux::Int
end

"""
    CellWorkspace

Buffers for one [`CellProgram`](@ref) call: the lane program's workspace and
the lane buffers of a batch.
"""
mutable struct CellWorkspace{W}
    ws::W
    u::Vector{Float64}
    aux::Vector{Float64}
    du::Vector{Float64}
end

"""
    cell_program(op::RhsProgram, sets; chunk = 64) -> CellProgram

The program `op` at a run-time list of cells of the index sets `sets` (API_SPEC
§5.8, "Evaluation at cells"), evaluated `chunk` cells at a time. A rule that
reads another cell of a state along a cell set raises `compiler_refused_rule`;
a set that is not an index set of the program, or a state that lacks a cell
set and that the program reads or writes rows other than zero,
`range_box_invalid`.
"""
Base.@nospecializeinfer function cell_program(@nospecialize(op::RhsProgram), sets; chunk::Int = _LANE_CHUNK)
    S = String[String(s) for s in sets]
    isempty(S) && throw(_box_invalid("", "cell_program: at least one cell set is needed"))
    chunk > 0 || throw(_box_invalid(join(S, ", "), "cell_program: chunk must be positive"))
    lp = lanes(op, :columns, S; chunk = chunk)
    whole = tile_layout(op)
    lay = lane_layout(lp)
    find(n) = begin
        k = findfirst(b -> b.name == n, vcat(whole.u, whole.aux))
        k === nothing && throw(
            _box_invalid(join(S, ", "), "cell_program: the lane block '$n' has no whole-domain block")
        )
        vcat(whole.u, whole.aux)[k]
    end
    all_u = _CellCopy[_CellCopy(find(b.name), b.offset, S, "state") for b in lay.u]
    # A call gathers no state the program does not read (`state_reads`).
    u = _CellCopy[c for (b, c) in zip(lay.u, all_u) if b.name in op.reads]
    aux = _CellCopy[_CellCopy(find(b.name), b.offset, S, "auxiliary") for b in lay.aux]
    writes = Set{String}(op.writes)
    du = _CellCopy[c for (b, c) in zip(lay.u, all_u) if b.name in writes]
    return CellProgram(lp, S, copy(lp.exts), u, aux, du, whole.n_u, whole.n_aux)
end

pass_records(cp::CellProgram) = pass_records(cp.lanes)

rhs_workspace(cp::CellProgram) =
    CellWorkspace(rhs_workspace(cp.lanes), Float64[], Float64[], Float64[])

"""
    rhs!(du, cp::CellProgram, cw::CellWorkspace, u, aux, p, t, fs, cells) -> du

Evaluate `cp` at `cells` (an integer `[D, n]` matrix, column `c` cell `c`'s
1-based index on each cell set, rows in [`cell_program`](@ref)'s set order),
`u`, `aux` and `du` in the program's whole-domain [`tile_layout`](@ref). For
each listed cell, every element of every written state on that cell is set to
the whole-domain evaluation's value, bit for bit; every other element of `du`
is left as it was. A cell listed twice is evaluated twice, to the same value.
"""
function rhs!(
        du::AbstractVector, cp::CellProgram, cw::CellWorkspace, u::AbstractVector,
        aux::AbstractVector, p, t::Real, fs::ForcingSet, cells::AbstractMatrix
    )
    length(u) == cp.n_u || throw(
        DimensionMismatch("rhs!: `u` has $(length(u)) elements; the layout has $(cp.n_u)")
    )
    length(aux) == cp.n_aux || throw(
        DimensionMismatch("rhs!: `aux` has $(length(aux)) elements; the layout has $(cp.n_aux)")
    )
    length(du) == cp.n_u || throw(
        DimensionMismatch("rhs!: `du` has $(length(du)) elements; the layout has $(cp.n_u)")
    )
    size(cells, 1) == length(cp.sets) || throw(
        DimensionMismatch(
            "rhs!: `cells` has $(size(cells, 1)) rows; the cell sets are $(join(cp.sets, ", "))"
        )
    )
    n = size(cells, 2)
    n == 0 && return du
    _lane_check_cells(cp.lanes, cells, n, "rhs!")
    # An output view can overlap a later batch's inputs, including when a
    # cell is repeated and the caller uses its state buffer as output.
    u = Base.mightalias(du, u) ? copy(u) : u
    aux = Base.mightalias(du, aux) ? copy(aux) : aux
    p = p isa AbstractArray && Base.mightalias(du, p) ? copy(p) : p
    cells = Base.mightalias(du, cells) ? copy(cells) : cells
    lay = lane_layout(cp.lanes)
    chunk = min(cp.lanes.C, n)
    resize!(cw.u, lay.n_u * chunk)
    resize!(cw.aux, lay.n_aux * chunk)
    resize!(cw.du, lay.n_u * chunk)
    for first in 1:chunk:n
        batch = @view cells[:, first:min(first + chunk - 1, n)]
        m = size(batch, 2)
        for (copies, src, dst) in ((cp.u, u, cw.u), (cp.aux, aux, cw.aux))
            for c in copies, l in 1:m
                off = _cell_offset(c, batch, l)
                @inbounds for (e, slot) in enumerate(c.column)
                    dst[(c.offset + e - 1) * m + l] = src[slot + off]
                end
            end
        end
        bu = @view cw.u[1:(lay.n_u * m)]
        baux = @view cw.aux[1:(lay.n_aux * m)]
        bdu = @view cw.du[1:(lay.n_u * m)]
        rhs!(bdu, cp.lanes, cw.ws, bu, baux, p, t, fs, batch, m)
        for c in cp.du, l in 1:m
            off = _cell_offset(c, batch, l)
            @inbounds for (e, slot) in enumerate(c.column)
                du[slot + off] = cw.du[(c.offset + e - 1) * m + l]
            end
        end
    end
    return du
end
