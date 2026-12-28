# The region cover of an arrayed unknown (esm-spec §4.9.4 item 2, Q-149): the
# left-hand sides of the equations that write it must cover its index space
# exactly once. Checked at flatten by `_flat_balance_refusal`.
#
# A region is a box, one rising `_CoverAxis` per axis, or the whole variable
# (`_WHOLE`). A bounding-box tree prunes overlap queries on all axes, and the
# intersection of two ranges decides whether two stepped axes meet. A gap is
# found by bisecting the index space against the boxes' covered volume. Nothing
# here enumerates elements.

const _WHOLE = :whole

# The indices along one axis; the step is 1 when there is a single index.
const _CoverAxis = StepRange{Int, Int}

# The indices of `[start, step, stop]`, or `nothing` for a zero step.
function _cover_axis(start::Integer, step::Integer, stop::Integer)
    step == 0 && return nothing
    r = _CoverAxis(start, step, stop)
    length(r) == 1 && return _CoverAxis(start, 1, start)
    return step < 0 ? reverse(r) : r
end
_cover_axis(start::Integer, stop::Integer) = _CoverAxis(start, 1, stop)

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
    box = _CoverAxis[]
    for k in @view e.args[2:end]
        k isa IntExpr || return nothing
        push!(box, _cover_axis(k.value, k.value))
    end
    return box
end

# The box a `faq` left-hand side writes: its `expr` is an element write (as in
# `_lhs_region`) whose subscripts are `s`, `s + c` or `s - c`, one per output
# index of the `faq`, each output index an integer range or a `{from}`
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
    box = _CoverAxis[]
    for k in subs
        so = _offset_subscript(k)
        so === nothing && return nothing
        s, c = so
        (s in outs && !(s in seen)) || return nothing
        push!(seen, s)
        r = _faq_output_range(f, s, index_sets)
        r === nothing && return nothing
        push!(box, r .+ c)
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

# The range of the output index `s` of `f`: `[start, stop]`, `[start, step, stop]`,
# or `{from: set}` (no `of`) naming an `interval` set with a size, `1:size`.
function _faq_output_range(f::OpExpr, s::String, index_sets::AbstractDict)
    r = get(_ranges_dict(f), s, nothing)
    if r isa AbstractVector
        all(x -> x isa Integer && !(x isa Bool), r) || return nothing
        return length(r) in (2, 3) ? _cover_axis(r...) : nothing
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
    return _cover_axis(1, set.size::Int)
end

_box_volume(box) = prod(length, box; init = 1)

# The indices two axes share. The least common multiple of two steps can pass an
# `Int`, so stepped axes meet in `Int128`.
function _axis_intersect(a::_CoverAxis, b::_CoverAxis)
    step(a) == step(b) == 1 && return _cover_axis(max(first(a), first(b)), min(last(a), last(b)))
    common = intersect(StepRange{Int128, Int128}(a), StepRange{Int128, Int128}(b))
    return if isempty(common)
        _cover_axis(first(a), first(a) - 1)
    elseif length(common) == 1
        _cover_axis(first(common), first(common))
    else
        _CoverAxis(first(common), step(common), last(common))
    end
end

_box_intersect(a, b) = _CoverAxis[_axis_intersect(x, y) for (x, y) in zip(a, b)]

_axis_show(r) = length(r) == 1 ? string(first(r)) :
    step(r) == 1 ? "$(first(r)):$(last(r))" : "$(first(r)):$(step(r)):$(last(r))"

_box_show(name, box) = string(name, "[", join((_axis_show(r) for r in box), ", "), "]")

_element_show(name, el) = string(name, "[", join(el, ", "), "]")

"""
    _with_own_loops(lhs, rhs, registry) -> Union{ASTExpr, Nothing}

`lhs` with its loops written on it, or `nothing` when it has none to write. The
subscripts of a bare-index definition `index(u, k…) ~ faq{k…}(…)` are bound by its
right-hand side, read through references to the operators of `registry` (esm-spec
§6.3.1), so its left-hand side alone is `faq{k…}(index(u, k…))`. Any other form is
already complete, unless a subscript reads a loop symbol, a name with no dot, that
nothing binds this way.
"""
function _with_own_loops(lhs::ASTExpr, rhs::ASTExpr, registry)::Union{ASTExpr, Nothing}
    (lhs isa OpExpr && lhs.op == "index" && length(lhs.args) >= 2) || return lhs
    subscripts = lhs.args[2:end]
    any(sub -> any(!contains('.'), free_variables(sub)), subscripts) || return lhs
    rhs = _expanded_root(rhs, registry)
    (rhs isa OpExpr && rhs.op == "faq" && lhs.args[1] isa VarExpr) || return nothing
    all(sub -> sub isa VarExpr, subscripts) || return nothing
    loops = String[sub.name for sub in subscripts]
    declared = _ranges_dict(rhs)
    rhs.output_idx == loops && all(in(keys(declared)), loops) || return nothing
    return OpExpr(
        "faq", ASTExpr[]; output_idx = Any[loops...], expr_body = lhs,
        ranges = Dict{String, Any}(s => declared[s] for s in loops)
    )
