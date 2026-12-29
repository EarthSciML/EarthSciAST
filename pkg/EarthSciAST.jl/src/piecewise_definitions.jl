# Arrays defined in pieces, and arrays without index sets read by position.
#
# An arrayed unknown may be defined by several equations whose left-hand sides
# cover it exactly once (esm-spec §4.9.4, §6.3.1): `w[1] ~ a` beside
# `faq{k in 2:5}(w[k]) ~ b`. `_combine_piecewise_definitions` rewrites them as
# the one whole-array definition they denote, so every later stage sees a single
# `w ~ …`:
#
#   * pieces that do not read `w` become a `makearray`: a region per piece, or,
#     where some range over a stepped axis, a region per box of `_piece_tree`;
#   * pieces that read `w` itself become one `faq` over `w` whose body finds the
#     piece a cell belongs to by the cuts of `_piece_tree`: an ordinary
#     recurrence (esm-spec §4.3.1.1).
#
# `_spread_whole_array_rhs` gives an array without index sets that a whole-array
# equation reads the frame of its target (esm-spec §4.3.4 rule 2): an axis of one
# element repeats and missing trailing axes are padded.

# The cells one left-hand side writes along one axis of its unknown, `cells`, and
# how it names them: `symbol + offset`, `symbol` an output index over the index
# set `source` if it is over one, or `nothing` for a literal subscript. `visits` are the
# same cells in the order of the output index, which may descend.
struct _PieceAxis
    visits::StepRange{Int, Int}
    cells::_CoverAxis
    symbol::Union{Nothing, String}
    offset::Int
    source::Union{Nothing, String}
end

_PieceAxis(visits, symbol, offset, source) =
    _PieceAxis(visits, _cover_axis(first(visits), step(visits), last(visits)), symbol, offset, source)

# One equation defining some cells: an axis per axis of the unknown and `frame`,
# the axis each output index of the left-hand side names, in `output_idx` order. An
# array on the right-hand side aligns with the frame. `at_cell` says that the right-hand
# side reads the left-hand side's symbols beside or inside an array.
struct _Piece
    eq::Equation
    axes::Vector{_PieceAxis}
    frame::Vector{Int}
    at_cell::Bool
end

# The box of cells a piece writes, as region_cover.jl spells it.
_piece_box(p::_Piece) = _CoverAxis[_cover_axis(first(a.cells), step(a.cells), last(a.cells)) for a in p.axes]

# The cell written, a subscript per axis, in the left-hand side's symbols.
_piece_cell(p::_Piece) = ASTExpr[
    a.symbol === nothing ? IntExpr(first(a.cells)) : _shift_index_position(VarExpr(a.symbol), a.offset)
        for a in p.axes
]

# `M.sub.` for `M.sub.w`, "" for an unqualified name.
function _name_scope(name::String)
    at = findlast('.', name)
    return at === nothing ? "" : name[1:at]
end

# The left-hand side of the bare-index form `index(w, k) ~ faq{k}(…)` with its loops
# written on it, `nothing` when the right-hand side does not bind them. Any other
# left-hand side is returned as it stands. Flatten has namespaced a symbol that only
# a left-hand side reads (`M.k`).
function _framed_piece_lhs(eq::Equation, scope::String, declared)
    lhs = eq.lhs::OpExpr
    lhs.op == "index" || return lhs
    any(a -> !(a isa IntExpr), view(lhs.args, 2:length(lhs.args))) || return lhs
    (eq.rhs isa OpExpr && _is_array_faq(eq.rhs)) || return nothing
    subs = ASTExpr[
        a isa VarExpr && !(a.name in declared) ? VarExpr(String(chopprefix(a.name, scope))) : a
            for a in view(lhs.args, 2:length(lhs.args))
    ]
    outputs = String[a.name for a in subs if a isa VarExpr]
    bound = _ranges_dict(eq.rhs)
    (outputs == eq.rhs.output_idx && all(in(keys(bound)), outputs)) || return nothing
    return OpExpr(
        "faq", ASTExpr[]; output_idx = Any[outputs...],
        ranges = Dict{String, Any}(s => bound[s] for s in outputs),
        expr_body = OpExpr("index", ASTExpr[lhs.args[1]; subs])
    )
end

# The cells `eq` defines, or `nothing` when its left-hand side is neither an
# `index` with literal subscripts nor a `faq` over an `index` whose subscripts are
# literals and its output indices, each once and shifted by a literal.
function _definition_piece(eq::Equation, name::String, declared, index_sets, derived_extents)
    scope = _name_scope(name)
    lhs = _framed_piece_lhs(eq, scope, declared)
    cells = lhs === nothing ? nothing : _lhs_cells(lhs)
    (cells === nothing || (_is_faq_op(lhs.op) && lhs.distinct === true)) && return nothing
    axes = _PieceAxis[]
    for sub in cells.subscripts
        if sub isa IntExpr
            k = Int(sub.value)
            push!(axes, _PieceAxis(_cover_axis(k, k), nothing, 0, nothing))
            continue
        end
        shifted = _offset_subscript(sub)
        shifted === nothing && return nothing
        symbol, offset = shifted
        at = findfirst(isequal(symbol), cells.loops)
        at === nothing && return nothing
        spec = cells.ranges[at]
        range = _cell_static_range(spec, index_sets, derived_extents)
        range === nothing && return nothing
        source = spec isa IndexSetRef ? spec.from : nothing
        push!(axes, _PieceAxis(StepRange{Int, Int}(range) .+ Int(offset), symbol, offset, source))
    end
    named = String[a.symbol for a in axes if a.symbol !== nothing]
    (allunique(named) && issetequal(named, cells.loops)) || return nothing
    # Flatten namespaces a loop symbol only the left-hand side binds.
    free = Dict{String, ASTExpr}(
        scope * s => VarExpr(s) for s in cells.loops if !isempty(scope) && !((scope * s) in declared)
    )
    rhs = isempty(free) ? eq.rhs : _substitute_shared(eq.rhs, free)
    at_cell = _cell_expression(lhs, rhs, index_sets, derived_extents)
    rhs = something(at_cell, rhs)
    return _Piece(
        Equation(lhs, rhs; _comment = eq._comment), axes,
        Int[findfirst(a -> a.symbol == s, axes) for s in cells.loops], at_cell !== nothing
    )
