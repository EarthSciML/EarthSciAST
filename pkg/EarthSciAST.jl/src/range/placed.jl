# A lane's contributions to an array total (API_SPEC §5.8, "Shares of a total"):
# the array states that do not fit the lanes.
#
# Such a state's rule says what element `o` of it is, with `o` the loops of the
# rule. The walk here goes down through sums, factors, `makearray` regions and
# array `faq`s to the terms that are totals over the lane sets none of the loops
# in `o` runs over. In each term every loop in `o` is then fixed, the lane's own
# index along a lane set, or free, and the term is one rule over the lane sets and
# its free loops: an ordinary state of the lanes. The Rust binding's `placed.rs`
# is the same walk.

# A subscript: root loop `root` plus `c`, or the constant `c` where `root` is 0.
struct _At
    root::Int
    c::Int
end
_plus(a::_At, c::Int) = _At(a.root, a.c + c)

# A loop of the state's rule: the elements it still takes, and the index sets of
# the axes it subscripts.
struct _Root
    lo::Int
    hi::Int
    reads::Set{String}
end

# Where the walk is: the loops, what each name in scope stands for, and the
# state's axes, each with its index set.
mutable struct _Walk
    roots::Vector{_Root}
    names::Dict{String, _At}
    const axes::Vector{Tuple{_At, String}}
    depth::Int
end
Base.copy(w::_Walk) = _Walk(_Root[_Root(r.lo, r.hi, copy(r.reads)) for r in w.roots], copy(w.names), w.axes, w.depth)

# The loop of a contribution's rule along its free position `k`.
_free_loop(k::Int) = "__share_axis_$k"

# Keep only the elements with `lo <= at <= hi`; false when there is none.
function _keep!(w::_Walk, at::_At, lo::Int, hi::Int)
    at.root == 0 && return lo <= at.c <= hi
    r = w.roots[at.root]
    r = _Root(max(r.lo, lo - at.c), min(r.hi, hi - at.c), r.reads)
    w.roots[at.root] = r
    return r.lo <= r.hi
end
_reach(w::_Walk, at::_At) = at.root == 0 ? (at.c, at.c) : (w.roots[at.root].lo + at.c, w.roots[at.root].hi + at.c)

# What the subscript `e` is, when it is a loop or a literal plus a constant.
function _walk_at(w::_Walk, e)
    k = e isa NumExpr && isinteger(e.value) ? Int(e.value) : _lane_int(e)
    k === nothing || return _At(0, k)
    e isa VarExpr && return get(w.names, e.name, nothing)
    (e isa OpExpr && length(e.args) == 2 && e.op in ("+", "-")) || return nothing
    a, b = _walk_at(w, e.args[1]), _walk_at(w, e.args[2])
    (a === nothing || b === nothing) && return nothing
    b.root == 0 && return _plus(a, e.op == "+" ? b.c : -b.c)
    return a.root == 0 && e.op == "+" ? _plus(b, a.c) : nothing
end

# Record that the names in `e` subscript the axes they do.
function _note!(w::_Walk, T::_Totals, e::ASTExpr)
    for (name, sets) in _share_subscripts!(Dict{String, Set{String}}(), T, e, false)
        at = get(w.names, name, nothing)
        at === nothing || at.root == 0 || union!(w.roots[at.root].reads, sets)
    end
    return w
end

# `e + c`, one sum where `e` is one already.
function _shifted(e::ASTExpr, c::Int)
    if e isa OpExpr && e.op == "+" && length(e.args) == 2 && e.args[2] isa IntExpr
        return _shifted(e.args[1], Int(e.args[2].value) + c)
    end
    c == 0 && return e
    e isa IntExpr && return IntExpr(e.value + c)
    return OpExpr("+", ASTExpr[e, IntExpr(c)])
end

# `e` with every name in scope replaced by what it is in a piece.
function _put(e::ASTExpr, w::_Walk, roots::Vector{ASTExpr})
    by = Dict{String, ASTExpr}(
        n => at.root == 0 ? IntExpr(at.c) : _shifted(roots[at.root], at.c) for (n, at) in w.names
    )
    _range_parent(in(keys(by)), e) &&
        throw(_NotATotal("a range depends on a position that is no loop of its own"))
    return substitute(e, by)
