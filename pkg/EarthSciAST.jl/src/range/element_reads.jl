# `element_reads` (API_SPEC §5.8, "Element reads"): which elements of each
# state and of each array parameter an element of the right-hand side reads.
#
# `halo` (range/need_analysis.jl) answers how far a tile reaches along a cut
# axis, as one interval per variable, and refuses a program it cannot bound.
# This report never refuses: a subscript it cannot resolve reads every element
# along its own axis of its own variable, and says nothing about any other
# read.
#
# The walk reads each equation of the build's equation stream once, through
# the same context as `halo` (`_need_context`, `_need_enter`, `_need_arg`,
# `_need_ground`). An index symbol is bound to the elements it takes as a
# function of ONE output index, as runs (`ReadRun`); a subscript is evaluated
# over the values of the symbol it names and composed with that symbol's runs.
# The work is therefore the number of subscripts times the length of an axis,
# never the number of cells. A read of an observed is replaced by the reads of
# the observed's own definition, composed the same way.

"""
    ReadRun

Output indices `lo:hi`, each reading one element along an axis: the output
index plus `at` when `kind` is `:offset`, element `at` when it is `:element`.
Runs may overlap: an output index then reads one element per run holding it.
"""
struct ReadRun
    lo::Int
    hi::Int
    kind::Symbol
    at::Int
end
Base.isless(a::ReadRun, b::ReadRun) =
    isless((a.lo, a.hi, a.kind === :element, a.at), (b.lo, b.hi, b.kind === :element, b.at))

"""
    AxisRead

The elements read along one axis of a variable. `kind` is `:runs` (a function
of the output's index along its axis `axis`, as `runs`), `:fixed` (the same
elements, `ranges`, for every output index) or `:every` (every element: the
subscript is not resolved when the program is built).
"""
struct AxisRead
    kind::Symbol
    axis::Int
    runs::Vector{ReadRun}
    ranges::Vector{UnitRange{Int}}
end
Base.:(==)(a::AxisRead, b::AxisRead) =
    a.kind === b.kind && a.axis == b.axis && a.runs == b.runs && a.ranges == b.ranges
_rd_every() = AxisRead(:every, 0, ReadRun[], UnitRange{Int}[])
_rd_fixed(s::_ISet) = AxisRead(:fixed, 0, ReadRun[], s.ivs)
_rd_runs(axis::Int, runs) = AxisRead(:runs, axis, runs, UnitRange{Int}[])

"""
    ElementRead

One read (API_SPEC §5.8, "Element reads"): the elements `output` reads of
`variable` (`kind`: `:state` or `:parameter`), for the output elements in
`cells`, which gives the index ranges per axis of `output`. An output element
reads the product of what `axes`, one [`AxisRead`](@ref) per axis of
`variable`, give at its indices. `exact` says whether these are exactly the
elements the definition names; when `false` some of them may not be read, and
none that is read is missing. A read is a value: do not change the vectors it
holds, because [`reads_at_cells`](@ref) looks runs up in an index built with
it. A report's own `reads` may be filtered.
"""
struct ElementRead
    output::String
    cells::Vector{Vector{UnitRange{Int}}}
    variable::String
    kind::Symbol
    axes::Vector{AxisRead}
    exact::Bool
    indexes::Vector{Vector{Int}}
end

ElementRead(output, cells, variable, kind, axes, exact) = ElementRead(
    output, cells, variable, kind, axes, exact, [_rd_index(a.runs) for a in axes]
)

"""
    ElementReads

The report of [`element_reads`](@ref): `reads`, a vector of
[`ElementRead`](@ref), and `evaluations`, the number of subscript evaluations
it took, which is what its cost is measured by.
"""
struct ElementReads
    reads::Vector{ElementRead}
    evaluations::Int
    output_sets::Dict{String, Vector{String}}
    output_extents::Dict{String, Vector{UnitRange{Int}}}
    extents::Dict{String, Vector{UnitRange{Int}}}
end

"""
    CellElements

The elements of one variable a list of cells reads ([`reads_at_cells`](@ref)):
`at`, ascending 1-based column-major positions within the variable, or
`nothing` for every element; and whether each read they come from is `exact`.
"""
struct CellElements
    at::Union{Nothing, Vector{Int}}
    exact::Bool
end

# ---- runs ----

const _RD_COMBINATIONS = 64   # reduction-index combinations per subscript
const _RD_READS = 64          # separate reads of one variable an output keeps
const _RD_BOXES = 64          # boxes a `makearray` region is cut into
const _RD_DEPTH = 64          # how deep operator references may nest

_rd_image(r::ReadRun) = r.kind === :offset ? ((r.lo + r.at):(r.hi + r.at)) : (r.at:r.at)

function _rd_union(rs)
    v = sort!(UnitRange{Int}[r for r in rs if !isempty(r)]; by = first)
    out = UnitRange{Int}[]
    for r in v
        if !isempty(out) && first(r) <= last(out[end]) + 1
            out[end] = first(out[end]):max(last(out[end]), last(r))
        else
            push!(out, r)
        end
    end
    return _ISet(out)
end
_rd_image(runs::Vector{ReadRun}) = _rd_union(_rd_image(r) for r in runs)
_rd_covered(runs::Vector{ReadRun}) = _rd_union(r.lo:r.hi for r in runs)

# `runs` sorted, without repeats and joined where one run continues another. One
# index alone reads a fixed element. An index and element can still be in both a
# run of an offset and a longer one of a fixed element.
function _rd_tidy(runs)
    offsets = Dict{Int, _ISet}()
    elements = Dict{Int, _ISet}()
    groups = Dict{Tuple{Bool, Int}, Vector{UnitRange{Int}}}()
    for r in runs
        r.lo <= r.hi || continue
        k = r.kind === :element ? (true, r.at) :
            r.lo == r.hi ? (true, r.lo + r.at) : (false, r.at)
        push!(get!(() -> UnitRange{Int}[], groups, k), r.lo:r.hi)
    end
    for ((el, at), rs) in groups
        (el ? elements : offsets)[at] = _rd_union(rs)
    end
    # A lone index next to (or inside) a run of its offset belongs to it. The
    # lone indices of an offset are walked in order beside its runs, and one
    # that joined takes the next with it.
    lone = Dict{Int, Vector{Int}}()
    for (g, s) in elements, r in s.ivs
        length(r) == 1 && haskey(offsets, g - first(r)) &&
            push!(get!(() -> Int[], lone, g - first(r)), first(r))
    end
    joined = Set{Tuple{Int, Int}}()
    for (k, xs) in lone
        ivs = offsets[k].ivs
        i = 1
        add = UnitRange{Int}[]
        for x in sort!(xs)
            while i <= length(ivs) && last(ivs[i]) + 1 < x
                i += 1
            end
            if (!isempty(add) && last(add[end]) == x - 1) || (i <= length(ivs) && first(ivs[i]) - 1 <= x)
                push!(add, x:x)
                push!(joined, (x, x + k))
            end
        end
        isempty(add) || (offsets[k] = _rd_union(Iterators.flatten((ivs, add))))
    end
    for (g, s) in elements
        elements[g] = _ISet(filter(r -> length(r) != 1 || !((first(r), g) in joined), s.ivs))
    end
    out = ReadRun[]
    for (k, s) in offsets, r in s.ivs
        push!(out, ReadRun(first(r), last(r), :offset, k))
    end
    for (g, s) in elements, r in s.ivs
        push!(out, ReadRun(first(r), last(r), :element, g))
    end
    return sort!(out)