end

# The right-hand side `e` of `faq{k}(w[k]) ~ e` that flattening put in the left-hand
# side's frame, `faq{k}(e)`, because it reads `k` ([`in_left_hand_frame`](@ref)), when
# `e` is or combines an array, whose element at the cell is meant; `nothing` for every
# other right-hand side.
function _cell_expression(lhs::ASTExpr, rhs::ASTExpr, index_sets, derived_extents)
    (lhs isa OpExpr && rhs isa OpExpr && _is_faq_op(lhs.op) && _is_array_faq(rhs)) || return nothing
    (rhs.output_idx == lhs.output_idx && rhs.expr_body !== nothing) || return nothing
    (rhs.join === nothing && rhs.join_gates === nothing && rhs.filter === nothing) || return nothing
    (rhs.key === nothing && rhs.distinct !== true) || return nothing
    ours, theirs = _ranges_dict(lhs), _ranges_dict(rhs)
    issetequal(keys(ours), keys(theirs)) || return nothing
    all(s -> _same_cell_range(ours[s], theirs[s], index_sets, derived_extents), keys(ours)) || return nothing
    return isempty(_combined_arrays(rhs.expr_body)) ? nothing : rhs.expr_body
end

# The array nodes `e` is, or combines elementwise.
function _combined_arrays(e::ASTExpr)
    found = OpExpr[]
    _map_elementwise_arrays(a -> (push!(found, a); a), e)
    return found
end

# Whether the piece is one equation over the whole unknown in its own order, which
# `_normalize_indexed_observed_lhs` rewrites as it stands.
_is_identity_piece(p::_Piece) = !p.at_cell && p.frame == eachindex(p.axes) &&
    all(a -> a.symbol !== nothing && a.offset == 0 && first(a.visits) == 1 && step(a.visits) == 1, p.axes)

# Whether `e` combines elementwise an array variable over other index sets than `shape`,
# or over the same ones in another order. A loop symbol of `p` shadows a variable.
function _combines_other_axes(
        e::ASTExpr, shape, p::_Piece, shapes, seen::IdDict{OpExpr, Nothing} = IdDict{OpExpr, Nothing}()
    )::Bool
    shape === nothing && return false
    if e isa VarExpr
        any(a -> a.symbol == e.name, p.axes) && return false
        return !(shapes(e.name) in (nothing, shape))
    end
    (e isa OpExpr && _is_elementwise_node(e) && !haskey(seen, e)) || return false
    seen[e] = nothing
    return any(a -> _combines_other_axes(a, shape, p, shapes, seen), e.args)
end

# Whether an axis of no known extent is written from an index past 1, which leaves no
# cover to check.
function _starts_past_one_unsized(p::_Piece, shape, index_sets, derived_extents)
    return any(enumerate(p.axes)) do (d, a)
        first(a.cells) == 1 && return false
        shape === nothing || d > length(shape) ||
            return _cell_static_range(IndexSetRef(shape[d]), index_sets, derived_extents) === nothing
        return true
    end
end

# ---- the cover of the pieces ---------------------------------------------------

# The index space of `name`, whose cells `boxes` must write exactly once (esm-spec
# §4.9.4): the declared extents `space`, else up to the last index written.
function _covered_space(name::String, boxes, space::Union{Nothing, Vector{_CoverAxis}})
    ranks = Set(length.(boxes))
    space === nothing || push!(ranks, length(space))
    length(ranks) == 1 || throw(
        TreeWalkError(
            ERROR_CODES.ARRAY_SHAPE_MISMATCH,
            "the equations defining '$name' subscript it with different numbers of axes, " *
                "$(sort!(collect(ranks))) (esm-spec §4.9.4)"
        )
    )
    if space === nothing
        space = map(1:only(ranks)) do d
            lo = minimum(b -> first(b[d]), boxes)
            lo == 1 || throw(
                TreeWalkError(
                    ERROR_CODES.UNSUPPORTED_CONSTRUCT,
                    "'$name' has no declared shape and is defined in pieces whose first index is " *
                        "$lo; this evaluator numbers an array from 1"
                )
            )
            _cover_axis(1, maximum(b -> last(b[d]), boxes))
        end
    end
    message = _box_cover_refusal(name, boxes, space)
    message === nothing || throw(TreeWalkError(ERROR_CODES.EQUATION_COUNT_MISMATCH, message))
    return space
end

# ---- the piece of a cell -------------------------------------------------------

