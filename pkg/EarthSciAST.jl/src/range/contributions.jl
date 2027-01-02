# Adding what the lanes contribute to a state (API_SPEC §5.8, "Shares of a
# total"): which element of the state each slot of a share block belongs to.

# The extents of the axes of the state `name`, and its number of elements.
function _share_dims(lp::LaneProgram, name::AbstractString)
    dims = get(lp.share_dims, name, nothing)
    dims === nothing && throw(ArgumentError("the lane program holds no share of a state '$name'"))
    return dims
end

function _check_share_cells(lp::LaneProgram, cells::AbstractMatrix, n::Integer, what::String)
    D, L = size(cells)
    D == length(lp.sets) || throw(
        DimensionMismatch("$what: `cells` has $D rows; the program has $(length(lp.sets)) lane sets")
    )
    0 <= n <= L || throw(DimensionMismatch("$what: n = $n lanes of an L = $L batch"))
    for l in 1:Int(n), d in 1:D
        1 <= cells[d, l] <= lp.exts[d] || throw(
            ArgumentError("$what: cell $(cells[d, l]) of lane $l is outside '$(lp.sets[d])' (1..$(lp.exts[d]))")
        )
    end
    return L
end

"""
    share_elements!(out, lanes::LaneProgram, block::LaneBlock, cells, n) -> out

The element of its state each slot of the share block `block` of
[`lane_layout`](@ref) belongs to, for the lanes `1:n` of the `[D, L]` matrix
`cells`: column-major in the state's shape, from 1. `out` is laid out as the block
is: element `e` of lane `l` at `(e - 1)·L + l`. The other lanes' entries are left
as they are. Allocates nothing.
"""
function share_elements!(
        out::AbstractVector{<:Integer}, lp::LaneProgram, block::LaneBlock, cells::AbstractMatrix, n::Integer
    )
    dims = _share_dims(lp, block.name)
    valid = any(lp.share_blocks[block.name]) do i
        b = lp.layout.u[i]
        b === block || (
            b.offset == block.offset && b.name == block.name && b.share == block.share &&
                b.positions == block.positions && b.extents == block.extents && b.sets == block.sets
        )
    end
    valid ||
        throw(ArgumentError("share_elements!: the block of '$(block.name)' is not of this lane program"))
    L = _check_share_cells(lp, cells, n, "share_elements!")
    m = prod(block.extents; init = 1)
    length(out) == m * L ||
        throw(DimensionMismatch("share_elements!: `out` has $(length(out)) entries; the block has $(m * L)"))
    for l in 1:Int(n)
        base = _share_base(block, dims, cells, l)
        for e in 1:m
            out[(e - 1) * L + l] = base + _share_free(block, dims, e)
        end
    end
    return out
end

"""
    add_shares!(out, lanes::LaneProgram, state, du, cells, n) -> out

Add what the lanes `1:n` of a call contribute to the state `state` to `out`, the
state's elements (column-major; one element for a 0-d state). `du` is the call's
and `cells` its cells.

The lanes are added in their order, each lane's blocks in layout order and each
block's elements in theirs. Calls that list the same cells in the same order so
give `out` the same bits, however many lanes each holds. Allocates nothing.
"""
function add_shares!(
        out::AbstractVector, lp::LaneProgram, state::AbstractString, du::AbstractVector,
        cells::AbstractMatrix, n::Integer
    )
    dims = _share_dims(lp, state)
    L = _check_share_cells(lp, cells, n, "add_shares!")
    length(du) == lp.layout.n_u * L || throw(
        DimensionMismatch("add_shares!: `du` has $(length(du)) entries; the batch has $(lp.layout.n_u * L)")
    )
    length(out) == prod(dims; init = 1) || throw(
        DimensionMismatch("add_shares!: `out` has $(length(out)) entries; '$state' has $(prod(dims; init = 1))")
    )
    blocks = lp.share_blocks[state]
    for l in 1:Int(n), i in blocks
        block = lp.layout.u[i]
        base = _share_base(block, dims, cells, l)
        for e in 1:prod(block.extents; init = 1)
            out[base + _share_free(block, dims, e)] += du[(block.offset + e - 1) * L + l]
        end
    end
    return out
end

# The element at the first of every free position, for lane `l`.
function _share_base(block::LaneBlock, dims::Vector{Int}, cells, l::Int)
    at, stride = 1, 1
    for (d, x) in enumerate(block.positions)
        i = x.offset + (x.kind === :cell ? Int(cells[x.set, l]) : x.kind === :free ? 1 : 0)
        at += (i - 1) * stride
        stride *= dims[d]
    end
    return at
end

# How far element `e` of the block is from its first along the free positions.
function _share_free(block::LaneBlock, dims::Vector{Int}, e::Int)
    at, stride, left, k = 0, 1, e - 1, 0
    for (d, x) in enumerate(block.positions)
        if x.kind === :free
            k += 1
            left, i = divrem(left, block.extents[k])
            at += i * stride
        end
        stride *= dims[d]
    end
    return at
end