end

# Whether a nested range in `e` names a parent `hit` holds for.
function _range_parent(hit::F, e) where {F}
    e isa OpExpr || return false
    for r in values(_ranges_dict(e))
        of = r isa IndexSetRef ? r.of : r isa AbstractDict ? get(r, "of", ()) : ()
        any(p -> hit(String(p)), something(of, ())) && return true
    end
    return any(c -> _range_parent(hit, c), child_exprs(e))
end

_zero() = NumExpr(0.0)

# Whether `e` has a part that can be a term of its own: an array read at the
# element, or a total.
function _divides(T::_Totals, e)
    e isa VarExpr && return haskey(T.defs, e.name) && e.name in T.by_cell
    e isa OpExpr || return false
    e.op in ("+", "-", "*", "/", "ifelse") && return any(a -> _divides(T, a), e.args)
    e.op == "index" && return !(e.args[1] isa VarExpr) || _array_def(T, e.args[1].name) !== nothing
    return _is_faq_op(e.op)
end

# The definition of the array observed `n`, when it does not run over every lane
# set: no lane can hold it.
function _array_def(T::_Totals, n::String)
    over = get(T.axes, n, String[])
    return all(in(over), T.sets) ? nothing : get(T.arrays, n, nothing)
end

function _pieces(T::_Totals, e::ASTExpr, w::_Walk)::Vector{_SharePiece}
    _lane_is_zero(e) && return _SharePiece[]
    w.depth > 64 && throw(_NotATotal("it is nested too deeply"))
    _divides(T, e) || return _leaf(T, e, w)
    return try
        _parts(T, e, w)
    catch err
        err isa _NotATotal || rethrow()
        # A term at the lane's own cell needs no total in it.
        v = _note!(copy(w), T, e)
        along, left = _along(T, v, true)
        isempty(left) || rethrow()
        _SharePiece[_piece(T, e, v, along)]
    end
end

function _parts(T::_Totals, e::ASTExpr, w::_Walk)
    e isa OpExpr || return _leaf(T, e, w)
    n = length(e.args)
    if e.op == "+" || e.op == "-"
        return _join(e, Vector{_SharePiece}[_pieces(T, a, w) for a in e.args])
    elseif e.op == "*"
        own = [k for k in 1:n if !_share_uniform(T, e.args[k])]
        length(own) > 1 && throw(_NotATotal("more than one factor of a product depends on the cells"))
        why = _NotATotal("no factor of a product is a total")
        for k in (isempty(own) ? (1:n) : own)
            try
                return _within(T, e, k, w)
            catch err
                err isa _NotATotal || rethrow()
                why = err
            end
        end
        throw(why)
    elseif e.op == "/" && n == 2
        _share_uniform(T, e.args[2]) || throw(_NotATotal("a divisor depends on the cells"))
        return _within(T, e, 1, w)
    elseif e.op == "ifelse" && n == 3
        _share_uniform(T, e.args[1]) || throw(_NotATotal("a condition depends on the cells"))
        v = _note!(copy(w), T, e.args[1])
        out = _SharePiece[]
        for k in 2:3, p in _pieces(T, e.args[k], v)
            when = _put(e.args[1], v, p.roots)
            args = k == 2 ? ASTExpr[when, p.body, _zero()] : ASTExpr[when, _zero(), p.body]
            push!(out, _with_body(p, OpExpr("ifelse", args)))
        end
        return out
    elseif e.op == "index"
        at = map(s -> _walk_at(w, s), e.args[2:end])
        any(isnothing, at) && throw(_NotATotal("an array is read at a computed position"))
        a = e.args[1]
        a isa VarExpr && _array_def(T, a.name) === nothing && return _leaf(T, e, w)
        return _element(T, a, _At[at...], w, false)
    elseif _is_faq_op(e.op)
        return _leaf(T, e, w)
    end
    throw(_NotATotal("`$(e.op)` of totals is not a total"))
