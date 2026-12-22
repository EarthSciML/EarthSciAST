# The region cover of an arrayed unknown (esm-spec §4.9.4 item 2, Q-149): the
# left-hand sides of the equations that write it must cover its index space
# exactly once. Checked at flatten by `_flat_balance_refusal`.
#
# A region is a box, one `UnitRange{Int}` per axis, or the whole variable
# (`_WHOLE`). A bounding-box tree prunes overlap queries on all axes. A gap
# is found by bisecting the index space against the boxes' covered volume.

const _WHOLE = :whole

# The region the left-hand side `lhs` writes: `_WHOLE` for the variable itself
# (`u`, `D(u)`), a box for an `index` with integer-literal subscripts or a `faq`
# over one, `nothing` for any other form (an unanalysable region, whose
# unknown's cover is not checked). `index_sets` gives the sizes of the interval
# sets a `faq` range names with `{from}`.
function _lhs_region(lhs::ASTExpr, index_sets::AbstractDict)
    lhs isa VarExpr && return _WHOLE
    lhs isa OpExpr || return nothing
    if _is_time_derivative(lhs)
        length(lhs.args) == 1 || return nothing
        inner = lhs.args[1]
        inner isa VarExpr && return _WHOLE
        # `D(index(u, k…))`: the element the `index` writes.
        return inner isa OpExpr && inner.op == "index" ? _index_region(inner) : nothing
    end
    lhs.op == "index" && return _index_region(lhs)
    lhs.op == "faq" && return _faq_region(lhs, index_sets)
    return nothing
end

# The target `u` of an `index(u, …)` or `index(D(u), …)` write, else `nothing`.
function _indexed_target(e::OpExpr)
    (e.op == "index" && length(e.args) >= 2) || return nothing
    head = e.args[1]
    head isa VarExpr && return head
    head isa OpExpr && _is_time_derivative(head) && length(head.args) == 1 &&
        head.args[1] isa VarExpr && return head.args[1]
    return nothing
end

# The one-element box of `index(u, k₁, …, kₙ)` with integer-literal subscripts.
function _index_region(e::OpExpr)
    _indexed_target(e) === nothing && return nothing
    box = UnitRange{Int}[]
    for k in @view e.args[2:end]
        k isa IntExpr || return nothing
        push!(box, k.value:k.value)
    end
    return box
end

# The box a `faq` left-hand side writes: its `expr` is an element write (as in
# `_lhs_region`) whose subscripts are `s`, `s + c` or `s - c`, one per output
# index of the `faq`, each output index a unit-step integer range or a `{from}`
# interval set (no `of`).
function _faq_region(f::OpExpr, index_sets::AbstractDict)
    (f.filter === nothing && f.join === nothing && f.regions === nothing) || return nothing
    f.output_idx === nothing && return nothing
    all(s -> s isa AbstractString, f.output_idx) || return nothing
    outs = String[String(s) for s in f.output_idx]
    allunique(outs) || return nothing
    body = f.expr_body
    body isa OpExpr || return nothing
    if _is_time_derivative(body)
        length(body.args) == 1 || return nothing
        body = body.args[1]
        body isa OpExpr || return nothing
    end
    _indexed_target(body) === nothing && return nothing
    subs = @view body.args[2:end]
    length(subs) == length(outs) || return nothing
    seen = Set{String}()
    box = UnitRange{Int}[]
    for k in subs
        so = _offset_subscript(k)
        so === nothing && return nothing
        s, c = so
        (s in outs && !(s in seen)) || return nothing
        push!(seen, s)
        r = _faq_output_range(f, s, index_sets)
        r === nothing && return nothing
        push!(box, (first(r) + c):(last(r) + c))
    end
    return box
end

# `(s, c)` for a subscript `s`, `s + c`, `c + s` or `s - c` with `c` an integer
# literal; `nothing` otherwise.
function _offset_subscript(k::ASTExpr)
    k isa VarExpr && return (k.name, 0)
    (k isa OpExpr && length(k.args) == 2) || return nothing
    a, b = k.args
    if k.op == "+"
        a isa VarExpr && b isa IntExpr && return (a.name, b.value)
        a isa IntExpr && b isa VarExpr && return (b.name, a.value)
    elseif k.op == "-"
        a isa VarExpr && b isa IntExpr && return (a.name, -b.value)
    end
    return nothing
end

# The range of the output index `s` of `f`: `[start, stop]`, `[start, 1, stop]`,
# or `{from: set}` (no `of`) naming an `interval` set with a size, `1:size`.
function _faq_output_range(f::OpExpr, s::String, index_sets::AbstractDict)
    r = get(_ranges_dict(f), s, nothing)
    if r isa AbstractVector
        all(x -> x isa Integer && !(x isa Bool), r) || return nothing
        length(r) == 2 && return Int(r[1]):Int(r[2])
        length(r) == 3 && r[2] == 1 && return Int(r[1]):Int(r[3])
        return nothing
    end
    from, of = if r isa AbstractDict
        get(r, "from", nothing), get(r, "of", nothing)
    elseif r isa IndexSetRef
        r.from, r.of
    else
        return nothing
    end
    (from isa AbstractString && (of === nothing || isempty(of))) || return nothing
    return _interval_extent(index_sets, String(from))