# A box of cells and the pieces that write them, `ids`, with the cells of the box
# each one writes. A lone piece writes them all; several interleave.
struct _PieceLeaf
    box::Vector{_CoverAxis}
    ids::Vector{Int}
    cells::Vector{Vector{_CoverAxis}}
end

# The cells up to `at` along `axis`, and those past it.
struct _PieceCut
    axis::Int
    at::Int
    low::Union{_PieceCut, _PieceLeaf}
    high::Union{_PieceCut, _PieceLeaf}
end

# The boxes `cells` of the pieces `ids`, which cover `box` exactly once, divided by
# cuts until each part is one piece's or holds stepped pieces no cut separates. A cut
# between pieces is preferred; one through a few of them replaces it where it
# divides them more evenly, so the depth grows as the logarithm of their number.
function _piece_tree(box::Vector{_CoverAxis}, ids::Vector{Int}, cells::Vector{Vector{_CoverAxis}})
    n = length(ids)
    n == 1 && return _PieceLeaf(box, ids, cells)
    clean, larger = _cut_between(cells)
    cut = clean !== nothing && 4 * larger <= 3 * n ? clean :
        something(_cut_through(box, cells), Some(clean))
    cut === nothing && return _PieceLeaf(box, ids, cells)
    axis, at = cut
    function part(range)
        inside(b) = (c = copy(b); c[axis] = _axis_intersect(b[axis], range); c)
        clipped = inside.(cells)
        kept = findall(b -> !isempty(b[axis]), clipped)
        return _piece_tree(inside(box), ids[kept], clipped[kept])
    end
    return _PieceCut(
        axis, at, part(_cover_axis(first(box[axis]), at)), part(_cover_axis(at + 1, last(box[axis])))
    )
end

# The cut `(axis, at)` that crosses no box and divides them most evenly, with the
# number of boxes on its larger side; `(nothing, 0)` when every cut crosses one.
function _cut_between(cells)
    n = length(cells)
    best, larger = nothing, n
    for axis in eachindex(first(cells))
        order = sort!([b[axis] for b in cells]; by = first)
        reach = typemin(Int)
        for k in 1:(n - 1)
            reach = max(reach, last(order[k]))
            reach < first(order[k + 1]) && max(k, n - k) < larger || continue
            best, larger = (axis, reach), max(k, n - k)
        end
    end
    return best, best === nothing ? 0 : larger
end

# The cut at the median end of the boxes along the axis where it divides them most
# evenly, `nothing` when each leaves most of them on one side or crosses many.
function _cut_through(box, cells)
    n = length(cells)
    best, larger = nothing, n
    for axis in eachindex(box)
        ends = filter!(<(last(box[axis])), [last(b[axis]) for b in cells])
        isempty(ends) && continue
        at = partialsort!(ends, (length(ends) + 1) ÷ 2)
        low, high = _cover_axis(first(box[axis]), at), _cover_axis(at + 1, last(box[axis]))
        below = count(b -> !isempty(_axis_intersect(b[axis], low)), cells)
        above = count(b -> !isempty(_axis_intersect(b[axis], high)), cells)
        most = max(below, above)
        (4 * most <= 3 * n && below + above <= n + max(1, n ÷ 8) && most < larger) || continue
        best, larger = (axis, at), most
    end
    return best
end

_each_leaf(f, t::_PieceLeaf) = f(t)
_each_leaf(f, t::_PieceCut) = (_each_leaf(f, t.low); _each_leaf(f, t.high))

# The value at `cell` of the part `t`, given each piece's there.
_value_at(t::_PieceCut, cell, values)::ASTExpr = OpExpr(
    "ifelse", ASTExpr[
        OpExpr("<=", ASTExpr[cell[t.axis], IntExpr(t.at)]),
        _value_at(t.low, cell, values), _value_at(t.high, cell, values),
    ]
)
function _value_at(t::_PieceLeaf, cell, values)::ASTExpr
    # One piece per residue of a common stride.
    stride = length(t.ids)
    for d in eachindex(cell)
        stride > 2 && all(c -> step(c[d]) == stride, t.cells) || continue
        ids = zeros(Int, stride)
        for (id, c) in zip(t.ids, t.cells)
            ids[mod(first(c[d]), stride) + 1] = id
        end
        any(iszero, ids) && continue
        quotient = OpExpr("/", ASTExpr[cell[d], IntExpr(stride)])
        base = OpExpr("*", ASTExpr[IntExpr(stride), OpExpr("floor", ASTExpr[quotient])])
        residue = OpExpr("-", ASTExpr[cell[d], base])
        # Literal arms can be gathered directly. Other arms may require lazy evaluation.
        if all(i -> values[i] isa Union{IntExpr, NumExpr}, ids)
            table = OpExpr("const", ASTExpr[]; value = Any[values[i].value for i in ids])
            return OpExpr("index", ASTExpr[table, OpExpr("+", ASTExpr[residue, IntExpr(1)])])
        end
        return _by_residue(residue, ids, 1, stride, values)
    end
    # A cell of the part that is no other piece's is the last one's.
    body = values[last(t.ids)]
    for k in (length(t.ids) - 1):-1:1
        body = OpExpr("ifelse", ASTExpr[_membership(t.cells[k], t.box, cell), values[t.ids[k]], body])
    end
    return body
end