end

# Runs are sorted by start. Index each subtree's maximum end at its midpoint
# so a long run overlapping many short ones cannot force a full scan.
function _rd_index(runs)
    ends = Vector{Int}(undef, length(runs))
    function build(l, h)
        l > h && return typemin(Int)
        m = (l + h) ÷ 2
        return ends[m] = max(runs[m].hi, build(l, m - 1), build(m + 1, h))
    end
    build(1, length(runs))
    return ends
end

function _rd_intersecting(visit, runs, ends, span, l = 1, h = length(runs))
    l > h && return nothing
    m = (l + h) ÷ 2
    (ends[m] < first(span) || runs[l].lo > last(span)) && return nothing
    _rd_intersecting(visit, runs, ends, span, l, m - 1)
    runs[m].lo <= last(span) && runs[m].hi >= first(span) && visit(runs[m])
    _rd_intersecting(visit, runs, ends, span, m + 1, h)
    return nothing
end

# The runs that read `inner` at what each run of `outer` gives.
function _rd_through(outer::Vector{ReadRun}, inner::Vector{ReadRun})
    out = ReadRun[]
    ends = _rd_index(inner)
    for o in outer
        _rd_intersecting(inner, ends, _rd_image(o)) do i
            if o.kind === :offset
                push!(
                    out, ReadRun(
                        max(o.lo, i.lo - o.at), min(o.hi, i.hi - o.at), i.kind,
                        i.kind === :offset ? o.at + i.at : i.at
                    )
                )
            else
                push!(out, ReadRun(o.lo, o.hi, :element, i.kind === :offset ? o.at + i.at : i.at))
            end
        end
    end
    return _rd_tidy(out)
end

# `runs` where the element they read lies in `to`, and at the output indices
# `at` only.
_rd_runs_into(runs, to::_ISet) =
    _rd_through(runs, ReadRun[ReadRun(first(r), last(r), :offset, 0) for r in to.ivs])
function _rd_runs_at(runs, at::_ISet)
    out = ReadRun[]
    for r in runs
        j = _rd_first_reaching(at.ivs, r.lo)
        while j <= length(at.ivs) && first(at.ivs[j]) <= r.hi
            s = at.ivs[j]
            push!(out, ReadRun(max(r.lo, first(s)), min(r.hi, last(s)), r.kind, r.at))
            j += 1
        end
    end
    return _rd_tidy(out)
end

# The first range of a set that ends at `x` or later: the ranges are sorted and
# disjoint.
_rd_first_reaching(ivs, x) = searchsortedfirst(ivs, x:x; by = last)

function _rd_holds(ivs, x)
    i = _rd_first_reaching(ivs, x)
    return i <= length(ivs) && x in ivs[i]
end

# What two sets share, in one walk of both.
function _rd_meet(a::_ISet, b::_ISet)
    out = UnitRange{Int}[]
    i = j = 1
    while i <= length(a.ivs) && j <= length(b.ivs)
        x, y = a.ivs[i], b.ivs[j]
        push!(out, max(first(x), first(y)):min(last(x), last(y)))
        last(x) < last(y) ? (i += 1) : (j += 1)
    end
    return _rd_union(out)
end

# Whether some output index reads more than one element along the axis.
function _rd_several(a::AxisRead)
    a.kind === :every && return true
    a.kind === :fixed && return sum(length, a.ranges; init = 0) > 1
    s = sort!([(r.lo, r.hi) for r in a.runs])
    return any(k -> s[k + 1][1] <= s[k][2], 1:(length(s) - 1))
end

# How many of `axes` follow output axis `d`.
_rd_followers(axes, d) = count(a -> a.kind === :runs && a.axis == d, axes)

# `a` restricted to the elements `to`, narrowing the output cells `dom`;
# `nothing` when no output cell reads any of them.
function _rd_restrict!(dom::Vector{_ISet}, a::AxisRead, to::_ISet)
    a.kind === :every && return a
    if a.kind === :fixed
        s = _rd_meet(_ISet(a.ranges), to)
        return isempty(s) ? nothing : _rd_fixed(s)
    end
    runs = _rd_runs_into(a.runs, to)
    dom[a.axis] = _rd_meet(dom[a.axis], _rd_covered(runs))
    return isempty(dom[a.axis]) ? nothing : _rd_runs(a.axis, runs)
end

# ---- reads ----

# One read of `variable` by an output (a state's derivative or an observed),
# over the output cells `dom`.
struct _Read
    variable::String
    dom::Vector{_ISet}
    axes::Vector{AxisRead}
    exact::Bool
end

# `outer`, a read of an observed, as the read `inner` its definition makes.
function _rd_compose(outer::_Read, inner::_Read)
    dom = copy(outer.dom)
    exact = outer.exact && inner.exact
    taken = AxisRead[]
    for (d, a) in enumerate(outer.axes)
        t = _rd_restrict!(dom, a, inner.dom[d])
        t === nothing && return nothing
        (a.kind === :every || (_rd_several(t) && _rd_followers(inner.axes, d) > 1)) &&
            (exact = false)
        push!(taken, t)
    end
    axes = map(inner.axes) do a
        a.kind === :runs || return a
        t = taken[a.axis]
        t.kind === :every && return t
        t.kind === :fixed && return _rd_fixed(_rd_image(_rd_runs_at(a.runs, _ISet(t.ranges))))
        return _rd_runs(t.axis, _rd_through(t.runs, a.runs))
    end
    return _Read(inner.variable, dom, axes, exact)
end

# The reads of one output, per variable in the order first met.
struct _ReadList
    order::Vector{String}
    by::Dict{String, Vector{_Read}}
end
_ReadList() = _ReadList(String[], Dict{String, Vector{_Read}}())
_rd_reads(l::_ReadList) = _Read[r for v in l.order for r in l.by[v]]