end

_with_body(p::_SharePiece, body) = _SharePiece(p.positions, p.free, body, p.roots)

# The pieces of operand `k` of `e`, each inside `e`.
function _within(T::_Totals, e::OpExpr, k::Int, w::_Walk)
    w = copy(w)
    foreach(j -> j == k || _note!(w, T, e.args[j]), eachindex(e.args))
    return map(_pieces(T, e.args[k], w)) do p
        args = ASTExpr[j == k ? p.body : _put(a, w, p.roots) for (j, a) in enumerate(e.args)]
        _with_body(p, reconstruct(e; args))
    end
end

# The pieces of the operands of the sum `e`. Where each operand has at most one
# and all have the same positions, they stay one sum.
function _join(e::OpExpr, parts::Vector{Vector{_SharePiece}})
    all_ = reduce(vcat, parts; init = _SharePiece[])
    isempty(all_) && return all_
    p1 = all_[1]
    same(p) = p.positions == p1.positions && p.free == p1.free && p.roots == p1.roots
    if all(same, all_) && all(p -> length(p) <= 1, parts)
        args = ASTExpr[isempty(p) ? _zero() : p[1].body for p in parts]
        return _SharePiece[_with_body(p1, reconstruct(e; args))]
    end
    negated(k) = e.op == "-" && (k > 1 || length(parts) == 1)
    return _SharePiece[
        negated(k) ? _with_body(p, OpExpr("-", ASTExpr[p.body])) : p
            for (k, part) in enumerate(parts) for p in part
    ]
end

# The number of axes of `e`, 0 for a scalar.
function _share_rank(T::_Totals, e)
    e isa VarExpr && return length(get(T.axes, e.name, String[]))
    e isa OpExpr || return 0
    _is_faq_op(e.op) && return e.output_idx === nothing ? 0 : length(e.output_idx)
    e.op == "makearray" && return isempty(e.regions) ? 0 : length(e.regions[1])
    _is_elementwise_node(e) && return maximum(a -> _share_rank(T, a), e.args; init = 0)
    return 0
end

# The pieces of the array observed `n` at `at`.
function _defined(T::_Totals, n::String, at::Vector{_At}, w::_Walk)
    w = copy(w)
    w.depth += 1
    empty!(w.names)
    eq = _array_def(T, n)::Equation
    return try
        if eq.lhs isa VarExpr
            _element(T, _looped(T, eq.rhs, n), at, w, false)
        else
            L = eq.lhs::OpExpr
            (_is_faq_op(L.op) && L.filter === nothing && L.expr_body isa OpExpr) ||
                throw(_NotATotal("it is not defined by one array expression"))
            subs = (L.expr_body::OpExpr).args[2:end]
            outs = _output_idx_strings(L)
            (length(subs) == length(at) && all(s -> s isa VarExpr && s.name in outs, subs)) ||
                throw(_NotATotal("it is not defined at its own loops"))
            for (s, a) in zip(subs, at)
                lo, hi = _share_bounds(T, L.ranges[s.name], s.name)
                _keep!(w, a, lo, hi) || return _SharePiece[]
                w.names[s.name] = a
            end
            _value(T, eq.rhs, _At[w.names[o] for o in outs], w)
        end
    catch err
        err isa _NotATotal || rethrow()
        throw(_NotATotal("in '$n', $(err.why)"))
    end
end

# An elementwise definition of the array `n` as an array `faq`: operands align by
# the names of the index sets they are declared over (esm-spec §4.3.4).
function _looped(T::_Totals, rhs::ASTExpr, n::String)
    (rhs isa VarExpr || (rhs isa OpExpr && _is_elementwise_node(rhs))) || return rhs
    _share_rank(T, rhs) == 0 && return rhs
    shape = get(T.declared, n, nothing)
    shape === nothing && return rhs
    return _lift_to_faq(rhs, shape, Set{String}(keys(T.declared)), T.declared)
end

# The value `rhs` over the loops at `at`: an array of them, or one element.
_value(T::_Totals, rhs, at::Vector{_At}, w::_Walk) =
    _share_rank(T, rhs) == 0 ? _pieces(T, rhs, w) : _element(T, rhs, at, w, false)