function _by_residue(residue, ids, lo, hi, values)::ASTExpr
    lo == hi && return values[ids[lo]]
    mid = (lo + hi) ÷ 2
    test = OpExpr("<", ASTExpr[residue, IntExpr(mid)])
    return OpExpr(
        "ifelse", ASTExpr[
            test, _by_residue(residue, ids, lo, mid, values), _by_residue(residue, ids, mid + 1, hi, values),
        ]
    )
end

# Whether `cell`, one of the cells of `box`, is one of `cells`.
function _membership(cells::Vector{_CoverAxis}, box::Vector{_CoverAxis}, cell::Vector{ASTExpr})
    tests = ASTExpr[]
    test(op, a, b) = push!(tests, OpExpr(op, ASTExpr[a, b]))
    for (own, all, z) in zip(cells, box, cell)
        lo, hi, by = first(own), last(own), step(own)
        if lo == hi
            length(all) == 1 || test("==", z, IntExpr(lo))
            continue
        end
        lo - by < first(all) || test(">=", z, IntExpr(lo))
        hi + by > last(all) || test("<=", z, IntExpr(hi))
        by == 1 && continue
        from_start = _shift_index_position(z, -lo)
        steps = OpExpr("floor", ASTExpr[OpExpr("/", ASTExpr[from_start, IntExpr(by)])])
        test("==", OpExpr("*", ASTExpr[IntExpr(by), steps]), from_start)
    end
    return foldl((a, b) -> OpExpr("and", ASTExpr[a, b]), tests)
end

# ---- a piece's right-hand side, one cell at a time --------------------------------

# Reads the right-hand side of `piece`, an equation for `name`, at one of its cells.
# `sets` is the index set each axis of `name` is over, where one is known, and
# `shapes` gives a variable's declared index sets, `operands` what is known of its axes
# (`_operand_shapes`).
struct _CellReader{S, O}
    name::String
    piece::_Piece
    sets::Vector{Union{Nothing, String}}
    shapes::S
    operands::O
    index_sets::Any
    derived_extents::Any
end

function _CellReader(name::String, piece::_Piece, shapes, operands, index_sets, derived_extents)
    declared = shapes(name)
    sets = Union{Nothing, String}[
        a.source !== nothing ? a.source : declared === nothing ? nothing : declared[d]
            for (d, a) in enumerate(piece.axes)
    ]
    return _CellReader(name, piece, sets, shapes, operands, index_sets, derived_extents)
end

# The axis of the unknown each of `sets`, the index sets of an array, lies along, or
# `nothing` where they do not name distinct ones. Axes over one set are told apart by
# their order, which only an array over the same sets has.
function _axes_along(r::_CellReader, sets)::Union{Nothing, Vector{Int}}
    length(sets) == length(r.sets) && all(isequal.(sets, r.sets)) && return collect(eachindex(r.sets))
    along = [findall(isequal(s), r.sets) for s in sets]
    return allunique(sets) && all(d -> length(d) == 1, along) ? Int[only(d) for d in along] : nothing
end

# What a refusal calls the cells: those of an unknown, or of a `faq` that has no name.
_cells_of(name) = isempty(name) ? "a `faq`" : "an equation for '$name'"

_throw_cell_mismatch(name, detail) = throw(
    TreeWalkError(ERROR_CODES.ARRAY_SHAPE_MISMATCH, "$(_cells_of(name)) $detail (esm-spec §4.3.4)")
)

# The 1-based position, in the order `a` visits its cells, of the cell `z`.
function _piece_position(a::_PieceAxis, z::ASTExpr)
    length(a.cells) == 1 && return IntExpr(1)
    return _faq_position(Dict{String, Any}("" => Any[first(a.visits), step(a.visits), last(a.visits)]), "", z)
end

# For each axis of the array `e`, its extent, the axis of the unknown it lies along,
# and whether it is read there by the index set's own coordinate: an array over index
# sets the unknown has lies along those, any other along the axes at its positions
# in the left-hand side's frame (esm-spec §4.3.4).
function _array_placement(r::_CellReader, e::OpExpr)
    frame = r.piece.frame
    axes = r.piece.axes
    named = _producer_index_sets(e)
    if named !== nothing
        along = _axes_along(r, named)
        along === nothing || return Tuple{Int, Int, Bool}[
            (length(axes[d].cells), d, axes[d].source === nothing) for d in along
        ]
        any(isnothing, view(r.sets, frame)) || _throw_cell_mismatch(
            r.name, "writes cells over the index sets $(r.sets[frame]), but reads a faq over $named"
        )
    end
    extents = _array_node_extents(e, r.operands, r.index_sets, r.derived_extents)
    extents === nothing && throw(
        TreeWalkError(
            ERROR_CODES.UNSUPPORTED_CONSTRUCT,
            "$(_cells_of(r.name)) reads a `$(e.op)` at each cell, but its extents are not static"
        )
    )
    written = Int[length(axes[d].cells) for d in frame]
    _broadcasts_onto(extents, written) || _throw_cell_mismatch(
        r.name, "writes cells over extents $written, but reads an array of extents $extents"
    )
    return Tuple{Int, Int, Bool}[(n, d, false) for (n, d) in zip(extents, frame)]
end

_array_subscripts(r::_CellReader, e::OpExpr, cell::Vector{ASTExpr}) = ASTExpr[
    named ? cell[d] : n == 1 ? IntExpr(1) : _piece_position(r.piece.axes[d], cell[d])
        for (n, d, named) in _array_placement(r, e)
]