end

"""
    _same_cells(a, b, shape, index_sets) -> Bool

Whether the left-hand sides `a` and `b` write the same elements of one variable
in the same loops, so their right-hand sides add element by element
(esm-libraries-spec §4.7.1 step 3).

Both name the same variable, whose declared `shape` is given when it has one.
Equal left-hand sides do, and two whole-variable ones. A whole-variable and a
per-cell one do when the per-cell one runs over the whole variable, one loop per
axis in axis order. Two per-cell ones do when, pairing their output indices in
order, the ranges visit the same indices in the same order and the subscripts are
equal. A form this cannot decide does not.
"""
function _same_cells(a::ASTExpr, b::ASTExpr, shape, index_sets::AbstractDict)::Bool
    _expr_equal(a, b) && return true
    whole_a, whole_b = _writes_whole_variable(a), _writes_whole_variable(b)
    whole_a && whole_b && return true
    shape = shape === nothing || isempty(shape) ? nothing : shape
    if whole_a || whole_b
        cells = _lhs_cells(whole_a ? b : a)
        return cells !== nothing && _covers_whole_variable(cells, shape, index_sets)
    end
    x, y = _lhs_cells(a), _lhs_cells(b)
    (x === nothing || y === nothing) && return false
    length(x.loops) == length(y.loops) || return false
    length(x.subscripts) == length(y.subscripts) || return false
    paired = Dict{String, String}(zip(y.loops, x.loops))
    for (i, j) in zip(x.subscripts, y.subscripts)
        j = _rename_variables(j, paired)
        at = _offset_subscript(i)
        _expr_equal(i, j) || (at !== nothing && at == _offset_subscript(j)) || return false
    end
    return all(zip(x.loops, x.ranges, y.ranges)) do (s, ours, theirs)
        axis = shape === nothing || length(shape) != length(x.subscripts) ? nothing :
            findfirst(k -> first(something(_offset_subscript(k), (nothing, 0))) == s, x.subscripts)
        if theirs isa IndexSetRef
            theirs = IndexSetRef(theirs.from; of = String[get(paired, p, p) for p in theirs.of])
        end
        _same_range(ours, theirs, axis === nothing ? nothing : shape[axis], index_sets)
    end
end

# `x` or `D(x)`, not an element or a per-cell form.
_writes_whole_variable(lhs::ASTExpr) = _without_derivative(lhs) isa VarExpr

# `lhs` without one enclosing time derivative.
_without_derivative(lhs::ASTExpr) =
    _is_time_derivative(lhs) && !isempty(lhs.args) ? lhs.args[1] : lhs

# A per-cell left-hand side as the output indices of its `faq` with their
# ranges (none for `index(u, …)`) and the subscripts of the variable, or
# `nothing` when it is not one or its `faq` does more than range over its
# output indices.
function _lhs_cells(lhs::ASTExpr)
    node = _without_derivative(lhs)
    node isa OpExpr || return nothing
    loops, ranges = String[], Any[]
    if node.op == "faq"
        (node.filter === nothing && node.join === nothing && node.key === nothing) || return nothing
        (node.output_idx === nothing || node.expr_body === nothing) && return nothing
        all(s -> s isa AbstractString, node.output_idx) || return nothing
        append!(loops, node.output_idx)
        declared = _ranges_dict(node)
        (allunique(loops) && issetequal(loops, keys(declared))) || return nothing
        append!(ranges, (declared[s] for s in loops))
        node = _without_derivative(node.expr_body)
    end
    (node isa OpExpr && node.op == "index" && length(node.args) >= 2) || return nothing
    node.args[1] isa VarExpr || return nothing
    return (; loops, ranges, subscripts = node.args[2:end])
end