# Two axis reads as one that covers both, or `nothing`.
function _rd_join(a::AxisRead, b::AxisRead)
    a.kind === :fixed && b.kind === :fixed &&
        return _rd_fixed(_iset_union(_ISet(a.ranges), _ISet(b.ranges)))
    a.kind === :runs && b.kind === :runs && a.axis == b.axis &&
        return _rd_runs(a.axis, _rd_tidy(vcat(a.runs, b.runs)))
    return nothing
end

function _rd_add!(l::_ReadList, r::_Read)
    axes = AxisRead[
        a.kind === :runs ? _rd_runs(a.axis, _rd_runs_at(a.runs, r.dom[a.axis])) : a
            for a in r.axes
    ]
    any(a -> a.kind === :runs && isempty(a.runs), axes) && return l
    r = _Read(r.variable, r.dom, axes, r.exact)
    haskey(l.by, r.variable) || push!(l.order, r.variable)
    list = get!(() -> _Read[], l.by, r.variable)
    for (k, have) in enumerate(list)
        have.dom == r.dom || continue
        other = findall(d -> have.axes[d] != r.axes[d], eachindex(r.axes))
        if isempty(other)
            list[k] = _Read(r.variable, r.dom, r.axes, have.exact || r.exact)
            return l
        elseif length(other) == 1
            d = only(other)
            joined = _rd_join(have.axes[d], r.axes[d])
            joined === nothing && continue
            axes = copy(have.axes)
            axes[d] = joined
            list[k] = _Read(r.variable, r.dom, axes, have.exact && r.exact)
            return l
        end
    end
    push!(list, r)
    if length(list) > _RD_READS
        dom = foldl((a, b) -> _ISet[_iset_union(x, y) for (x, y) in zip(a, b)], (x.dom for x in list))
        axes = foldl(
            (a, b) -> AxisRead[something(_rd_join(x, y), _rd_every()) for (x, y) in zip(a, b)],
            (x.axes for x in list)
        )
        l.by[r.variable] = [_Read(r.variable, dom, axes, false)]
    end
    return l
end

# ---- the walk ----

# The values a subscript or a loop symbol takes. `choices` names the reduction
# indices (and other several-valued symbols) it varies with: two axes that
# share one do not vary independently.
struct _RdValues
    at::AxisRead
    choices::Set{Int}
end
_rd_unknown() = _RdValues(_rd_every(), Set{Int}())
_rd_identity(axis::Int, s::_ISet) = _RdValues(
    _rd_runs(axis, _rd_tidy(ReadRun[ReadRun(first(r), last(r), :offset, 0) for r in s.ivs])),
    Set{Int}()
)

# Where the walk is: the loop symbols in force, the output cells that reach
# it, and whether every one of them does.
mutable struct _RdEnv
    symbols::Dict{String, _RdValues}
    dom::Vector{_ISet}
    exact::Bool
end
_rd_copy(e::_RdEnv) = _RdEnv(copy(e.symbols), copy(e.dom), e.exact)

struct _RdArray
    source::Symbol                     # :state, :parameter or :observed
    extent::Vector{UnitRange{Int}}
end

mutable struct _RdWalk
    ctx::_NeedCtx
    arrays::Dict{String, _RdArray}
    tables::Dict{String, Array{Float64}}
    defines::Union{Nothing, String}     # the recurrence whose reads of itself are its own
    reads::_ReadList
    choices::Int
    depth::Int
    evaluations::Int
end

# A symbol that takes every value of `s`.
function _rd_choice(w::_RdWalk, s::_ISet)
    c = Set{Int}()
    length(s) > 1 && push!(c, w.choices += 1)
    return _RdValues(_rd_fixed(s), c)
end

# `v` restricted to `to`, narrowing `env` to the output cells it leaves;
# `nothing` when there are none.
function _rd_clip!(env::_RdEnv, v::_RdValues, to::_ISet)
    at = _rd_restrict!(env.dom, v.at, to)
    at === nothing && return nothing
    # Another axis that varies with the same choice is not narrowed.
    (v.at.kind === :every || (!isempty(v.choices) && at != v.at)) && (env.exact = false)
    return _RdValues(at, v.choices)
end

function _rd_within(a::AxisRead, whole::UnitRange{Int})
    a.kind === :every && return true
    s = a.kind === :fixed ? a.ranges : _rd_image(a.runs).ivs
    return all(r -> first(whole) <= first(r) && last(r) <= last(whole), s)
end

# Record a read of `name` at `subs`.
function _rd_record!(w::_RdWalk, name::String, subs::Vector{_RdValues}, env::_RdEnv)
    w.defines == name && return nothing
    array = get(w.arrays, name, nothing)
    array === nothing && return nothing
    env = _rd_copy(env)
    axes = AxisRead[]
    choices = Set{Int}()
    for (d, whole) in enumerate(array.extent)
        # An axis no subscript names is read whole (a partial read, or a read
        # at the wrong rank).
        v = length(subs) <= length(array.extent) && d <= length(subs) ? subs[d] :
            _rd_choice(w, _ISet(whole))
        if array.source === :parameter && !_rd_within(v.at, whole)
            # Outside its range a parameter wraps, clamps or faults, by its
            # declared policy; a state or an observed reads zero.
            env.exact = false
            push!(axes, _rd_every())
            continue
        end
        v = _rd_clip!(env, v, _ISet(whole))
        v === nothing && return nothing
        isdisjoint(choices, v.choices) || (env.exact = false)
        union!(choices, v.choices)
        push!(axes, v.at)
    end
    _rd_add!(w.reads, _Read(name, env.dom, axes, env.exact))
    return nothing
end

# A read of the whole of `name`.
function _rd_whole!(w::_RdWalk, name::String, env::_RdEnv)
    array = get(w.arrays, name, nothing)
    array === nothing && return nothing
    env = _rd_copy(env)
    env.exact &= isempty(array.extent)
    return _rd_record!(w, name, _RdValues[], env)
end

# Run `f(body, how)` in the scope of the body the reference `o` names; false
# when it cannot be read.
function _rd_enter(f, w::_RdWalk, o::OpExpr)
    w.depth >= _RD_DEPTH && return false
    st = _need_enter(w.ctx, o)
    st === nothing && return false
    body, sc, how = st
    w.depth += 1
    try
        _need_in(() -> f(body, how), w.ctx, sc)
    finally
        w.depth -= 1
    end
    return true
end

# The binding of `e` when it is an argument of the body being walked, with the
# scope it is read in; `nothing` otherwise.
_rd_arg(w::_RdWalk, e) =
    e isa VarExpr && w.ctx.scope !== nothing && _need_is_arg((e::VarExpr).name) ?
    _need_arg(w.ctx.scope, (e::VarExpr).name) : nothing