# `e` at `cell`, a subscript per axis, with every array it combines elementwise
# replaced by its element there, the one in `elements` if it has one. The left-hand
# side's symbols are left as they are.
function _read_piece(
        r::_CellReader, e::ASTExpr, cell::Vector{ASTExpr},
        elements::IdDict{OpExpr, ASTExpr} = IdDict{OpExpr, ASTExpr}()
    )
    function leaf(v, _)
        any(a -> a.symbol == v.name, r.piece.axes) && return v
        shape = r.shapes(v.name)
        shape === nothing && return v
        along = _axes_along(r, shape)
        along === nothing && _throw_cell_mismatch(
            r.name, "reads '$(v.name)' over $shape, which are not axes of '$(r.name)'"
        )
        return OpExpr("index", ASTExpr[v; cell[along]])
    end
    node(a, _) = haskey(elements, a) ? elements[a] :
        _is_array_node(a) ? OpExpr("index", ASTExpr[a; _array_subscripts(r, a, cell)]) :
        _is_elementwise_node(a) ? nothing : a
    return _read_at_cell(leaf, node, e)
end

function _reads_name(e::ASTExpr, name::String)
    found = false
    foreach_subexpr_once(e) do x
        x isa VarExpr && x.name == name && (found = true)
        nothing
    end
    return found
end

# Whether an array the right-hand side combines reads a symbol of the left-hand side,
# which names the cell written there too (esm-spec §6.3.1), so that no one array holds
# the elements of every cell.
_varies_with_cell(r::_CellReader) = any(a -> _reads_cell(r, a), _combined_arrays(r.piece.eq.rhs))

function _reads_cell(r::_CellReader, a::OpExpr)
    free = free_variables(a)
    return any(x -> x.symbol !== nothing && x.symbol in free, r.piece.axes)
end

# What the left-hand side's symbols are at `cell`.
_symbols_at(r::_CellReader, cell::Vector{ASTExpr}) = Dict{String, ASTExpr}(
    a.symbol => _shift_index_position(z, -a.offset)
        for (a, z) in zip(r.piece.axes, cell) if a.symbol !== nothing
)

# The element at `cell` of `e`, an array the right-hand side is or combines, as the
# body of the `faq` it is: with the coordinates of `cell` for its output indices, so a
# self-read stands in the recurrence's own frame, and for the left-hand side's symbols
# it does not bind. `nothing` when `e` is not such a `faq`.
function _inlined_faq(r::_CellReader, e::OpExpr, cell::Vector{ASTExpr})
    (_is_array_faq(e) && e.expr_body !== nothing) || return nothing
    (e.join === nothing && e.join_gates === nothing && e.filter === nothing) || return nothing
    ranges = _ranges_dict(e)
    values = filter(p -> !haskey(ranges, first(p)), _symbols_at(r, cell))
    own_symbols = Set{String}()
    for (symbol, (n, d, named)) in zip(e.output_idx, _array_placement(r, e))
        symbol isa AbstractString || continue
        own = _cell_static_range(ranges[String(symbol)], r.index_sets, r.derived_extents)
        own === nothing && return nothing
        push!(own_symbols, String(symbol))
        axis = r.piece.axes[d]
        values[String(symbol)] = if named
            cell[d]
        elseif n == 1 && length(axis.cells) > 1
            IntExpr(first(own))
        elseif n == 1 || step(own) == step(axis.visits)
            _shift_index_position(cell[d], first(own) - first(axis.visits))
        else
            _faq_coordinate(ranges, String(symbol), _piece_position(axis, cell[d]))
        end
    end
    kept = Dict{String, Any}(s => v for (s, v) in ranges if !(s in own_symbols))
    any(v -> v isa IndexSetRef && !isempty(v.of), Base.values(kept)) && return nothing
    body = _substitute_shared(e.expr_body, values)
    return isempty(kept) ? body : reconstruct(e; output_idx = Any[], ranges = kept, expr_body = body)
end

# The right-hand side at `cell`, in terms of `cell` alone, whose names occur nowhere
# in it. An array that reads the unknown or the left-hand side's symbols is inlined.
function _cell_value(r::_CellReader, cell::Vector{ASTExpr})::ASTExpr
    rhs = r.piece.eq.rhs
    if rhs isa OpExpr && _is_array_node(rhs)
        inlined = _inlined_faq(r, rhs, cell)
        inlined === nothing || return inlined
    end
    elements = IdDict{OpExpr, ASTExpr}()
    for a in _combined_arrays(rhs)
        itself = _reads_name(a, r.name)
        (itself || _reads_cell(r, a)) || continue
        element = _inlined_faq(r, a, cell)
        element === nothing && throw(
            TreeWalkError(
                ERROR_CODES.UNSUPPORTED_CONSTRUCT,
                "an equation for '$(r.name)' reads " *
                    (itself ? "'$(r.name)'" : "a symbol of its left-hand side") *
                    " inside a `$(a.op)` that is not a `faq` over plain ranges"
            )
        )
        elements[a] = element
    end
    return _substitute_shared(_read_piece(r, rhs, cell, elements), _symbols_at(r, cell))
end