# A range as its integer bounds.
function _share_bounds(T::_Totals, r, loop)
    set = _lane_range_set(r)
    set !== nothing && haskey(T.ext, set) && return (1, T.ext[set])
    if r isa AbstractVector && length(r) == 2
        lo, hi = _lane_int(r[1]), _lane_int(r[2])
        lo === nothing || hi === nothing || return (lo, hi)
    end
    throw(_NotATotal("the loop '$loop' has no constant range"))
end

# The pieces of the array `a` at the position `at`. `placed`: `a` fills a region
# in order, whatever its own ranges start from.
function _element(T::_Totals, a::ASTExpr, at::Vector{_At}, w::_Walk, placed::Bool)
    _lane_is_zero(a) && return _SharePiece[]
    if a isa VarExpr
        _array_def(T, a.name) === nothing || return _defined(T, a.name, at, w)
        _share_rank(T, a) == length(at) || throw(_NotATotal("an array is read at the wrong rank"))
        w = copy(w)
        return _leaf(T, OpExpr("index", ASTExpr[a; _named_subs!(w, at)]), w)
    end
    a isa OpExpr || throw(_NotATotal("an array is read at the wrong rank"))
    a.op == "makearray" && return _regions(T, a, at, w)
    w = copy(w)
    w.depth += 1
    if _is_faq_op(a.op)
        outs = a.output_idx === nothing ? Any[] : a.output_idx
        length(outs) == length(at) || throw(_NotATotal("an array is read at the wrong rank"))
        _lane_faq_fields_ok(a) || throw(_NotATotal("an array " * _LANE_FAQ_FIELDS_REFUSAL))
        rest = Dict{String, Any}(_ranges_dict(a))
        # The loops of `a` hide the names around it.
        filter!(kv -> !haskey(rest, first(kv)), w.names)
        for (o, x) in zip(outs, at)
            r = o isa AbstractString ? pop!(rest, String(o), nothing) : nothing
            if r === nothing
                _keep!(w, x, 1, 1) || return _SharePiece[]
                continue
            end
            lo, hi = _share_bounds(T, r, o)
            set = _lane_range_set(r)
            set === nothing || x.root == 0 || push!(w.roots[x.root].reads, set)
            lo == 1 || placed || throw(_NotATotal("an array whose loop '$o' starts at $lo is read"))
            _keep!(w, x, 1, hi - lo + 1) || return _SharePiece[]
            w.names[String(o)] = _plus(x, lo - 1)
        end
        return _pieces(T, _folded(a, rest), w)
    end
    _is_elementwise_node(a) || throw(_NotATotal("`$(a.op)` of arrays is not a total"))
    # An elementwise operation: its element is that of its operands.
    named = unique(
        T.axes[x.name] for x in a.args if x isa VarExpr && !isempty(get(T.axes, x.name, String[]))
    )
    length(named) > 1 && throw(_NotATotal("an operation combines arrays over different axes"))
    subs = _named_subs!(w, at)
    args = map(a.args) do x
        r = _share_rank(T, x)
        r == 0 && return x
        r == length(at) || throw(_NotATotal("an array is read at the wrong rank"))
        return OpExpr("index", ASTExpr[x; subs])
    end
    return _pieces(T, reconstruct(a; args = ASTExpr[args...]), w)
end

# Names for the positions `at`, as subscripts.
function _named_subs!(w::_Walk, at::Vector{_At})
    return map(enumerate(at)) do (d, x)
        name = "__share_at_$(w.depth)_$d"
        w.names[name] = x
        VarExpr(name)
    end
end

# The body of the `faq` `a` folded over its loops `rest`, with its filter.
function _folded(a::OpExpr, rest::Dict{String, Any})
    body = a.expr_body::ASTExpr
    isempty(rest) && a.filter === nothing && return body
    oplus, _ = _aggregate_oplus_identity(a.semiring, a.reduce)
    isempty(rest) && oplus == "+" && return OpExpr("ifelse", ASTExpr[a.filter, body, _zero()])
    return reconstruct(a; output_idx = Any[], ranges = rest)