# The element subscripts of an element call (`_tpl_out_bindings`), read in the
# caller's scope.
function _rd_out_subscripts!(w::_RdWalk, o::OpExpr, env::_RdEnv)
    outs = _tpl_out_bindings(o)
    foreach(s -> _rd_expr!(w, s, env), outs)
    return _RdValues[_rd_subscript(w, s, env) for s in outs]
end

# Walk `e`, evaluated once at each output cell of `env`.
function _rd_expr!(w::_RdWalk, e::ASTExpr, env::_RdEnv)
    b = _rd_arg(w, e)
    b === nothing || return _need_in(() -> _rd_expr!(w, b[1], env), w.ctx, b[2])
    if e isa VarExpr
        haskey(env.symbols, e.name) || _rd_whole!(w, e.name, env)
        return nothing
    end
    e isa OpExpr || return nothing
    o = e::OpExpr
    if o.op == "const"
        return nothing
    elseif o.op == "index" && !isempty(o.args)
        return _rd_at!(w, o, _RdValues[], env)
    elseif _is_faq_op(o.op) && o.expr_body !== nothing
        return _rd_faq!(w, o, nothing, env)
    elseif o.op == "makearray"
        boxes = _rd_boxes(w, o)
        (boxes === nothing || isempty(boxes)) && return _rd_children!(w, o, env)
        subs = _RdValues[
            _rd_choice(w, _ISet(1:maximum(last(b[d]) for b in boxes)))
                for d in eachindex(boxes[1])
        ]
        return _rd_makearray!(w, o, subs, env)
    elseif _tpl_is_call(o)
        subs = _tpl_is_elem(o) ? _rd_out_subscripts!(w, o, env) : _RdValues[]
        ok = _rd_enter(w, o) do body, how
            how === :whole ? _rd_at!(w, body, subs, env) : _rd_expr!(w, body, env)
        end
        ok || foreach(c -> _rd_expr!(w, c, env), _read_operands(o))
        return nothing
    elseif o.op == "ifelse" && length(o.args) == 3
        _rd_expr!(w, o.args[1], env)
        arms = _rd_arms(w, o, env)
        _rd_expr!(w, o.args[2], arms)
        _rd_expr!(w, o.args[3], arms)
        return nothing
    end
    return _rd_children!(w, o, env)
end

# Every child of `o`: what any operator reads whose operands are evaluated
# here. A symbol the operator binds itself is unknown to `env`, so a subscript
# that names it reads every element.
_rd_children!(w::_RdWalk, o::OpExpr, env::_RdEnv) = foreach_child(c -> _rd_expr!(w, c, env), o)

# Both arms of an `ifelse` count as read. Where the condition reads no input,
# one arm is never the value at a given cell.
function _rd_arms(w::_RdWalk, o::OpExpr, env::_RdEnv)
    out = _rd_copy(env)
    out.exact &= _rd_reads_input(w, o.args[1], env)
    return out
end

function _rd_reads_input(w::_RdWalk, e::ASTExpr, env::_RdEnv)::Bool
    b = _rd_arg(w, e)
    b === nothing || return _need_in(() -> _rd_reads_input(w, b[1], env), w.ctx, b[2])
    e isa VarExpr && return !haskey(env.symbols, e.name) && !haskey(w.tables, e.name)
    e isa OpExpr || return false
    _tpl_is_call(e) && return true
    found = false
    foreach_child(c -> (found = found || _rd_reads_input(w, c, env)), e)
    return found
end

# The element of the array `e` at `subs`.
function _rd_at!(w::_RdWalk, e::ASTExpr, subs::Vector{_RdValues}, env::_RdEnv)
    b = _rd_arg(w, e)
    b === nothing || return _need_in(() -> _rd_at!(w, b[1], subs, env), w.ctx, b[2])
    if e isa VarExpr
        haskey(env.symbols, e.name) && return nothing
        isempty(subs) ? _rd_whole!(w, e.name, env) : _rd_record!(w, e.name, subs, env)
        return nothing
    end
    e isa OpExpr || return nothing
    o = e::OpExpr
    o.op == "const" && return nothing
    if o.op == "index" && !isempty(o.args)
        own = _RdValues[]
        for s in o.args[2:end]
            _rd_expr!(w, s, env)
            push!(own, _rd_subscript(w, s, env))
        end
        return _rd_at!(w, o.args[1], vcat(own, subs), env)
    end
    isempty(subs) && return _rd_expr!(w, o, env)
    _is_faq_op(o.op) && o.expr_body !== nothing && return _rd_faq!(w, o, subs, env)
    o.op == "makearray" && return _rd_makearray!(w, o, subs, env)
    if _tpl_is_call(o)
        _tpl_is_elem(o) && return _rd_expr!(w, o, env)
        _rd_enter((body, how) -> _rd_at!(w, body, subs, env), w, o) ||
            foreach(c -> _rd_expr!(w, c, env), _read_operands(o))
        return nothing
    end
    _is_elementwise_node(o) || return _rd_expr!(w, o, env)
    arms = o.op == "ifelse" && length(o.args) == 3 ? _rd_arms(w, o, env) : env
    for (k, a) in enumerate(o.args)
        en = k == 1 ? env : arms
        # An operand of another rank is broadcast by rules the build has
        # applied where it could: read whole.
        _rd_rank(w, a, en) == length(subs) ? _rd_at!(w, a, subs, en) : _rd_expr!(w, a, en)
    end
    return nothing
end

# The rank of `e`, or `nothing` when the walk cannot tell.
function _rd_rank(w::_RdWalk, e::ASTExpr, env::_RdEnv)::Union{Nothing, Int}
    b = _rd_arg(w, e)
    b === nothing || return _need_in(() -> _rd_rank(w, b[1], env), w.ctx, b[2])
    if e isa VarExpr
        haskey(env.symbols, e.name) && return 0
        haskey(w.tables, e.name) && return ndims(w.tables[e.name])
        a = get(w.arrays, e.name, nothing)
        return a === nothing ? 0 : length(a.extent)
    end
    e isa OpExpr || return 0
    o = e::OpExpr
    if o.op == "const"
        return _constant_array_operand(o) === nothing ? 0 : ndims(_constant_array_values(o))
    elseif o.op == "index" && !isempty(o.args)
        r = _rd_rank(w, o.args[1], env)
        return r === nothing || r < length(o.args) - 1 ? nothing : r - (length(o.args) - 1)
    elseif _is_faq_op(o.op)
        return length(something(o.output_idx, ()))
    elseif o.op == "makearray"
        return _producer_rank(o)
    elseif _tpl_is_call(o)
        _tpl_is_elem(o) && return 0
        r = nothing
        _rd_enter((body, how) -> (r = _rd_rank(w, body, env)), w, o)
        return r
    end
    _is_elementwise_node(o) || return nothing
    most = 0
    for a in o.args
        r = _rd_rank(w, a, env)
        r === nothing && return nothing
        most = max(most, r)
    end
    return most