# The right-hand side as the value of a `makearray` region over `box`, cells of the
# piece: a scalar, or a `faq` with an output index per axis of the unknown.
function _region_value(r::_CellReader, box::Vector{_CoverAxis})::ASTExpr
    rhs = r.piece.eq.rhs
    axes = r.piece.axes
    if _varies_with_cell(r)
        loops = _fresh_loops(rhs, length(axes))
        return _cell_faq(_cell_value(r, ASTExpr[VarExpr(l) for l in loops]), loops, _box_ranges(loops, box))
    end
    # A region holds its value's elements in ascending order.
    ascending = all(a -> step(a.visits) > 0 || length(a.cells) < 2, axes)
    if ascending && rhs isa OpExpr && _is_array_faq(rhs) && box == _piece_box(r.piece)
        placed = _array_placement(r, rhs)
        if length(placed) == length(r.piece.frame) &&
                all(((n, d, named),) -> n == length(box[d]) && (!named || _fills_axis(r, d)), placed)
            # One element per cell: the array is the region's, its axes in the
            # unknown's order.
            out = Any[1 for _ in axes]
            for (symbol, (_, d, _)) in zip(rhs.output_idx, placed)
                out[d] = symbol
            end
            return reconstruct(rhs; output_idx = out)
        end
    end
    body = _read_piece(r, rhs, _piece_cell(r.piece))
    symbols = String[a.symbol for a in axes if a.symbol !== nothing]
    (isempty(symbols) || (body === rhs && isdisjoint(symbols, free_variables(rhs)))) && return body
    ranges = Dict{String, Any}(
        a.symbol => Any[first(b) - a.offset, last(b) - a.offset] for (a, b) in zip(axes, box) if a.symbol !== nothing
    )
    out = Any[a.symbol === nothing ? 1 : a.symbol for a in axes]
    return OpExpr("faq", ASTExpr[]; output_idx = out, ranges, expr_body = body)
end

# ---- arrays in the body of a `faq` ------------------------------------------------

# Whether the `expr` or `filter` of the `faq` `f` combines an array.
_combines_arrays(f::OpExpr) = any((f.expr_body, f.filter)) do e
    e !== nothing && !isempty(_combined_arrays(e))
end

# The unique operand axis indexed by an unshadowed output symbol.
function _body_operand_axis(f, symbol, operands)
    axes = Set{String}()
    seen = Base.IdSet{OpExpr}()
    function visit(e)
        e isa OpExpr && !(e in seen) && !(symbol in _bound_symbols(e)) || return
        push!(seen, e)
        if e.op == "index" && !isempty(e.args) && e.args[1] isa VarExpr
            shape = operands(e.args[1].name)
            if shape !== nothing
                for (idx, axis) in zip(Iterators.drop(e.args, 1), shape)
                    idx isa VarExpr && idx.name == symbol && push!(axes, axis)
                end
            end
        end
        return foreach_child(visit, e)
    end
    visit(f.expr_body)
    visit(f.filter)
    return length(axes) == 1 ? only(axes) : nothing
end

# The `faq` `f` with every array its `expr` and `filter` combine read at the cell of
# `f`, whose axes are its output indices (esm-spec §4.3.4). A body is evaluated once
# per index tuple (§4.3.1), so an array there is never folded, nor read at an index
# `f` contracts.
function _read_body_arrays(f::OpExpr, operands, index_sets, derived_extents)::OpExpr
    _combines_arrays(f) || return f
    if f.output_idx === nothing || isempty(f.output_idx)
        for part in (f.expr_body, f.filter)
            part === nothing || _map_elementwise_arrays(_refuse_array_body, part)
        end
    end
    refuse(why) = throw(
        TreeWalkError(
            ERROR_CODES.UNSUPPORTED_CONSTRUCT,
            "a `faq` over $(f.output_idx) reads an array at each of its cells, but $why"
        )
    )
    (f.distinct === true || f.key !== nothing) && refuse("it invents its cells")
    ranges = _ranges_dict(f)
    for slot in something(f.output_idx, Any[])
        slot isa AbstractString && !haskey(ranges, slot) || continue
        axis = _body_operand_axis(f, slot, operands)
        axis === nothing && continue
        ranges = merge(ranges, Dict(slot => IndexSetRef(axis)))
    end
    ranges === f.ranges || (f = reconstruct(f; ranges = ranges))
    axes = map(something(f.output_idx, Any[])) do slot
        slot isa AbstractString || return _PieceAxis(_cover_axis(1, 1), nothing, 0, nothing)
        spec = get(ranges, String(slot), nothing)
        cells = _cell_static_range(spec, index_sets, derived_extents)
        cells === nothing && refuse("the range of '$slot' is not static")
        source = spec isa IndexSetRef ? spec.from : nothing
        return _PieceAxis(StepRange{Int, Int}(cells), String(slot), 0, source)
    end
    axes = convert(Vector{_PieceAxis}, axes)
    sets = Union{Nothing, String}[a.source for a in axes]
    piece = _Piece(Equation(f, f), axes, collect(eachindex(axes)), true)
    # A shaped variable read by its bare name is refused before (§4.3.1).
    reader = _CellReader("", piece, sets, Returns(nothing), operands, index_sets, derived_extents)
    read(e) = e === nothing ? nothing : _read_piece(reader, e, _piece_cell(piece))
    return reconstruct(f; expr_body = read(f.expr_body), filter = read(f.filter))
end

# `e` with the arrays in the body of every `faq` read at its cell, innermost first.
function _read_nested_arrays(e::ASTExpr, memo::IdDict{OpExpr, ASTExpr}, operands, index_sets, derived_extents)
    e isa OpExpr || return e
    return get!(memo, e) do
        r = map_children(c -> _read_nested_arrays(c, memo, operands, index_sets, derived_extents), e)
        r isa OpExpr && _is_faq_op(r.op) ? _read_body_arrays(r, operands, index_sets, derived_extents) : r
    end