function _covers_whole_variable(cells, shape, index_sets)
    n = length(cells.loops)
    length(cells.subscripts) == n || return false
    shape === nothing || length(shape) == n || return false
    return all(enumerate(cells.loops)) do (axis, s)
        _offset_subscript(cells.subscripts[axis]) == (s, 0) || return false
        r = cells.ranges[axis]
        shape === nothing ||
            return _same_range(IndexSetRef(shape[axis]), r, shape[axis], index_sets)
        r isa IndexSetRef && return isempty(r.of)
        # No declared extent: a range that starts at 1 may be all of it.
        visited = _visited_indices(r, nothing, index_sets)
        return visited !== nothing && first(visited) == 1 && step(visited) == 1
    end
end

# Two ranges visit the same indices in the same order. Two that both name an
# index set name the same one: a `faq` aligns by the names of its sets
# (esm-spec §4.3.4), not by their sizes.
function _same_range(a, b, axis, index_sets)
    a isa IndexSetRef && b isa IndexSetRef && return a.from == b.from && a.of == b.of
    visited = _visited_indices(a, axis, index_sets)
    return visited !== nothing && visited == _visited_indices(b, axis, index_sets)
end

# The indices a range visits, in order, or `nothing`. A `{from}` range is read
# only when its set is the axis's own, or the axis has none.
function _visited_indices(r, axis, index_sets)
    if r isa IndexSetRef
        (isempty(r.of) && (axis === nothing || axis == r.from)) || return nothing
        return _interval_extent(index_sets, r.from)
    end
    (r isa AbstractVector && length(r) in (2, 3)) || return nothing
    all(x -> x isa Integer && !(x isa Bool), r) || return nothing
    start, by, stop = length(r) == 2 ? (r[1], 1, r[2]) : r
    by == 0 && return nothing
    visited = _CoverAxis(start, by, stop)
    return length(visited) == 1 ? _CoverAxis(start, 1, start) : visited
end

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
    boxes = Vector{_CoverAxis}[r for r in regions if r !== _WHOLE]
    n_whole = length(regions) - length(boxes)
    rank = isempty(boxes) ? nothing : length(boxes[1])
    all(b -> length(b) == rank, boxes) || return nothing
    space = _declared_index_space(var, index_sets)
    space === nothing && haskey(lifted, name) && (space = _CoverAxis[_cover_axis(1, n) for n in lifted[name]])
    space !== nothing && rank !== nothing && length(space) != rank && return nothing
    if space === nothing && rank !== nothing
        nonempty = filter(b -> _box_volume(b) > 0, boxes)
        isempty(nonempty) && return nothing
        space = _CoverAxis[
            _cover_axis(minimum(first(b[d]) for b in nonempty), maximum(last(b[d]) for b in nonempty))
                for d in 1:rank
        ]
    end
    filled = filter(b -> _box_volume(b) > 0, boxes)
    # A whole-variable equation covers everything, so any other region overlaps it.
    if n_whole >= 1 && n_whole + length(filled) >= 2
        other = isempty(filled) ? "$name (whole)" : _box_show(name, filled[1])
        el = !isempty(filled) ? first.(filled[1]) : space === nothing ? nothing : first.(space)
        el === nothing && return "the equations writing $name write it whole $n_whole times " *
            "(esm-spec §4.9.4)"
        return _written_twice(name, space, el, "$name (whole)", other)
    end
    n_whole == 1 && return nothing
    return _box_cover_refusal(name, filled, space)
end

_of_space(name, space) = space === nothing ? "" : " of its index space $(_box_show(name, space))"

_written_twice(name, space, el, a, b) =
    "the equations writing $name write element $(_element_show(name, el)) twice, by the " *
    "regions $a and $b; their left-hand sides must cover each " *
    "element$(_of_space(name, space)) exactly once (esm-spec §4.9.4)"

# Whether the non-empty boxes `filled` cover the index space `space` of `name`
# exactly once: `nothing`, or the refusal's message.
function _box_cover_refusal(name::String, filled, space)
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
            return _written_twice(
                name, space, first.(_box_intersect(a, b)), _box_show(name, a), _box_show(name, b)
            )
        end
    end
    # Disjoint and inside: they cover the space when their volumes sum to it.
    gap = _first_uncovered(space, filled)
    gap === nothing && return nothing
    return "the equations writing $name leave element $(_element_show(name, gap)) " *
        "written by none of them; their left-hand sides must cover each element$(_of_space(name, space)) " *
        "exactly once (esm-spec §4.9.4)"
end