end

# A point or adjacent pair is completely described by its two corners.
# Record the first later writer at each, including zeros, since a narrowed
# read may only see one corner.
function _cell_hits(boxes, order)
    wide = Int[]
    for k in order
        b = boxes[k]
        if any(x -> x[2] > x[1] && x[2] != x[1] + 1, b) || count(x -> x[1] != x[2], b) > 1
            push!(wide, k)
        end
    end
    seen = Dict{Vector{Int}, Int}()
    stop = length(boxes) + 1
    hits = fill((stop, stop), length(boxes))
    remaining = length(wide)
    for k in Iterators.reverse(order)
        if remaining > 0 && wide[remaining] == k
            remaining -= 1
            continue
        end
        lo = first.(boxes[k])
        a = get(seen, lo, stop)
        seen[lo] = k
        if all(x -> x[1] == x[2], boxes[k])
            hits[k] = (a, a)
        else
            hi = last.(boxes[k])
            hits[k] = (a, get(seen, hi, stop))
            seen[hi] = k
        end
    end
    return hits, wide
end

# The pieces of the `makearray` `m` at `at`: those of every region whose value is
# not zero, where no later region replaces it.
function _regions(T::_Totals, m::OpExpr, at::Vector{_At}, w::_Walk, build = _cover_box_index)
    boxes = map(m.regions) do region
        b = [(_lane_int(r[1]), _lane_int(r[2])) for r in region]
        any(x -> x[1] === nothing || x[2] === nothing, b) &&
            throw(_NotATotal("a region bound is not a number"))
        length(b) == length(at) || throw(_NotATotal("an array is read at the wrong rank"))
        Tuple{Int, Int}[b...]
    end
    empty(b) = any(x -> x[2] < x[1], b)
    out = _SharePiece[]
    order = Int[]
    for k in eachindex(boxes)
        empty(boxes[k]) && continue
        isempty(order) && (k > length(m.values) || _lane_is_zero(m.values[k])) && continue
        push!(order, k)
    end
    isempty(order) && return out
    hits, wide = _cell_hits(boxes, order)
    # A single wide read can check later writes in one linear scan.
    reads = filter(k -> k <= length(m.values) && !_lane_is_zero(m.values[k]), wide)
    scan = length(reads) == 1 ? only(reads) : 0
    length(reads) > 1 && (wide = order)
    index = if !isempty(wide)
        # Include the region number so the first hit is the first later writer.
        indexed = map(eachindex(boxes)) do k
            axes = _CoverAxis[_cover_axis(lo, hi) for (lo, hi) in boxes[k]]
            push!(axes, _cover_axis(k, k))
        end
        build(indexed, wide)
    end
    for (k, (box, value)) in enumerate(zip(boxes, m.values))
        (empty(box) || _lane_is_zero(value)) && continue
        v = copy(w)
        v.depth += 1
        all(((x, b),) -> _keep!(v, x, b...), collect(zip(at, box))) || continue
        stop = length(boxes) + 1
        if k < length(boxes) && (index !== nothing || hits[k] != (stop, stop))
            query = _CoverAxis[_cover_axis(_reach(v, x)...) for x in at]
            push!(query, _cover_axis(k + 1, length(boxes)))
            hit = stop
            if k == scan
                for j in (k + 1):length(boxes)
                    empty(boxes[j]) && continue
                    if all(((r, b),) -> b[1] <= last(r) && first(r) <= b[2], zip(query, boxes[j]))
                        hit = j
                        break
                    end
                end
            else
                for d in 1:2
                    if hits[k][d] < hit && all(((r, b),) -> b[d] in r, zip(query, box))
                        hit = hits[k][d]
                    end
                end
                index === nothing || (hit = _cover_first_before(index, query, hit))
            end
            if hit <= length(boxes)
                all(((r, b),) -> b[1] <= first(r) && last(r) <= b[2], zip(query, boxes[hit])) && continue
                throw(_NotATotal("a later region of a makearray covers part of a total"))
            end
        end
        value isa OpExpr && !_is_faq_op(value.op) && value.op == "apply_operator" &&
            throw(_NotATotal("a template call that fills a region is not a total"))
        rank = _share_rank(T, value)
        if rank == 0
            append!(out, _pieces(T, value, v))
            continue
        end
        # A value of lower rank leaves the region's axes of one cell out.
        covered = rank == length(box) ? collect(eachindex(box)) : findall(b -> b[1] != b[2], box)
        length(covered) == rank || throw(_NotATotal("a value does not fit its region"))
        append!(out, _element(T, value, _At[_plus(at[d], 1 - box[d][1]) for d in covered], v, true))
    end
    return out