end

# Whether the piece writes the whole of the index set axis `d` is over.
function _fills_axis(r::_CellReader, d::Int)
    r.sets[d] === nothing && return false
    return r.piece.axes[d].cells ==
        _cell_static_range(IndexSetRef(r.sets[d]), r.index_sets, r.derived_extents)
end

# The definition of the whole of `name` that `pieces` make up.
function _combined_definition(name::String, pieces::Vector{_Piece}, shapes, operands, index_sets, derived_extents)::ASTExpr
    pieces = filter(p -> all(a -> !isempty(a.cells), p.axes), pieces)
    isempty(pieces) && throw(
        TreeWalkError(ERROR_CODES.EQUATION_COUNT_MISMATCH, "no equation writes a cell of '$name' (esm-spec §4.9.4)")
    )
    shape = shapes(name)
    boxes = _piece_box.(pieces)
    space = _covered_space(name, boxes, _static_space(shape, index_sets, derived_extents))
    readers = [_CellReader(name, p, shapes, operands, index_sets, derived_extents) for p in pieces]
    if !any(p -> _reads_name(p.eq.rhs, name), pieces) && all(_box_dense, boxes)
        # One piece writes the whole unknown.
        length(pieces) == 1 && length(pieces[1].frame) == length(space) &&
            return _region_value(readers[1], boxes[1])
        return _makearray(boxes, ASTExpr[_region_value(r, b) for (r, b) in zip(readers, boxes)])
    end
    loops = _fresh_loops(ASTExpr[p.eq.rhs for p in pieces], length(space))
    cell = ASTExpr[VarExpr(l) for l in loops]
    tree = _piece_tree(space, collect(eachindex(boxes)), boxes)
    if any(p -> _reads_name(p.eq.rhs, name), pieces)
        ranges = shape === nothing ?
            Dict{String, Any}(l => Any[1, last(s)] for (l, s) in zip(loops, space)) : _cell_ranges(loops, shape)
        return _cell_faq(_value_at(tree, cell, ASTExpr[_cell_value(r, cell) for r in readers]), loops, ranges)
    end
    regions, values = Vector{_CoverAxis}[], ASTExpr[]
    _each_leaf(tree) do leaf
        push!(regions, leaf.box)
        push!(
            values, length(leaf.ids) == 1 ? _region_value(readers[only(leaf.ids)], leaf.box) :
                _cell_faq(
                    _value_at(leaf, cell, Dict{Int, ASTExpr}(i => _cell_value(readers[i], cell) for i in leaf.ids)),
                    loops, _box_ranges(loops, leaf.box)
                )
        )
    end
    return length(regions) == 1 ? only(values) : _makearray(regions, values)
end

_box_ranges(loops, box) = Dict{String, Any}(l => Any[first(b), last(b)] for (l, b) in zip(loops, box))

_makearray(boxes, values) = OpExpr(
    "makearray", ASTExpr[]; regions = [[Any[first(r), last(r)] for r in b] for b in boxes], values
)

# ---- the rewrites --------------------------------------------------------------

# The unknown an indexed left-hand side defines, or `nothing`.
function _piece_target(eq::Equation)
    s = _lhs_shape(eq.lhs)
    return s.role === :definition && !s.bare ? s.name : nothing
end

# The equations with the definitions of each unknown of `observed` written in pieces
# combined into one whole-array definition; `eqs` itself when there are none. `shapes`
# gives a variable's declared index sets (`nothing` for none), `operands` what is known
# of its axes, `declared` the names of every variable.
function _combine_piecewise_definitions(
        eqs::Vector{Equation}, observed, declared, shapes, operands, index_sets, derived_extents
    )
    at = OrderedDict{String, Vector{Int}}()
    for (i, eq) in enumerate(eqs)
        name = _piece_target(eq)
        (name === nothing || !(name in observed)) && continue
        push!(get!(at, name, Int[]), i)
    end
    combined = Dict{Int, Equation}()
    dropped = Set{Int}()
    for (name, is) in at
        lhs = eqs[first(is)].lhs::OpExpr
        length(is) == 1 && lhs.op == "index" && !all(a -> a isa IntExpr, view(lhs.args, 2:length(lhs.args))) &&
            continue  # the bare-index form of esm-spec §6.3.1
        found = [_definition_piece(eqs[i], name, declared, index_sets, derived_extents) for i in is]
        if any(isnothing, found)
            length(is) == 1 && continue
            throw(
                TreeWalkError(
                    ERROR_CODES.UNSUPPORTED_CONSTRUCT,
                    "'$name' is defined in pieces, one of which has a left-hand side that is " *
                        "neither an element nor a box of cells (esm-spec §6.3.1)"
                )
            )
        end
        pieces = _Piece[p for p in found]
        length(is) == 1 && (
            (
                _is_identity_piece(only(pieces)) &&
                    !_combines_other_axes(only(pieces).eq.rhs, shapes(name), only(pieces), shapes)
            ) ||
                _starts_past_one_unsized(only(pieces), shapes(name), index_sets, derived_extents)
        ) && continue
        combined[first(is)] = Equation(
            VarExpr(name), _combined_definition(name, pieces, shapes, operands, index_sets, derived_extents);
            _comment = eqs[first(is)]._comment
        )
        union!(dropped, view(is, 2:length(is)))
    end
    isempty(combined) && return eqs
    return Equation[get(combined, i, eq) for (i, eq) in enumerate(eqs) if !(i in dropped)]