# Project an exact strip partition to its only varying axis and chain its ranges
# by start, one chain per residue class of their common step. Leave gaps and
# overlaps to the diagnostic sweep.
function _strips_cover(boxes, space)
    length(boxes) >= 2 || return false
    axis = findfirst(d -> boxes[1][d] != space[d], eachindex(space))
    axis === nothing && return false
    stride = 0
    ends = Dict{Int, Int}()
    for box in boxes
        all(d -> d == axis || box[d] == space[d], eachindex(space)) || return false
        lo, hi = first(box[axis]), last(box[axis])
        # A single index has no spacing and joins any chain.
        if lo != hi
            stride in (0, step(box[axis])) || return false
            stride = step(box[axis])
        end
        haskey(ends, lo) && return false
        ends[lo] = hi
    end
    stride = max(stride, 1)
    start, stop = first(space[axis]), last(space[axis])
    # A missing start fails at once, so a large step still costs O(boxes).
    for class in start:min(start + stride - 1, stop)
        while class <= stop
            hi = pop!(ends, class, nothing)
            hi === nothing && return false
            class = hi + stride
        end
    end
    return isempty(ends)
end

_box_dense(box) = all(r -> step(r) == 1, box)

# A balanced k-d tree over the lower and upper endpoints of each box axis.
# An overlap is an orthogonal query in 2d dimensions. Nodes wholly inside it
# contribute their earliest sweep rank without descent, for O(n^(1 - 1/(2d)))
# visits per query at fixed box rank d. Two stepped boxes can interleave, so a
# node holding one (`dense` is false) is searched to its leaves.
struct _CoverBoxIndex
    bounds::Vector{_CoverAxis}
    inner::Vector{Tuple{Int, Int}}
    earliest::Int
    dense::Bool
    children::Union{Nothing, Vector{_CoverBoxIndex}}
end

function _cover_box_index(boxes, order, depth = 0)
    if length(order) == 1
        k = only(order)
        box = boxes[k]
        return _CoverBoxIndex(box, [(first(r), last(r)) for r in box], k, _box_dense(box), nothing)
    end
    rank = length(boxes[first(order)])
    axis = mod(depth, rank) + 1
    endpoint = iseven(depth ÷ rank) ? first : last
    sort!(order; by = k -> endpoint(boxes[k][axis]))
    mid = length(order) ÷ 2
    left = _cover_box_index(boxes, view(order, 1:mid), depth + 1)
    right = _cover_box_index(boxes, view(order, (mid + 1):length(order)), depth + 1)
    bounds = _CoverAxis[
        _cover_axis(min(first(a), first(b)), max(last(a), last(b)))
            for (a, b) in zip(left.bounds, right.bounds)
    ]
    inner = [
        (max(a[1], b[1]), min(a[2], b[2])) for (a, b) in zip(left.inner, right.inner)
    ]
    return _CoverBoxIndex(
        bounds, inner, min(left.earliest, right.earliest), left.dense && right.dense, [left, right]
    )
end

function _cover_first_before(index::_CoverBoxIndex, box, before::Int)
    index.earliest >= before && return before
    for (a, b) in zip(index.bounds, box)
        (first(a) > last(b) || first(b) > last(a)) && return before
    end
    index.dense && _box_dense(box) &&
        all(lo <= last(b) && first(b) <= hi for ((lo, hi), b) in zip(index.inner, box)) &&
        return index.earliest
    if index.children === nothing
        return any(isempty, _box_intersect(index.bounds, box)) ? before : index.earliest
    end
    left, right = index.children
    return _cover_first_before(right, box, _cover_first_before(left, box, before))
end

# The declared `shape` of `var` as boxes `1:size` per axis, when every index set
# in it is an `interval` with a size; else `nothing`.
function _declared_index_space(var, index_sets::AbstractDict)
    (var === nothing || !_is_array_shape(var.shape)) && return nothing
    space = _CoverAxis[]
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
function _first_uncovered(space::Vector{_CoverAxis}, boxes)
    covered(sp, bs) = sum((_box_volume(_box_intersect(b, sp)) for b in bs); init = 0)
    covered(space, boxes) == _box_volume(space) && return nothing
    while _box_volume(space) > 1
        d = argmax(length.(space))
        r = space[d]
        mid = first(r) + length(r) ÷ 2 - 1
        low = copy(space)
        low[d] = _cover_axis(first(r), mid)
        meets(sp) = b -> all(!isempty, _box_intersect(b, sp))
        boxes = filter(meets(space), boxes)
        if covered(low, boxes) < _box_volume(low)
            space = low
        else
            space = copy(space)
            space[d] = _cover_axis(mid + 1, last(r))
        end
    end
    return first.(space)
end