end

# `1:size` of the `interval` index set `name`, or `nothing`.
function _interval_extent(index_sets::AbstractDict, name::String)
    set = get(index_sets, name, nothing)
    (set isa IndexSet && set.kind == "interval" && set.size !== nothing) || return nothing
    return 1:(set.size::Int)
end

_box_volume(box) = prod(length, box; init = 1)

_box_intersect(a, b) = UnitRange{Int}[max(first(x), first(y)):min(last(x), last(y)) for (x, y) in zip(a, b)]

_box_show(name, box) = string(
    name, "[",
    join((length(r) == 1 ? string(first(r)) : "$(first(r)):$(last(r))" for r in box), ", "), "]"
)

_element_show(name, el) = string(name, "[", join(el, ", "), "]")

"""
    _region_cover_refusal(name, var, lhss, index_sets, lifted) -> Union{String, Nothing}

Whether the regions the left-hand sides `lhss` write cover the index space of
the arrayed unknown `name` (declared as `var`) exactly once (esm-spec §4.9.4
item 2, Q-149): `nothing` when they do or when the cover cannot be analysed (a
left-hand side of another form, subscript ranks that disagree), else the
refusal's message naming the unknown and one element left uncovered, written
twice, or written outside the space.

The index space is the declared `shape` when every index set in it is an
`interval` with a size, else the extents the pointwise lift gave `name`
(`lifted`), else the smallest box holding every element written: on each axis
from the smallest index written to the largest (an undeclared array may start
at an origin other than `1`).
"""
function _region_cover_refusal(
        name::String, var::Union{ModelVariable, Nothing}, lhss,
        index_sets::AbstractDict, lifted::AbstractDict
    )
    regions = Any[_lhs_region(l, index_sets) for l in lhss]
    any(isnothing, regions) && return nothing
    boxes = Vector{UnitRange{Int}}[r for r in regions if r !== _WHOLE]
    n_whole = length(regions) - length(boxes)
    rank = isempty(boxes) ? nothing : length(boxes[1])
    all(b -> length(b) == rank, boxes) || return nothing
    space = _declared_index_space(var, index_sets)
    space === nothing && haskey(lifted, name) && (space = UnitRange{Int}[1:n for n in lifted[name]])
    space !== nothing && rank !== nothing && length(space) != rank && return nothing
    if space === nothing && rank !== nothing
        nonempty = filter(b -> _box_volume(b) > 0, boxes)
        isempty(nonempty) && return nothing
        space = UnitRange{Int}[
            minimum(first(b[d]) for b in nonempty):maximum(last(b[d]) for b in nonempty)
                for d in 1:rank
        ]
    end
    where_ = space === nothing ? "" : " of its index space $(_box_show(name, space))"
    twice(el, a, b) = "the equations writing $name write element $(_element_show(name, el)) " *
        "twice, by the regions $a and $b; their left-hand sides must cover each " *
        "element$where_ exactly once"
    filled = filter(b -> _box_volume(b) > 0, boxes)
    # A whole-variable equation covers everything, so any other region overlaps it.
    if n_whole >= 1 && n_whole + length(filled) >= 2
        other = isempty(filled) ? "$name (whole)" : _box_show(name, filled[1])
        el = !isempty(filled) ? first.(filled[1]) : space === nothing ? nothing : first.(space)
        el === nothing && return "the equations writing $name write it whole $n_whole times " *
            "(esm-spec §4.9.4)"
        return twice(el, "$name (whole)", other) * " (esm-spec §4.9.4)"
    end
    n_whole == 1 && return nothing
    # Every region inside the space.
    for b in filled
        all(((r, s),) -> first(r) >= first(s) && last(r) <= last(s), zip(b, space)) && continue
        el = [first(r) < first(s) ? first(r) : last(r) > last(s) ? last(r) : first(r) for (r, s) in zip(b, space)]
        return "the equations writing $name write element $(_element_show(name, el)), outside " *
            "its index space $(_box_show(name, space)), by the region $(_box_show(name, b)) " *
            "(esm-spec §4.9.4)"
    end
    _strips_cover(filled, space) && return nothing
    # Retain the first-axis sweep order for overlap diagnostics.
    ordered = sort(filled; by = b -> first(b[1]))
    if any(k -> last(ordered[k - 1][1]) >= first(ordered[k][1]), 2:length(ordered))
        index = _cover_box_index(ordered, collect(eachindex(ordered)))
        for (k, b) in enumerate(ordered)
            j = _cover_first_before(index, b, k)
            j < k || continue
            a = ordered[j]
            return twice(first.(_box_intersect(a, b)), _box_show(name, a), _box_show(name, b)) *
                " (esm-spec §4.9.4)"
        end
    end
    # Disjoint and inside: they cover the space when their volumes sum to it.
    gap = _first_uncovered(space, filled)
    gap === nothing && return nothing
    return "the equations writing $name leave element $(_element_show(name, gap)) " *
        "written by none of them; their left-hand sides must cover each element$where_ " *
        "exactly once (esm-spec §4.9.4)"