end

# The equations with each `faq(D(w[k])) ~ rhs` whose right-hand side reads `k` beside or
# inside an array written over loops of fresh names, with every array it combines read
# at the cell; `eqs` itself when there are none.
function _read_derivatives_at_cells(eqs::Vector{Equation}, declared, shapes, operands, index_sets, derived_extents)
    out = eqs
    for (i, eq) in enumerate(eqs)
        lhs = eq.lhs
        (lhs isa OpExpr && _is_faq_op(lhs.op) && lhs.expr_body isa OpExpr && lhs.expr_body.op == "D") || continue
        gather = _without_derivative(lhs.expr_body)
        (gather isa OpExpr && gather.op == "index" && first(gather.args) isa VarExpr) || continue
        name = first(gather.args).name
        piece = _definition_piece(eq, name, declared, index_sets, derived_extents)
        piece === nothing && continue
        reader = _CellReader(name, piece, shapes, operands, index_sets, derived_extents)
        piece.at_cell || _varies_with_cell(reader) || continue
        symbols = lhs.output_idx::Vector{Any}
        loops = _fresh_loops(ASTExpr[piece.eq.rhs, lhs], length(symbols))
        fresh = Dict{String, ASTExpr}(s => VarExpr(l) for (s, l) in zip(symbols, loops))
        cell = ASTExpr[
            a.symbol === nothing ? IntExpr(first(a.cells)) : _shift_index_position(fresh[a.symbol], a.offset)
                for a in piece.axes
        ]
        ranges = _ranges_dict(lhs)
        ranges = Dict{String, Any}(l => ranges[s] for (s, l) in zip(symbols, loops))
        out === eqs && (out = copy(eqs))
        out[i] = Equation(
            _cell_faq(_substitute_shared(lhs.expr_body, fresh), loops, ranges),
            _cell_faq(_cell_value(reader, cell), loops, ranges); _comment = eq._comment
        )
    end
    return out
end

# `e`, an array without index sets that an equation for the whole of a variable over
# `shape` (of extents `want`) reads, given that shape: `f[k]` of one element, or over
# the first axis only, becomes `faq{p…}(f[1])` or `faq{p…}(f[p1])`. `whole` says that
# `e` is all of the right-hand side, `definition` that the equation is no derivative.
# An array that already has the shape's extents is kept where a later stage reads it
# whole: not a literal operand, a `concat`, or a `reshape` or `transpose` that is
# anything but a whole definition.
function _spread_anonymous_array(
        name::String, e::OpExpr, whole::Bool, definition::Bool, shape, want, operands, index_sets, derived_extents
    )
    _producer_index_sets(e) === nothing || return e
    extents = _array_node_extents(e, operands, index_sets, derived_extents)
    kept = e.op in _SHAPE_REMAP_OPS ? definition && whole && e.op != "concat" : whole || e.op != "const"
    (extents === nothing || (extents == want && kept)) && return e
    if !_broadcasts_onto(extents, want)
        # A later stage checks every other array.
        e.op in _SHAPE_REMAP_OPS || return e
        _throw_cell_mismatch(
            name, "writes cells over extents $want, but its right-hand side reads an array of extents $extents"
        )
    end
    loops = _fresh_loops(e, length(want))
    subs = ASTExpr[n == 1 ? IntExpr(1) : VarExpr(l) for (n, l) in zip(extents, loops)]
    return _cell_faq(OpExpr("index", ASTExpr[e; subs]), loops, _cell_ranges(loops, shape))
end

# The equations with the arrays without index sets of every whole-array right-hand side
# spread: the right-hand side itself in `w ~ …`, whose elementwise operands
# `_lift_elementwise_array_def` places, and every array `D(w) ~ …` combines.
function _spread_whole_array_rhs(eqs::Vector{Equation}, shapes, operands, index_sets, derived_extents)
    out = eqs
    for (i, eq) in enumerate(eqs)
        name = _equation_target(eq.lhs)
        definition = eq.lhs isa VarExpr
        (name === nothing || (definition && !_is_array_node(eq.rhs))) && continue
        shape = shapes(name)
        space = _static_space(shape, index_sets, derived_extents)
        space === nothing && continue
        want = length.(space)
        rhs = _map_elementwise_arrays(
            e -> _spread_anonymous_array(
                name, e, e === eq.rhs, definition, shape, want, operands, index_sets, derived_extents
            ), eq.rhs
        )
        rhs === eq.rhs && continue
        out === eqs && (out = copy(eqs))
        out[i] = Equation(eq.lhs, rhs; _comment = eq._comment)
    end
    return out
end

# The index space of a variable over the index sets `shape`, or `nothing` when it has
# none or an extent is not static.
function _static_space(shape, index_sets, derived_extents)
    shape === nothing && return nothing
    space = _CoverAxis[]
    for s in shape
        r = _cell_static_range(IndexSetRef(s), index_sets, derived_extents)
        r === nothing && return nothing
        push!(space, _CoverAxis(r))
    end
    return space
end

# The index sets `name` is declared over, or `nothing` when it declares none.
function _declared_axes(variables::AbstractDict, name::String)
    v = get(variables, name, nothing)
    return v === nothing || !_is_array_shape(v.shape) ? nothing : String[String(s) for s in v.shape]
end