end

# `v` with every value `x` replaced by `lo + (x - 1) * step`: the loop value at
# a position along an axis.
function _rd_coordinate(v::_RdValues, lo::Int, step::Int)
    (v.at.kind === :every || (lo == 1 && step == 1)) && return v
    step == 1 && return _rd_shifted(v, lo - 1)
    f(x) = lo + (x - 1) * step
    v.at.kind === :fixed &&
        return _RdValues(_rd_fixed(_iset_points(f(x) for r in v.at.ranges for x in r)), v.choices)
    runs = _rd_tidy([ReadRun(x, x, :element, f(x)) for x in _points(_rd_image(v.at.runs))])
    return _RdValues(_rd_runs(v.at.axis, _rd_through(v.at.runs, runs)), v.choices)
end

function _rd_shifted(v::_RdValues, k::Int)
    a = v.at
    (k == 0 || a.kind === :every) && return v
    a.kind === :fixed && return _RdValues(_rd_fixed(_ISet([r .+ k for r in a.ranges])), v.choices)
    return _RdValues(
        _rd_runs(a.axis, ReadRun[ReadRun(r.lo, r.hi, r.kind, r.at + k) for r in a.runs]), v.choices
    )
end

# A `faq`: its element at the positions `subs` (with `positions = false`, at
# the loop coordinates `subs`), or its whole value.
function _rd_faq!(w::_RdWalk, o::OpExpr, subs, env::_RdEnv; positions::Bool = true)
    rd = _ranges_dict(o)
    outs = something(o.output_idx, Any[])
    names = String[x for x in outs if x isa AbstractString]
    if subs !== nothing && length(subs) == length(outs)
        slots = outs
    elseif subs !== nothing && length(subs) == length(names)
        slots = names
    else
        subs === nothing || return _rd_faq!(w, o, nothing, env)
        slots = names
    end
    inner = _rd_copy(env)
    for (d, x) in enumerate(slots)
        x isa AbstractString || continue
        cells = haskey(rd, x) ? _range_cells(w.ctx, rd[x]) : _ISet()
        v = if isempty(cells)
            _rd_unknown()
        elseif subs === nothing
            _rd_choice(w, cells)
        else
            r = rd[x] isa IndexSetRef ? Any[1, maximum(cells)] : rd[x]
            step = length(r) == 3 ? something(_region_int(w.ctx, r[2]), 1) : 1
            lo = something(_region_int(w.ctx, r[1]), 1)
            c = _rd_clip!(inner, positions ? _rd_coordinate(subs[d], lo, step) : subs[d], cells)
            c === nothing && return nothing
            c
        end
        inner.symbols[String(x)] = v
    end
    for k in sort!(String[String(k) for k in keys(rd)])
        k in names && continue
        r = rd[k]
        cells = _range_cells(w.ctx, r)
        if isempty(cells)
            r isa AbstractVector && _is_const_int_range(r) && return nothing
            # A ragged range: its length table is read at the parent index.
            r isa AbstractVector && foreach(x -> x isa ASTExpr && _rd_expr!(w, x, inner), r)
            inner.symbols[k] = _rd_unknown()
        else
            inner.symbols[k] = _rd_choice(w, cells)
        end
    end
    if o.join !== nothing || o.join_gates !== nothing
        for c in something(o.join, ())
            ns = c isa _OverlapJoinSpec ? vcat(c.src_env, c.tgt_env) :
                String[String(n) for p in c for n in p]
            foreach(n -> _rd_whole!(w, n, inner), ns)
        end
        inner.exact = false
    end
    if o.filter !== nothing
        _rd_expr!(w, o.filter, inner)
        inner.exact = false
    end
    # (`args` is the declared operand list, which nothing evaluates.)
    o.key === nothing || _rd_expr!(w, o.key, inner)
    _rd_expr!(w, o.expr_body, inner)
    return nothing
end

# The regions of a `makearray` as boxes, or `nothing` when a bound has no
# build-time value or they differ in rank.
function _rd_boxes(w::_RdWalk, o::OpExpr)
    o.regions === nothing && return nothing
    boxes = Vector{UnitRange{Int}}[]
    for region in o.regions
        box = UnitRange{Int}[]
        for pair in region
            lo, hi = _region_int(w.ctx, pair[1]), _region_int(w.ctx, pair[2])
            (lo === nothing || hi === nothing) && return nothing
            push!(box, lo:hi)
        end
        push!(boxes, box)
    end
    all(b -> length(b) == length(boxes[1]), boxes) || return nothing
    return boxes
end

# The element of a `makearray` at `subs`: of the last region that holds it.
function _rd_makearray!(w::_RdWalk, o::OpExpr, subs::Vector{_RdValues}, env::_RdEnv)
    boxes = _rd_boxes(w, o)
    (boxes === nothing || o.values === nothing || any(b -> length(b) != length(subs), boxes)) &&
        return _rd_children!(w, o, env)
    for r in eachindex(boxes)
        any(isempty, boxes[r]) && continue
        parts = [boxes[r]]
        whole = true
        for s in (r + 1):length(boxes)
            parts = _box_subtract(parts, boxes[s])
            if length(parts) > _RD_BOXES
                parts, whole = [boxes[r]], false
                break
            end
        end
        for b in parts
            inner = _rd_copy(env)
            inner.exact &= whole
            at = _RdValues[]
            for (s, range) in zip(subs, b)
                v = _rd_clip!(inner, s, _ISet(range))
                v === nothing && break
                push!(at, v)
            end
            length(at) == length(subs) || continue
            for (n, v) in zip(something(o.output_idx, ()), at)
                n isa AbstractString && (inner.symbols[String(n)] = v)
            end
            _rd_region_value!(w, o.values[r], boxes[r], at, inner)
        end
    end
    return nothing
end

# The value of the region `own` at the positions `at` of the assembled array.
function _rd_region_value!(
        w::_RdWalk, e::ASTExpr, own::Vector{UnitRange{Int}}, at::Vector{_RdValues}, env::_RdEnv
    )
    b = _rd_arg(w, e)
    b === nothing || return _need_in(() -> _rd_region_value!(w, b[1], own, at, env), w.ctx, b[2])
    if e isa OpExpr
        o = e::OpExpr
        if _tpl_is_call(o) && !_tpl_is_elem(o)
            _rd_enter((body, how) -> _rd_region_value!(w, body, own, at, env), w, o) && return nothing
        elseif _is_faq_op(o.op) && _is_array_producer(o)
            rank = _producer_rank(o)
            axes = _region_value_axes(rank, length(own), d -> length(own[d]) == 1)
            length(axes) == rank || return _rd_expr!(w, o, env)
            return _rd_faq!(
                w, o, _RdValues[_rd_shifted(at[d], 1 - first(own[d])) for d in axes], env
            )
        elseif _is_elementwise_node(o)
            arms = o.op == "ifelse" && length(o.args) == 3 ? _rd_arms(w, o, env) : env
            for (k, a) in enumerate(o.args)
                _rd_region_value!(w, a, own, at, k == 1 ? env : arms)
            end
            return nothing
        end
    end
    _rd_rank(w, e, env) == length(own) && all(r -> first(r) == 1, own) &&
        return _rd_at!(w, e, at, env)
    return _rd_expr!(w, e, env)