end

# The loop of the state that runs over each lane set, whole, as root => lane set,
# and the lane sets left: a loop that subscripts an axis of the set, or, with
# `unnamed`, one of its length that subscripts none.
function _along(T::_Totals, w::_Walk, unnamed::Bool)
    along = Dict{Int, Int}()
    for named in (unnamed ? (true, false) : (true,)), (s, set) in enumerate(T.sets)
        s in values(along) && continue
        r = findfirst(eachindex(w.roots)) do r
            x = w.roots[r]
            !haskey(along, r) && x.hi - x.lo + 1 == T.ext[set] &&
                (named ? set in x.reads : !any(in(keys(T.ext)), x.reads))
        end
        r === nothing || (along[r] = s)
    end
    return along, String[set for (s, set) in enumerate(T.sets) if !(s in values(along))]
end

function _leaf(T::_Totals, e::ASTExpr, w::_Walk)
    w = _note!(copy(w), T, e)
    along, left = _along(T, w, false)
    isempty(left) && return _SharePiece[_piece(T, e, w, along)]
    why = _NotATotal("a term is the same for every cell along a lane set, which no cell owns")
    sum_ = e isa OpExpr && _is_faq_op(e.op) && _share_rank(T, e) == 0
    loops(left) = try
        _share_loops(T, e, left)
    catch err
        err isa _NotATotal || rethrow()
        why = err
        nothing
    end
    if sum_
        of = loops(left)
        of === nothing || return _SharePiece[_piece(T, _total_over(T, e, left, of), w, along, of)]
    elseif e isa VarExpr && length(left) == length(T.sets) && haskey(T.defs, e.name)
        return _SharePiece[_piece(T, _share(T, e), w, along)]
    end
    # Loops that subscript nothing are told apart by their length alone.
    along, left = _along(T, w, true)
    isempty(left) && return _SharePiece[_piece(T, e, w, along)]
    if sum_
        first_why = why
        of = loops(left)
        of === nothing || return _SharePiece[_piece(T, _total_over(T, e, left, of), w, along, of)]
        why = first_why
    end
    throw(why)
end

# The term `e`, whose loops along the lane sets are `along`.
function _piece(T::_Totals, e::ASTExpr, w::_Walk, along::Dict{Int, Int}, lane_loops = ())
    roots = ASTExpr[IntExpr(0) for _ in w.roots]
    at = Vector{SharePosition}(undef, length(w.roots))
    free = Tuple{String, Int}[]
    for r in eachindex(w.roots)
        count(a -> a[1].root == r, w.axes) == 1 ||
            throw(_NotATotal("one loop is the position along two axes"))
    end
    # Free positions are numbered in the order of the state's axes.
    for (a, set) in w.axes
        r = a.root
        r == 0 && continue
        x = w.roots[r]
        before = x.lo - 1
        if haskey(along, r)
            roots[r] = _shifted(VarExpr(_share_loop(T.sets[along[r]])), before)
            at[r] = SharePosition(:cell, along[r], before)
        elseif x.lo == x.hi
            roots[r] = IntExpr(x.lo)
            at[r] = SharePosition(:fixed, 0, x.lo)
        else
            s = findfirst(in(x.reads), T.sets)
            s === nothing || throw(
                _NotATotal(
                    "a position runs over the elements $(x.lo)..$(x.hi) along the lane set " *
                        "'$(T.sets[s])', which is not the lane's own cell"
                )
            )
            push!(free, (set, x.hi - x.lo + 1))
            roots[r] = _shifted(VarExpr(_free_loop(length(free))), before)
            at[r] = SharePosition(:free, 0, before)
        end
    end
    positions = SharePosition[
        a.root == 0 ? SharePosition(:fixed, 0, a.c) :
            SharePosition(at[a.root].kind, at[a.root].set, at[a.root].offset + a.c)
            for (a, _) in w.axes
    ]
    body = _put(e, w, roots)
    cell = Set{String}(_share_loop(s) for s in T.sets)
    union!(cell, lane_loops)
    isempty(free) || !_chosen_by_cell(body, cell) ||
        throw(_NotATotal(_CHOSEN_BY_CELL))
    return _SharePiece(positions, free, body, roots)