end

# Project an exact strip partition to its only varying axis and chain its
# intervals by start. Leave gaps and overlaps to the diagnostic sweep.
function _strips_cover(boxes, space)
    length(boxes) >= 2 || return false
    axis = findfirst(d -> boxes[1][d] != space[d], eachindex(space))
    axis === nothing && return false
    ends = Dict{Int, Int}()
    for box in boxes
        all(d -> d == axis || box[d] == space[d], eachindex(space)) || return false
        lo, hi = first(box[axis]), last(box[axis])
        haskey(ends, lo) && return false
        ends[lo] = hi
    end
    next, stop = first(space[axis]), last(space[axis])
    for i in eachindex(boxes)
        hi = get(ends, next, nothing)
        hi === nothing && return false
        hi == stop && return i == length(boxes)
        next = hi + 1
    end
    return false
end

# A balanced k-d tree over the lower and upper endpoints of each box axis.
# An overlap is an orthogonal query in 2d dimensions. Nodes wholly inside it
# contribute their earliest sweep rank without descent, for O(n^(1 - 1/(2d)))
# visits per query at fixed box rank d.
struct _CoverBoxIndex
    bounds::Vector{UnitRange{Int}}
    inner::Vector{Tuple{Int, Int}}
    earliest::Int
    children::Union{Nothing, Vector{_CoverBoxIndex}}
end

function _cover_box_index(boxes, order, depth = 0)
    if length(order) == 1
        k = only(order)
        box = boxes[k]
        return _CoverBoxIndex(box, [(first(r), last(r)) for r in box], k, nothing)
    end
    rank = length(boxes[first(order)])
    axis = mod(depth, rank) + 1
    endpoint = iseven(depth ÷ rank) ? first : last
    sort!(order; by = k -> endpoint(boxes[k][axis]))
    mid = length(order) ÷ 2
    left = _cover_box_index(boxes, view(order, 1:mid), depth + 1)
    right = _cover_box_index(boxes, view(order, (mid + 1):length(order)), depth + 1)
    bounds = UnitRange{Int}[
        min(first(a), first(b)):max(last(a), last(b)) for (a, b) in zip(left.bounds, right.bounds)
    ]
    inner = [
        (max(a[1], b[1]), min(a[2], b[2])) for (a, b) in zip(left.inner, right.inner)
    ]
    return _CoverBoxIndex(bounds, inner, min(left.earliest, right.earliest), [left, right])
end

function _cover_first_before(index::_CoverBoxIndex, box, before::Int)
    index.earliest >= before && return before
    for (a, b) in zip(index.bounds, box)
        (first(a) > last(b) || first(b) > last(a)) && return before
    end
    all(lo <= last(b) && first(b) <= hi for ((lo, hi), b) in zip(index.inner, box)) &&
        return index.earliest
    left, right = index.children
    return _cover_first_before(right, box, _cover_first_before(left, box, before))
end

# The declared `shape` of `var` as boxes `1:size` per axis, when every index set
# in it is an `interval` with a size; else `nothing`.
function _declared_index_space(var, index_sets::AbstractDict)
    (var === nothing || !_is_array_shape(var.shape)) && return nothing
    space = UnitRange{Int}[]
    for s in var.shape
        r = _interval_extent(index_sets, String(s))
        r === nothing && return nothing
        push!(space, r)
    end
    return space
end

# One element of `space` that none of the disjoint `boxes` covers, or `nothing`
# when they cover it all: halve the space along its longest axis toward a half
# whose covered volume falls short of its own, until one element is left.
function _first_uncovered(space::Vector{UnitRange{Int}}, boxes)
    covered(sp, bs) = sum((_box_volume(_box_intersect(b, sp)) for b in bs); init = 0)
    covered(space, boxes) == _box_volume(space) && return nothing
    while _box_volume(space) > 1
        d = argmax(length.(space))
        r = space[d]
        mid = first(r) + length(r) ÷ 2 - 1
        low = copy(space)
        low[d] = first(r):mid
        meets(sp) = b -> all(!isempty, _box_intersect(b, sp))
        boxes = filter(meets(space), boxes)
        if covered(low, boxes) < _box_volume(low)
            space = low
        else
            space = copy(space)
            space[d] = (mid + 1):last(r)
        end
    end
    return first.(space)
end