end

# ---- subscripts ----

# The values the subscript `s` takes.
function _rd_subscript(w::_RdWalk, s::ASTExpr, env::_RdEnv)
    g = _need_ground(w.ctx, s)
    names = Set{String}()
    _rd_names!(names, w, g, env) || return _rd_unknown()
    bound = [(n, env.symbols[n]) for n in sort!(collect(names))]
    choices = union(Set{Int}(), (v.choices for (_, v) in bound)...)
    any(((_, v),) -> v.at.kind === :every, bound) && return _rd_unknown()
    idx = Dict{String, Int}()
    if isempty(bound)
        x = _rd_value(w, g, idx)
        return x === nothing ? _rd_unknown() : _RdValues(_rd_fixed(_ISet(x:x)), choices)
    end
    # The one symbol whose values are walked: the one that follows an output
    # index, else the longest.
    follow = findall(((_, v),) -> v.at.kind === :runs, bound)
    length(follow) > 1 && return _rd_unknown()
    main = isempty(follow) ?
        argmax(k -> sum(length, bound[k][2].at.ranges), eachindex(bound)) : only(follow)
    others = [
        (n, collect(Iterators.take(Iterators.flatten(v.at.ranges), _RD_COMBINATIONS + 1)))
            for (k, (n, v)) in enumerate(bound) if k != main
    ]
    prod(length(v) for (_, v) in others; init = 1) > _RD_COMBINATIONS && return _rd_unknown()
    name, values = bound[main]
    over = values.at.kind === :fixed ? _ISet(values.at.ranges) : _rd_image(values.at.runs)
    runs = ReadRun[]
    for combo in Iterators.product((v for (_, v) in others)...)
        for (k, (n, _)) in enumerate(others)
            idx[n] = combo[k]
        end
        for x in _points(over)
            idx[name] = x
            y = _rd_value(w, g, idx)
            y === nothing && return _rd_unknown()
            r = isempty(runs) ? nothing : runs[end]
            if r !== nothing && r.hi + 1 == x && r.kind === :offset && r.at == y - x
                runs[end] = ReadRun(r.lo, x, :offset, r.at)
            elseif r !== nothing && r.hi + 1 == x && r.kind === :element && r.at == y
                runs[end] = ReadRun(r.lo, x, :element, y)
            elseif r !== nothing && r.lo == r.hi && r.hi + 1 == x && first(_rd_image(r)) == y
                runs[end] = ReadRun(r.lo, x, :element, y)
            else
                push!(runs, ReadRun(x, x, :offset, y - x))
            end
        end
    end
    runs = _rd_tidy(runs)
    at = values.at.kind === :runs ? _rd_runs(values.at.axis, _rd_through(values.at.runs, runs)) :
        _rd_fixed(_rd_image(runs))
    return _RdValues(at, choices)
end

# The loop symbols the grounded subscript `e` names; false when it also reads
# something that is not known when the program is built.
function _rd_names!(out::Set{String}, w::_RdWalk, e::ASTExpr, env::_RdEnv)::Bool
    if e isa VarExpr
        haskey(env.symbols, e.name) || return false
        push!(out, e.name)
        return true
    end
    e isa OpExpr || return true
    o = e::OpExpr
    o.op == "const" && return true
    if o.op == "index"
        isempty(o.args) && return false
        t = o.args[1]
        known = t isa VarExpr ? haskey(w.tables, t.name) : _constant_array_operand(t) !== nothing
        return known && all(a -> _rd_names!(out, w, a, env), o.args[2:end])
    end
    return haskey(_SUBSCRIPT_OPS, o.op) && all(a -> _rd_names!(out, w, a, env), o.args)
end

# The value of the grounded subscript `e` with its symbols at `idx`, by the
# integer arithmetic every subscript evaluator shares (`nothing` where it has
# none: a value outside the integers has no `Int`, a zero divisor no quotient).
function _rd_value(w::_RdWalk, e::ASTExpr, idx::Dict{String, Int})::Union{Int, Nothing}
    w.evaluations += 1
    try
        return _const_int_or_nothing(e, idx, w.tables)
    catch err
        (err isa InexactError || err isa DivideError) || rethrow()
        return nothing
    end
end

# ---- the program ----

mutable struct _ReadsSpec <: _RangeSpec
    shapes::Dict{String, Vector{String}}
    extents::Dict{String, Vector{UnitRange{Int}}}   # every state's global box
    writes::Set{String}
    flat::FlattenedSystem
    memo::Union{Nothing, _ProgramMemo}
end
_range_memo(spec::_ReadsSpec) = spec.memo

# What the walk of one program needs beside its context, and its answers so
# far: each observed's reads of states and parameters.
struct _RdReport
    ctx::_NeedCtx
    arrays::Dict{String, _RdArray}
    tables::Dict{String, Array{Float64}}
    defs::Dict{String, ASTExpr}
    done::Dict{String, Vector{_Read}}
    open::Set{String}
    evaluations::Base.RefValue{Int}
end

_rd_walk(rp::_RdReport, defines = nothing) =
    _RdWalk(rp.ctx, rp.arrays, rp.tables, defines, _ReadList(), 0, 0, 0)

# The reads `w` recorded, each of an observed replaced by its definition's.
function _rd_resolve!(rp::_RdReport, w::_RdWalk)
    rp.evaluations[] += w.evaluations
    out = _ReadList()
    for r in _rd_reads(w.reads)
        if rp.arrays[r.variable].source !== :observed
            _rd_add!(out, r)
            continue
        end
        for inner in _rd_observed!(rp, r.variable)
            c = _rd_compose(r, inner)
            c === nothing || _rd_add!(out, c)
        end
    end
    return _rd_reads(out)
end