end

const _CHOSEN_BY_CELL = "a position is chosen by comparing it with a value of the cell"

# Whether `e` compares a free position for equality with something that depends on
# a name in `cell`: a position read from data or from a table.
function _chosen_by_cell(e, cell::Set{String})
    e isa OpExpr || return false
    if e.op == "==" && length(e.args) == 2
        a, b = free_variables(e.args[1]), free_variables(e.args[2])
        free(s) = any(startswith("__share_axis_"), s)
        own(s) = any(in(cell), s)
        ((free(a) && own(b)) || (free(b) && own(a))) && return true
    end
    return any(c -> _chosen_by_cell(c, cell), child_exprs(e))
end

# The contributions of a lane to the array state `n`, whose equations are `eqs`.
function _placed(T::_Totals, n::String, eqs::Vector{Equation})
    shape = T.declared[n]
    sizes = Int[T.ext[s] for s in shape]
    out = _SharePiece[]
    for eq in eqs
        L = eq.lhs::OpExpr
        w = _Walk(_Root[], Dict{String, _At}(), Tuple{_At, String}[], 0)
        loops = _At[]
        if _is_faq_op(L.op)
            (L.filter === nothing && _lane_faq_fields_ok(L)) ||
                throw(_NotATotal("its left-hand side filters its loops"))
            for (k, o) in enumerate(_output_idx_strings(L))
                push!(w.roots, _Root(_share_bounds(T, L.ranges[o], o)..., Set{String}()))
                push!(loops, _At(k, 0))
                w.names[o] = loops[end]
            end
            L = L.expr_body::OpExpr
        end
        target = L.args[1]
        rhs = eq.rhs
        if target isa VarExpr
            for (k, n) in enumerate(sizes)
                push!(w.roots, _Root(1, n, Set{String}()))
                push!(loops, _At(k, 0))
            end
            at = loops
            rhs = _looped(T, rhs, n)
        else
            at = map(s -> _walk_at(w, s), (target::OpExpr).args[2:end])
            any(isnothing, at) && throw(_NotATotal("it writes elements at a computed position"))
        end
        for (x, s) in zip(at, shape)
            push!(w.axes, (x, s))
            x.root == 0 || push!(w.roots[x.root].reads, s)
        end
        for p in _value(T, rhs, loops, w)
            k = findfirst(q -> q.positions == p.positions && last.(q.free) == last.(p.free), out)
            k === nothing ? push!(out, p) :
                (out[k] = _with_body(out[k], OpExpr("+", ASTExpr[out[k].body, p.body])))
        end
    end
    own = Set{String}(_share_loop(s) for s in T.sets)
    for p in out
        # Again here: a factor or a condition outside a term is no part of its piece.
        isempty(p.free) || !_chosen_by_cell(p.body, own) || throw(_NotATotal(_CHOSEN_BY_CELL))
        f = 0
        for (d, x) in enumerate(p.positions)
            lo, hi = x.kind === :fixed ? (x.offset, x.offset) :
                (1, x.kind === :cell ? T.ext[T.sets[x.set]] : p.free[f += 1][2]) .+ x.offset
            1 <= lo && hi <= sizes[d] || throw(
                _NotATotal("a term reaches the elements $lo..$hi of axis $d of $(sizes[d])")
            )
        end
    end
    return out
end