# The reads of the observed `name`, per element of it.
function _rd_observed!(rp::_RdReport, name::String)
    haskey(rp.done, name) && return rp.done[name]
    extent = rp.arrays[name].extent
    dom = _ISet[_ISet(r) for r in extent]
    if name in rp.open || !haskey(rp.defs, name)
        # A definition that reads itself other than as a recurrence, or none
        # the program holds: anything may be read.
        return _Read[
            _Read(n, copy(dom), AxisRead[_rd_every() for _ in rp.arrays[n].extent], false)
                for n in sort!(collect(keys(rp.arrays))) if rp.arrays[n].source !== :observed
        ]
    end
    push!(rp.open, name)
    def = rp.defs[name]
    w = _rd_walk(rp, name)
    env = _RdEnv(Dict{String, _RdValues}(), dom, true)
    subs = _RdValues[_rd_identity(d, s) for (d, s) in enumerate(dom)]
    if def isa OpExpr && _is_faq_op(def.op) && def.expr_body !== nothing &&
            recurrence_self_reference_kind(name, def; templates = rp.ctx.tt) === :indexed
        # An element is computed from the elements before it, so it depends on
        # what they read: along the axis it runs, on every index; along
        # another, on every index too unless each of its reads of itself stays
        # at its own index there.
        for d in eachindex(subs)
            _rd_stays(name, def, d) || (subs[d] = _rd_unknown())
        end
        env.exact = false
    end
    if isempty(subs)
        _rd_expr!(w, def, env)
    elseif _rd_rank(w, def, env) == length(subs)
        _rd_at!(w, def, subs, env)
    else
        _rd_expr!(w, def, env)
    end
    reads = _rd_resolve!(rp, w)
    delete!(rp.open, name)
    return rp.done[name] = reads
end

# Whether the recurrence `name` runs along another axis than `d` and each of
# its reads of itself has the bare output index of axis `d` as subscript `d`.
function _rd_stays(name::String, def::OpExpr, d::Int)
    idx = _output_idx_strings(def)
    # A body may be handed the array under another name.
    _any_subexpr_once(_tpl_is_call, def) && return false
    axis = try
        first(_recurrence_axis(name, def, idx))
    catch err
        err isa TreeWalkError || rethrow()
        return false
    end
    axis == d && return false
    reads = Vector{ASTExpr}[]
    _collect_self_read_args!(reads, def, name)
    return all(a -> d <= length(a) && a[d] isa VarExpr && (a[d]::VarExpr).name == idx[d], reads)
end

# How the analysis leaves the build: as `halo` does (`_HaloDone`), with the
# report on its context's spec.
struct _ReadsDone <: Exception
    lists::Vector{Pair{String, _ReadList}}
    report::_RdReport
end

function _range_restrict_parts(
        spec::_ReadsSpec, model, cls, parts, index_sets,
        const_arrays, param_arrays, const_registry
    )
    none = Dict{String, UnitRange{Int}}()
    axes = _AxisModel(
        Dict{String, Tuple{String, Bool}}(), Dict{String, Int}(),
        Dict{String, Union{Nothing, Int}}()
    )
    ctx = _need_context(
        _TileSpec(:halo, axes, none, none, spec.shapes, spec.writes, nothing, spec.memo),
        model, cls, parts, index_sets, const_arrays, param_arrays
    )
    # A scalar parameter's value is no constant of the program, though this
    # build has one.
    empty!(ctx.params)
    rp = _rd_report(spec, ctx, model, cls, parts, index_sets)
    lists = Pair{String, _ReadList}[]
    for eq in parts.equations
        v = _d_target(eq.lhs)
        (v === nothing || !(v in spec.writes)) && continue
        k = findfirst(p -> first(p) == v, lists)
        k === nothing && (push!(lists, v => _ReadList()); k = lastindex(lists))
        foreach(r -> _rd_add!(last(lists[k]), r), _rd_equation!(rp, eq, v))
    end
    throw(_ReadsDone(lists, rp))
end

function _rd_report(spec::_ReadsSpec, ctx::_NeedCtx, model, cls, parts, index_sets)
    arrays = Dict{String, _RdArray}(n => _RdArray(:state, e) for (n, e) in spec.extents)
    extent(shape) = _declared_shape_extents(shape, index_sets, parts.derived_extents)
    for (name, v) in spec.flat.parameters
        _is_array_shape(v.shape) || continue
        dims = extent(v.shape)
        dims === nothing || (arrays[name] = _RdArray(:parameter, UnitRange{Int}[1:n for n in dims]))
    end
    # The observeds: those of the equation stream, and those the build holds
    # apart from it because their values do not change within a call.
    defs = merge(
        Dict{String, ASTExpr}(cls.geom_defs), Dict{String, ASTExpr}(parts.discrete_defs),
        ctx.scalar_defs, ctx.obs_defs
    )
    tables = Dict{String, Array{Float64}}()
    for eq in spec.flat.equations
        eq.lhs isa VarExpr || continue
        n = (eq.lhs::VarExpr).name
        haskey(cls.const_obs_arrays, n) || continue
        if _constant_operand(eq.rhs) === nothing
            get!(defs, n, eq.rhs)
        else
            tables[n] = cls.const_obs_arrays[n]
            delete!(defs, n)
        end
    end
    for n in keys(defs)
        haskey(arrays, n) && continue
        dims = get(ctx.extents, n, nothing)
        v = get(model.variables, n, nothing)
        (dims === nothing || any(x -> x === nothing || iszero(x), dims)) && v !== nothing && _is_array_shape(v.shape) &&
            (dims = something(extent(v.shape), dims, Int[]))
        arrays[n] = _RdArray(:observed, UnitRange{Int}[1:something(x, 0) for x in something(dims, Int[])])
    end
    return _RdReport(
        ctx, arrays, tables, defs, Dict{String, Vector{_Read}}(), Set{String}(), Ref(0)
    )
end

# The reads of the `D` equation `eq` of state `v`.
function _rd_equation!(rp::_RdReport, eq::Equation, v::String)
    w = _rd_walk(rp)
    extent = rp.arrays[v].extent
    env = _RdEnv(Dict{String, _RdValues}(), _ISet[_ISet(r) for r in extent], true)
    lhs = eq.lhs::OpExpr
    inner = _is_faq_op(lhs.op) ? (lhs.expr_body::OpExpr).args[1] : lhs.args[1]
    args = inner isa OpExpr && inner.op == "index" ? inner.args[2:end] : ASTExpr[]
    outs = _is_faq_op(lhs.op) ? _output_idx_strings(lhs) : String[]
    rd = _is_faq_op(lhs.op) ? _ranges_dict(lhs) : Dict{String, Any}()
    for x in outs
        cells = haskey(rd, x) ? _range_cells(w.ctx, rd[x]) : _ISet()
        env.symbols[x] = isempty(cells) ? _rd_unknown() : _rd_choice(w, cells)
    end
    for (axis, a) in enumerate(args)
        at = _rd_subscript(w, a, env).at
        at.kind === :fixed || continue
        env.dom[axis] = _rd_meet(env.dom[axis], _ISet(at.ranges))
        a isa VarExpr && (env.symbols[a.name] = _rd_identity(axis, _ISet(at.ranges)))
    end
    # A symbol that is no bare subscript of the left-hand side stands for all
    # its values.
    env.exact = all(x -> any(a -> a isa VarExpr && a.name == x, args), outs)
    rhs = eq.rhs
    if rhs isa OpExpr && _is_faq_op(rhs.op) && rhs.expr_body !== nothing && !isempty(outs) &&
            length(_output_idx_strings(rhs)) == length(outs)
        # The bare right-hand side runs at the left-hand loop coordinates.
        _rd_faq!(w, rhs, _RdValues[env.symbols[x] for x in outs], env; positions = false)
    elseif isempty(args) && !isempty(extent) && _rd_rank(w, rhs, env) == length(extent)
        _rd_at!(w, rhs, _RdValues[_rd_identity(d, _ISet(r)) for (d, r) in enumerate(extent)], env)
    else
        _rd_expr!(w, rhs, env)
    end
    return _rd_resolve!(rp, w)
end

"""
    element_reads(op::RhsProgram) -> ElementReads

Which elements of each state and of each array parameter an element of the
right-hand side reads (API_SPEC §5.8, "Element reads"), as rules in the
output's own indices. Never refuses a rule: a subscript that is not resolved
when the program is built reads every element of its axis. The cost is that of
evaluating each subscript along one axis, whatever the number of cells.
[`reads_at_cells`](@ref) lists the elements a set of cells reads.

Raises `compiler_unavailable` unless the program was built with `compiler =
:native`.
"""
function element_reads(op::RhsProgram)
    _require_native(op, "element_reads")
    L = tile_layout(op)
    blocks = vcat(L.u, L.aux)
    spec = _ReadsSpec(
        _array_shapes(op), Dict{String, Vector{UnitRange{Int}}}(b.name => b.storage for b in blocks),
        Set(op.writes), op.flat, op.memo
    )
    done = try
        _relower(op, spec)
        error("element_reads: the build did not reach the range seam")
    catch err
        err isa _ReadsDone || rethrow()
        err
    end
    arrays = done.report.arrays
    sets = Dict{String, Vector{String}}(b.name => b.sets for b in L.u)
    reads = ElementRead[]
    extents = Dict{String, Vector{UnitRange{Int}}}()
    for (output, list) in done.lists, r in _rd_reads(list)
        a = arrays[r.variable]
        extents[r.variable] = a.extent
        push!(
            reads, ElementRead(
                output, [s.ivs for s in r.dom], r.variable, a.source, r.axes, r.exact
            )
        )
    end
    return ElementReads(
        reads, done.report.evaluations[], sets,
        Dict{String, Vector{UnitRange{Int}}}(o => arrays[o].extent for (o, _) in done.lists), extents
    )
end

"""
    reads_at_cells(r::ElementReads, sets, cells) -> Dict{String, CellElements}

The elements the outputs at `cells` read, per state and array parameter.
`cells` holds one 1-based index per set of `sets` and per cell (`length(sets)`
rows), as [`lanes`](@ref) programs take them. An output lies on a cell when its
index along each set of `sets` it carries is the cell's; one that lacks a set,
or has one element along it, lies on every cell. An output that carries a set
twice is matched on its first axis over it.
"""
function reads_at_cells(r::ElementReads, sets, cells::AbstractMatrix{<:Integer})
    size(cells, 1) == length(sets) || throw(
        ArgumentError("`cells` has $(size(cells, 1)) rows for $(length(sets)) index sets")
    )
    found = Dict{String, Union{Nothing, Set{Int}}}()
    exact = Dict{String, Bool}()
    for e in r.reads
        own = r.output_sets[e.output]
        extent = r.output_extents[e.output]
        on = map(sets) do s
            d = findfirst(==(String(s)), own)
            d === nothing || length(extent[d]) == 1 ? 0 : d
        end
        followed = [_rd_followers(e.axes, d) for d in eachindex(e.cells)]
        seen = Set{Vector{Int}}()
        for c in axes(cells, 2)
            pin = zeros(Int, length(e.cells))        # 0: every index of the axis
            for (k, d) in enumerate(on)
                d == 0 || (pin[d] = Int(cells[k, c]))
            end
            any(d -> pin[d] != 0 && !_rd_holds(e.cells[d], pin[d]), eachindex(pin)) && continue
            for d in eachindex(pin)
                followed[d] == 0 && (pin[d] = 0)
            end
            pin in seen && continue
            push!(seen, copy(pin))
            _rd_collect!(found, exact, r, e, pin, 1)
        end
        isempty(sets) && isempty(seen) && _rd_collect!(found, exact, r, e, zeros(Int, length(e.cells)), 1)
    end
    return Dict{String, CellElements}(
        n => CellElements(at === nothing ? nothing : sort!(collect(at)), exact[n])
            for (n, at) in found
    )
end

# Add what `e` reads at the output indices `pin` fixes. An unfixed output axis
# that two axes of the variable follow is fixed index by index, so that they
# stay together.
function _rd_collect!(found, exact, r::ElementReads, e::ElementRead, pin::Vector{Int}, from::Int)
    for d in from:length(pin)
        if pin[d] == 0 && _rd_followers(e.axes, d) > 1
            for s in e.cells[d], x in s
                pin[d] = x
                _rd_collect!(found, exact, r, e, pin, d + 1)
            end
            pin[d] = 0
            return nothing
        end
    end
    extent = r.extents[e.variable]
    spans = map(e.axes, extent, e.indexes) do a, whole, ends
        a.kind === :every && return _ISet(whole)
        a.kind === :fixed && return _ISet(a.ranges)
        x = pin[a.axis]
        x == 0 && return _rd_image(a.runs)
        hits = UnitRange{Int}[]
        _rd_intersecting(a.runs, ends, x:x) do q
            g = q.kind === :offset ? x + q.at : q.at
            push!(hits, g:g)
        end
        return _rd_union(hits)
    end
    any(isempty, spans) && return nothing
    exact[e.variable] = get(exact, e.variable, true) && e.exact
    haskey(found, e.variable) || (found[e.variable] = Set{Int}())
    if !isempty(extent) && all(((s, w),) -> s == _ISet(w), zip(spans, extent))
        found[e.variable] = nothing
    end
    at = found[e.variable]
    at === nothing && return nothing
    offsets = [1]
    stride = 1
    for (s, w) in zip(spans, extent)
        offsets = [o + (g - first(w)) * stride for g in _points(s) for o in offsets]
        stride *= length(w)
    end
    union!(at, offsets)
    return nothing
end
