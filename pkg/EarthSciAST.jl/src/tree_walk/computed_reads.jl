# tree_walk/computed_reads.jl — a gather of a computed array past its extent
# (esm-spec §4.3.3).
#
# `index(E, s…)` of a computed array `E` (an elementwise expression, a shape
# operator, a `faq`, an array-valued template reference) reads 0 at a position
# outside `E`. Every route of the build reads such a gather by pushing it onto
# what `E` is made of, and there the operands' own boundary rules would answer:
# a constant array raises, wraps or clamps, a state gives 0 for its own term
# only, a loop symbol is any number. So the rule is decided here, once, before
# any route sees the read: a position the build proves inside `E` leaves the
# node as it is, and any other is read as
#
#     ifelse(s >= 0.5, ifelse(s < n + 0.5, index(E, …, s, …), 0), 0)
#
# (a subscript rounds to the nearest integer, §4.3.3), whose untaken branch
# never reads. It is the form the Rust and Python tapes evaluate.
#
# A field refreshed during the run, and an observed kept in a buffer the run
# refreshes, read 0 outside their extent as well (§4.3.3, CONFORMANCE_SPEC
# §5.5.5), and take the same form.
#
# Left alone: a `makearray`, whose region selection already reads 0 where no
# region holds the position; a constant array, a parameter fixed for the run, a
# state or any other observed read by its name, which have rules of their own.
# Of these only an observed read where every position is outside it is decided
# here, as 0: a tile makes the elements of an observed it does not own from the
# observed's definition (range/tile.jl).
#
# The rule is applied to the model's expressions at the build entry, to
# template bodies when they are prepared (frames.jl `_tpl_close`), and where an
# array expression bound to a template's parameter is read by the body
# (call.jl). A guarded read is proved inside by its own guard, so applying it
# twice changes nothing.

# What is known where an expression stands: the integers each loop symbol
# takes, the range it runs over, and the bounds `lo <= e < hi` that the
# enclosing conditions put on other expressions. Scopes are immutable once used as memo keys.
mutable struct _ReadScope
    const cells::Dict{String, UnitRange{Int}}
    const ranges::Dict{String, Any}
    const bounds::Vector{Tuple{ASTExpr, Float64, Float64}}
    # In a template body, the names the arguments of each parameter mention.
    const mentions::Dict{String, Set{String}}
end
Base.isequal(a::_ReadScope, b::_ReadScope) =
    a.mentions === b.mentions && isequal(a.cells, b.cells) && isequal(a.ranges, b.ranges) && isequal(a.bounds, b.bounds)
Base.hash(s::_ReadScope, h::UInt) = hash((objectid(s.mentions), s.cells, s.ranges, s.bounds), h)

_ReadScope(mentions = Dict{String, Set{String}}()) =
    _ReadScope(Dict{String, UnitRange{Int}}(), Dict{String, Any}(), Tuple{ASTExpr, Float64, Float64}[], mentions)
_sub_scope(s::_ReadScope) = _ReadScope(copy(s.cells), copy(s.ranges), copy(s.bounds), s.mentions)

# One application of the rule. `axes()` gives what fixes the axes of an
# elementwise expression or shape operator (`_AxisScope`), or `nothing` where
# names have no declarations in reach (a template body). `table(name)` gives
# the values of an integer table known at build, or `nothing`. `named` holds
# the axes of the names read by this rule: a template's parameters that stand
# for array expressions, and fields refreshed during the run. `observed` holds
# the extents of the array observeds.
struct _ReadGuards
    tt::Union{Nothing, _TplTable}
    index_sets::AbstractDict
    vi_extents::AbstractDict
    axes::Any
    table::Any
    named::Dict{String, Vector{Any}}
    observed::Dict{String, Vector{Int}}
    extrema::Dict{String, Any}
    holds::IdDict{OpExpr, Bool}
    memo::Dict{_ReadScope, IdDict{OpExpr, ASTExpr}}
end
_ReadGuards(
    tt, index_sets, vi_extents; axes = () -> nothing, table = _ -> nothing,
    named = Dict{String, Vector{Any}}(), observed = Dict{String, Vector{Int}}()
) = _ReadGuards(
    tt, something(index_sets, Dict{String, IndexSet}()), something(vi_extents, _EMPTY_DERIVED_EXTENTS),
    axes, table, named, observed, Dict{String, Any}(), IdDict{OpExpr, Bool}(),
    Dict{_ReadScope, IdDict{OpExpr, ASTExpr}}()
)
# For a template body, or an expansion of one.
_ReadGuards(tt::_TplTable; kw...) = _ReadGuards(
    tt, get(tt.root_memos, :index_sets, nothing), get(tt.root_memos, :vi_extents, nothing); kw...
)

# Whether `base` is a computed array the rule reads through an extent.
function _is_computed_base(g::_ReadGuards, base)
    base isa VarExpr && return haskey(g.named, base.name)
    base isa OpExpr || return false
    (base.op == "makearray" || base.op == "index" || base.op == "const") && return false
    return _constant_array_operand(g.tt, base) === nothing
end

function _holds_computed_read(g::_ReadGuards, e::ASTExpr)
    e isa OpExpr || return false
    got = get(g.holds, e, nothing)
    got === nothing || return got
    b = e.op == "index" && length(e.args) >= 2 ? e.args[1] : nothing
    r = b !== nothing && (_is_computed_base(g, b) || b isa VarExpr && haskey(g.observed, b.name))
    r || foreach_child(c -> (r = r || _holds_computed_read(g, c)), e)
    return g.holds[e] = r
end

# ---- Extents ------------------------------------------------------------------------

_bound_int(x) = x isa Integer ? Int(x) : x isa IntExpr ? Int(x.value) :
    x isa NumExpr && isinteger(x.value) ? Int(x.value) : nothing

# The indices of the range `r` (an index set or `[lo, hi]`, `[lo, step, hi]`)
# as integers, or `nothing`.
function _range_ints(g::_ReadGuards, r)
    if r isa IndexSetRef
        isempty(r.of) || return nothing
        n = _set_size(g, String(r.from))
        return n === nothing ? nothing : 1:1:n
    end
    (r isa AbstractVector && length(r) in (2, 3)) || return nothing
    b = map(_bound_int, r)
    any(isnothing, b) && return nothing
    length(b) == 3 && b[2] == 0 && return nothing
    return length(b) == 2 ? (b[1]:1:b[2]) : (b[1]:b[2]:b[3])
end

function _set_size(g::_ReadGuards, name::String)
    set = get(g.index_sets, name, nothing)
    set isa IndexSet || return nothing
    set.kind == "derived" && return set.from_faq === nothing ? nothing : get(g.vi_extents, set.from_faq, nothing)
    ext = _declared_shape_extents((name,), g.index_sets, _EMPTY_DERIVED_EXTENTS)
    return ext === nothing ? nothing : only(ext)
end

# The upper bound a position in an axis over the range `r` stays below: the
# number of its indices and a half, or that as an expression for a range whose
# bounds are one. `nothing` for a range without a number of indices here (a
# ragged one, a set not yet sized).
function _axis_limit(g::_ReadGuards, r)
    n = r isa Int ? r : (ints = _range_ints(g, r); ints === nothing ? nothing : length(ints))
    n === nothing || return n + 0.5
    (r isa AbstractVector && length(r) == 2 && all(x -> x isa Integer || x isa ASTExpr, r)) || return nothing
    lo = _bound_int(r[1])
    hi = _faq_bound(r[2])
    lo === nothing || return OpExpr("+", ASTExpr[hi, NumExpr(1.5 - lo)])
    return OpExpr("+", ASTExpr[OpExpr("-", ASTExpr[hi, _faq_bound(r[1])]), NumExpr(1.5)])
end

# One entry per axis of the computed array `base`, its range or its extent, or
# `nothing` where the axes are not known.
function _computed_axes(g::_ReadGuards, base::ASTExpr)
    base isa VarExpr && return g.named[base.name]
    o = base::OpExpr
    if _tpl_is_call(o)
        (g.tt === nothing || _tpl_is_elem(o)) && return nothing
        info = _tpl_call_info(g.tt, o.name)
        (info === nothing || isempty(info.outs)) && return nothing
        body = _tpl_def(g.tt, o.name).closed.body::OpExpr
        b = _tpl_sentinel_map(o)
        return _output_ranges(_map_child_ranges(x -> substitute(x, b), _ranges_dict(body)), info.outs)
    end
    _is_faq_op(o.op) && return _output_ranges(_ranges_dict(o), something(o.output_idx, ()))
    w = g.axes()
    w === nothing && return nothing
    # `broadcast(fn = F, …)` has the axes of `F(…)` (esm-spec §4.3.4).
    ax = _operand_axes(w, _tpl_lower_broadcast(o, IdDict{OpExpr, ASTExpr}()))
    ax === nothing && return nothing
    return Any[(x = _axis_extent(w, a); x isa Int ? x : nothing) for a in ax]
end
# A literal output position is an axis of one element.
_output_ranges(ranges, outs) = Any[x isa AbstractString ? get(ranges, String(x), nothing) : 1 for x in outs]::Vector{Any}

# ---- What the build proves ------------------------------------------------------------

# The integers a subscript takes, `(lo, hi)`, or `nothing` (lanes.jl
# `_lane_subscript_bounds`). An integer table is read as its extrema.
function _subscript_ints(g::_ReadGuards, s::_ReadScope, e::ASTExpr)
    if e isa OpExpr
        foreach_subexpr_once(e) do x
            (x isa OpExpr && x.op == "index" && !isempty(x.args) && x.args[1] isa VarExpr) || return
            n = (x.args[1]::VarExpr).name
            haskey(g.extrema, n) && return
            a = g.table(n)
            if a isa AbstractArray{<:Real} && !isempty(a)
                g.extrema[n] = collect(Float64, _dynamic(extrema, a))
            else
                g.extrema[n] = nothing
            end
        end
    end
    return _lane_subscript_bounds(e, s.cells, _NO_INTS, g.extrema)
end
const _NO_INTS = Dict{String, Int}()

# The least and greatest value of a subscript, or `nothing`. A loop with a
# step is numbered by a quotient, which need not be an integer by its form.
function _subscript_span(g::_ReadGuards, s::_ReadScope, e::ASTExpr)::Union{Nothing, Tuple{Float64, Float64}}
    b = _subscript_ints(g, s, e)
    b === nothing || return Float64.(b)
    (e isa OpExpr && e.op in ("+", "-", "*", "/") && !isempty(e.args)) || return nothing
    spans = Tuple{Float64, Float64}[]
    for a in e.args
        b = _subscript_span(g, s, a)
        b === nothing && return nothing
        push!(spans, b)
    end
    length(spans) == 1 && return e.op == "-" ? (-spans[1][2], -spans[1][1]) : spans[1]
    e.op == "/" && any(b -> b[1] <= 0 <= b[2], @view spans[2:end]) && return nothing
    return foldl(spans) do (a, b), (c, d)
        e.op == "+" && return (a + c, b + d)
        e.op == "-" && return (a - d, b - c)
        return e.op == "*" ? extrema((a * c, a * d, b * c, b * d)) : extrema((a / c, a / d, b / c, b / d))
    end
end

_same_range(a, b) = a isa IndexSetRef && b isa IndexSetRef ? isempty(a.of) && _plain_eq(a, b) :
    a isa AbstractVector && b isa AbstractVector && length(a) == length(b) == 2 && _bound_int(a[1]) === 1 &&
    all(((x, y),) -> _expr_equal(_faq_bound(x), _faq_bound(y)), zip(a, b))

# Whether the subscript `e` is at least 0.5, and whether it is below `limit`
# on an axis over the range `r`, as far as the build can tell.
function _proved_inside(g::_ReadGuards, s::_ReadScope, e::ASTExpr, r, limit)
    e isa VarExpr && haskey(s.ranges, e.name) && _same_range(s.ranges[e.name], r) && return (true, true)
    lo = hi = false
    b = _subscript_span(g, s, e)
    if b !== nothing
        lo = b[1] >= 0.5
        hi = limit isa Float64 && b[2] < limit
    end
    for (x, l, h) in s.bounds
        (x === e || _expr_equal(x, e)) || continue
        lo |= l >= 0.5
        hi |= limit isa Float64 && h <= limit
    end
    return (lo, hi)
end

# Table extrema bound successful reads only. Folding discards every
# subscript, so require integer bounds independent of any table lookup.
_foldable_subscripts(s, subs) = all(e -> _lane_subscript_bounds(e, s.cells, _NO_INTS, _NO_INTS) !== nothing, subs)

# Whether some subscript of `read` is outside `dims` wherever it is read.
_all_outside(g, s, read, ::Nothing) = false
function _all_outside(g::_ReadGuards, s::_ReadScope, read::OpExpr, dims::Vector{Int})
    length(dims) == length(read.args) - 1 || return false
    _foldable_subscripts(s, @view read.args[2:end]) || return false
    return any(eachindex(dims)) do d
        _outside(_subscript_span(g, s, read.args[d + 1]), dims[d] + 0.5)
    end
end
# Whether every value of a subscript is below 0.5 or not below `limit`.
_outside(::Nothing, limit) = false
_outside(b, limit) = b[1] <= b[2] && (b[2] < 0.5 || b[1] >= limit)

const _FLIPPED = Dict("<" => ">", "<=" => ">=", ">" => "<", ">=" => "<=", "==" => "==")
const _NEGATED = Dict("<" => ">=", "<=" => ">", ">" => "<=", ">=" => "<")

# `s` where the condition `c` holds, or where it does not.
function _under_condition(g::_ReadGuards, s::_ReadScope, c, holds::Bool)
    out = _sub_scope(s)
    _narrow!(g, out, c, holds)
    return isequal(out, s) ? s : out
end
function _narrow!(g::_ReadGuards, s::_ReadScope, c, holds::Bool)
    c isa OpExpr || return
    if c.op == (holds ? "and" : "or")
        foreach(a -> _narrow!(g, s, a, holds), c.args)
        return
    end
    c.op == "not" && length(c.args) == 1 && return _narrow!(g, s, c.args[1], !holds)
    haskey(_FLIPPED, c.op) && length(c.args) == 2 || return
    a, b = c.args
    op = holds ? c.op : get(_NEGATED, c.op, nothing)
    op === nothing && return
    _narrow_side!(g, s, a, op, b, holds)
    _narrow_side!(g, s, b, _FLIPPED[op], a, holds)
    return
end
function _narrow_side!(g::_ReadGuards, s::_ReadScope, e::ASTExpr, op::String, other::ASTExpr, holds::Bool)
    (e isa NumExpr || e isa IntExpr) && return
    b = if other isa NumExpr
        (other.value, other.value)
    else
        r = _subscript_span(g, s, other)
        r === nothing && return
        r
    end
    any(isnan, b) && return
    lo = op in (">", ">=", "==") ? (op == ">" ? nextfloat(b[1]) : b[1]) : -Inf
    hi = op in ("<", "<=", "==") ? (op == "<" ? b[2] : nextfloat(b[2])) : Inf
    if e isa VarExpr && haskey(s.cells, e.name)
        r = s.cells[e.name]
        first_ = lo > first(r) ? (lo > last(r) ? last(r) + 1 : ceil(Int, lo)) : first(r)
        last_ = hi <= last(r) ? (hi <= first(r) ? first(r) - 1 : ceil(Int, hi) - 1) : last(r)
        s.cells[e.name] = first_:max(last_, first_ - 1)
    elseif holds
        # A comparison that fails says nothing about a NaN.
        (e, lo, hi) in s.bounds || push!(s.bounds, (e, lo, hi))
    end
    return
end

# `s` inside `e`, which binds the symbols of `e.ranges`.
function _bind_ranges(g::_ReadGuards, s::_ReadScope, e::OpExpr)
    names = _bound_symbols(e)
    isempty(names) && return s
    out = _sub_scope(s)
    _forget!(out, names)
    for (k, r) in _ranges_dict(e)
        n = String(k)
        out.ranges[n] = r
        ints = _range_ints(g, r)
        ints === nothing || isempty(ints) || (out.cells[n] = minimum(ints):maximum(ints))
    end
    return out
end
function _forget!(s::_ReadScope, names)
    for n in names
        delete!(s.cells, n)
        delete!(s.ranges, n)
    end
    # An argument that mentions a name is another value where the body binds it
    # (`_tpl_capture_names`).
    if !isempty(s.mentions)
        names = copy(names)
        for (p, m) in s.mentions
            isdisjoint(m, names) || (delete!(s.cells, p); push!(names, p))
        end
    end
    filter!(((e, _, _),) -> isdisjoint(names, free_variables(e)), s.bounds)
    return s
end

# ---- The rewrite ------------------------------------------------------------------------

"""
    _guard_computed_reads(g::_ReadGuards, e, s = _ReadScope()) -> ASTExpr

`e` with every full gather of a computed array that the build does not prove
inside the array's extent reading 0 outside it (see the file header). Nodes
without one are kept as they are, and what is shared stays shared.
"""
function _guard_computed_reads(g::_ReadGuards, e::ASTExpr, s::_ReadScope = _ReadScope())::ASTExpr
    (e isa OpExpr && _holds_computed_read(g, e)) || return e
    memo = get!(() -> IdDict{OpExpr, ASTExpr}(), g.memo, s)
    got = get(memo, e, nothing)
    got === nothing || return got
    return memo[e] = _guard_node(g, e, s)
end

function _guard_node(g::_ReadGuards, e::OpExpr, s::_ReadScope)
    if e.op == "ifelse" && length(e.args) == 3
        c, a, b = e.args
        args = ASTExpr[
            _guard_computed_reads(g, c, s), _guard_computed_reads(g, a, _under_condition(g, s, c, true)),
            _guard_computed_reads(g, b, _under_condition(g, s, c, false)),
        ]
        return all(((x, y),) -> x === y, zip(args, e.args)) ? e : reconstruct(e; args = args)
    elseif _tpl_is_call(e)
        return _guard_bindings(g, e, s)
    end
    inner = _bind_ranges(g, s, e)
    term = e.filter === nothing ? inner : _under_condition(g, inner, e.filter, true)
    r = map_children(c -> _guard_computed_reads(g, c, c === e.expr_body && c !== e.filter ? term : inner), e)
    (r.op == "index" && length(r.args) >= 2) || return r
    base = e.args[1]
    _is_computed_base(g, base) && return _guard_read(g, r, base, s)
    base isa VarExpr && _all_outside(g, s, r, get(g.observed, base.name, nothing)) && return NumExpr(0.0)
    return r
end

# A binding is read inside the body, where a name the body binds is the
# body's.
function _guard_bindings(g::_ReadGuards, e::OpExpr, s::_ReadScope)
    b = e.bindings
    b === nothing && return e
    nb = nothing
    for (k, v) in b
        _holds_computed_read(g, v) || continue
        at = s
        if g.tt !== nothing && !startswith(k, _TPL_OUT) && !startswith(k, _TPL_LANE)
            names = _tpl_capture_names(g.tt, e.name, _tpl_binding_sentinel(k))
            (isempty(s.mentions) && isdisjoint(names, keys(s.ranges))) || (at = _forget!(_sub_scope(s), names))
        end
        r = _guard_computed_reads(g, v, at)
        r === v && continue
        nb === nothing && (nb = Dict{String, ASTExpr}(b))
        nb[k] = r
    end
    return nb === nothing ? e : reconstruct(e; bindings = nb)
end

function _guard_read(g::_ReadGuards, read::OpExpr, base::ASTExpr, s::_ReadScope)
    axes = _computed_axes(g, base)
    subs = @view read.args[2:end]
    (axes === nothing || length(axes) != length(subs)) && return read
    out::ASTExpr = read
    for d in length(subs):-1:1
        axes[d] === nothing && continue
        limit = _axis_limit(g, axes[d])
        limit === nothing && continue
        if limit isa Float64 && _outside(_subscript_span(g, s, subs[d]), limit) &&
                _foldable_subscripts(s, subs)
            _count!(:computed_reads_guarded)
            return NumExpr(0.0)
        end
        lo, hi = _proved_inside(g, s, subs[d], axes[d], limit)
        hi || (out = _where(OpExpr("<", ASTExpr[subs[d], limit isa Float64 ? NumExpr(limit) : limit]), out))
        lo || (out = _where(OpExpr(">=", ASTExpr[subs[d], NumExpr(0.5)]), out))
    end
    out === read || _count!(:computed_reads_guarded)
    return out
end
_where(cond::OpExpr, e::ASTExpr) = OpExpr("ifelse", ASTExpr[cond, e, NumExpr(0.0)])

# ---- Template bodies ---------------------------------------------------------------------

# A part of a template (call.jl `_tpl_skel`) stands inside loops of the header
# `h` it was cut from: the ranges of the loops around each part of `name`.
function _record_part_loops!(tt::_TplTable, name::AbstractString, h::ASTExpr)
    loops = _tpl_memo(tt, nothing, :part_loops, () -> Dict{String, Vector{OpExpr}}())
    function walk(e, around::Vector{OpExpr})
        if e isa VarExpr && startswith(e.name, _TPL_LEAF)
            k = parse(Int, e.name[(ncodeunits(_TPL_LEAF) + 1):end])
            loops[_tpl_part_name(name, k)] = around
        elseif e isa OpExpr
            inner = _is_faq_op(e.op) ? [around; e] : around
            foreach_child(c -> walk(c, inner), e)
        end
        return
    end
    walk(h, OpExpr[])
    return
end

# The scope the body of the template `name` stands in: the loops around it, if it
# is a part, and the integers its parameters take.
function _body_scope(tt::_TplTable, name::String)
    s = _ReadScope()
    sites = get(tt.root_memos, :call_sites, nothing)
    if sites !== nothing
        given = _tpl_memo(tt, nothing, :argument_ints, () -> _argument_ints(tt, sites))
        s = _argument_scope(given, String(first(eachsplit(name, _TPL_PART))))
    end
    g = _ReadGuards(tt)
    for e in get(get(tt.root_memos, :part_loops, Dict{String, Vector{OpExpr}}()), name, OpExpr[])
        s = _bind_ranges(g, s, e)
    end
    return s
end

# ---- What the call sites pass ------------------------------------------------------------

# A body reads its parameters as names, so what the build proves of a subscript
# in them it proves from the arguments: the integers `(lo, hi)` a parameter takes
# over every call the model makes, `nothing` where one call's argument is not
# known, and the names its arguments mention. The model's calls are recorded before
# any is prepared and once more after the arrays in the bodies of `faq`s are read at the
# cell (`_read_reference_arrays!`), and read only if a body holds a read this file decides.
struct _Arguments
    ints::Dict{String, Union{Nothing, Tuple{Int, Int}}}
    mentions::Dict{String, Set{String}}
end
_Arguments() = _Arguments(Dict{String, Union{Nothing, Tuple{Int, Int}}}(), Dict{String, Set{String}}())

function _record_call_sites!(tt::_TplTable, model::Model)
    sites = Tuple{ASTExpr, Any}[]
    foreach_expression(model) do e, path, _
        startswith(path, r"/(initialization_)?equations/\d+/rhs$") || push!(sites, (e, nothing))
    end
    for eq in Iterators.flatten((model.equations, model.initialization_equations))
        push!(sites, (eq.rhs, eq.lhs))
    end
    tt.root_memos[:call_sites] = sites
    delete!(tt.root_memos, :argument_ints)
    return
end

function _argument_scope(given::Dict{String, _Arguments}, name::String)
    haskey(given, name) || return _ReadScope()
    s = _ReadScope(given[name].mentions)
    for (p, b) in given[name].ints
        b === nothing || (s.cells[p] = b[1]:b[2])
    end
    return s
end

function _argument_ints(tt::_TplTable, sites::Vector{Tuple{ASTExpr, Any}})
    g = _ReadGuards(tt)
    bodies = Dict{String, ASTExpr}()
    order = String[]                        # a body after every body it calls
    callee(e) = _tpl_is_call(e) && e.name isa AbstractString && tt.reg !== nothing && haskey(tt.reg, e.name) ?
        String(e.name) : nothing
    function reach(e)
        foreach_subexpr_once(e) do x
            n = callee(x)
            (n === nothing || haskey(bodies, n)) && return
            decl = _TemplateDecl(tt.reg[n])
            body = expression_from_json(
                _substitute(decl.body, Dict{String, Any}(p => _TPL_ARG * p for p in decl.params))
            )
            bodies[n] = body
            reach(body)
            push!(order, n)
        end
        return
    end
    foreach(((e, _),) -> reach(e), sites)
    given = Dict{String, _Arguments}()
    isempty(order) && return given
    # Closing a template would re-enter argument inference. Collect possible
    # captures from the raw bodies, including calls they forward arguments to.
    captures = Dict{String, Set{String}}()
    for n in order
        names = captures[n] = Set{String}()
        foreach_subexpr_once(bodies[n]) do x
            x isa OpExpr || return
            union!(names, _bound_symbols(x))
            child = callee(x)
            child === nothing || union!(names, captures[child])
        end
    end
    calls = IdDict{OpExpr, Bool}()
    holds(e) = e isa OpExpr && get!(() -> _tpl_is_call(e) || any(holds, child_exprs(e)), calls, e)
    seen = Dict{_ReadScope, IdDict{OpExpr, Nothing}}()
    function visit(e, s::_ReadScope)
        holds(e) || return
        here = get!(() -> IdDict{OpExpr, Nothing}(), seen, s)
        haskey(here, e) && return
        here[e] = nothing
        n = callee(e)
        if n !== nothing && e.bindings !== nothing
            args = get!(_Arguments, given, n)
            for (k, v) in e.bindings
                p = _TPL_ARG * k
                b = _subscript_ints(g, s, v)
                was = get(args.ints, p, b)
                args.ints[p] = b === nothing || was === nothing ? nothing : (min(b[1], was[1]), max(b[2], was[2]))
                m = get!(() -> Set{String}(), args.mentions, p)
                for x in free_variables(v)
                    push!(m, x)
                    union!(m, get(s.mentions, x, ()))
                end
            end
            names = captures[n]
            isempty(names) || (s = _forget!(_sub_scope(s), names))
        end
        _each_in_scope(visit, g, e, s)
        return
    end
    foreach(((e, lhs),) -> visit(e, lhs isa OpExpr ? _bind_ranges(g, _ReadScope(), lhs) : _ReadScope()), sites)
    for n in Iterators.reverse(order)       # each body once every call of it is counted
        visit(bodies[n], _argument_scope(given, n))
    end
    return given
end

# `f(child, scope)` for each child of `e`, which stands in `s`.
function _each_in_scope(f, g::_ReadGuards, e::OpExpr, s::_ReadScope)
    if e.op == "ifelse" && length(e.args) == 3
        c, a, b = e.args
        f(c, s)
        f(a, _under_condition(g, s, c, true))
        f(b, _under_condition(g, s, c, false))
        return
    end
    inner = _bind_ranges(g, s, e)
    term = e.filter === nothing ? inner : _under_condition(g, inner, e.filter, true)
    foreach_child(c -> f(c, c === e.expr_body && c !== e.filter ? term : inner), e)
    return
end

# ---- Models ----------------------------------------------------------------------------

# `eq` with its right-hand side read in the scope of the loops its left-hand
# side binds.
function _guard_equation(g::_ReadGuards, eq::Equation)
    _holds_computed_read(g, eq.rhs) || return eq
    s = eq.lhs isa OpExpr ? _bind_ranges(g, _ReadScope(), eq.lhs) : _ReadScope()
    rhs = _guard_computed_reads(g, eq.rhs, s)
    return rhs === eq.rhs ? eq : Equation(eq.lhs, rhs; _comment = eq._comment)
end

"""
    _guard_model_reads(model, index_sets, vi_extents; tt, sizes, table) -> Model

[`_guard_computed_reads`](@ref) over the right-hand side of every equation of
`model`, each in the scope of the loops its left-hand side binds. `model`
itself when nothing needs it. `sizes(model)` gives the extents of the arrays
that declare no shape, `table(name)` the values of a parameter the build
knows, and `named` the axes of the fields the run refreshes.
"""
function _guard_model_reads(
        model::Model, index_sets, vi_extents; tt = nothing,
        sizes = _ -> Dict{String, Vector{Int}}(), table = _ -> nothing,
        named = Dict{String, Vector{Any}}()
    )
    scope = Ref{Union{Nothing, _AxisScope}}(nothing)
    function axes()
        scope[] === nothing || return scope[]
        defs = Dict{String, ASTExpr}(eq.lhs.name => eq.rhs for eq in model.equations if eq.lhs isa VarExpr)
        derived = Dict{String, Int}(
            String(k) => Int(vi_extents[x.from_faq]) for (k, x) in index_sets
                if x.kind == "derived" && x.from_faq !== nothing && haskey(vi_extents, x.from_faq)
        )
        return scope[] = _AxisScope(model, defs; index_sets, derived_extents = derived, sizes = sizes(model))
    end
    observed = Dict{String, Vector{Int}}()
    for eq in model.equations
        eq.lhs isa VarExpr || continue
        # (A variable defined by a `const` is a const array, §4.3.3; so may be
        # one defined by a bare name.)
        _index_target_kind(eq.rhs) in (_IT_CONST_ARRAY, _IT_NAME) && continue
        v = get(model.variables, eq.lhs.name, nothing)
        (v === nothing || !_is_array_shape(v.shape)) && continue
        dims = _declared_shape_extents(v.shape, index_sets, _EMPTY_DERIVED_EXTENTS)
        # (A recurrence's read of itself below its base is an error, §4.3.1.1.)
        dims === nothing || eq.lhs.name in _referenced_var_names(eq.rhs) || (observed[eq.lhs.name] = collect(Int, dims))
    end
    g = _ReadGuards(tt, index_sets, vi_extents; axes, table, named, observed)
    function guarded(eqs)
        out = eqs
        for (i, eq) in enumerate(eqs)
            r = _guard_equation(g, eq)
            r === eq && continue
            out === eqs && (out = copy(eqs))
            out[i] = r
        end
        return out
    end
    eqs = guarded(model.equations)
    ini = guarded(model.initialization_equations)
    eqs === model.equations && ini === model.initialization_equations && return model
    return reconstruct(model; equations = eqs, initialization_equations = ini)
end

# The same for the observeds the run keeps in buffers (`defs`, their resolved
# `faq`s), in the `equations` that read them and in `defs`.
function _guard_cache_reads(equations, defs::Dict{String, ASTExpr}, tt, index_sets, extents)
    named = Dict{String, Vector{Any}}(
        n => _output_ranges(_ranges_dict(d), something(d.output_idx, ()))
            for (n, d) in defs if d isa OpExpr && _is_faq_op(d.op)
    )
    tt === nothing || union!(get!(() -> Set{String}(), tt.root_memos, :refreshed)::Set{String}, keys(named))
    g = _ReadGuards(tt, index_sets, extents; named)
    eqs = Equation[_guard_equation(g, eq) for eq in equations]
    return eqs, Dict{String, ASTExpr}(n => _guard_computed_reads(g, d) for (n, d) in defs)
end

# The same over one expression evaluated against arrays given by name
# (`evaluate_cellwise`).
function _guard_field_reads(e::ASTExpr, arrays::AbstractDict)
    function axes()
        sizes = Dict{String, Vector{Int}}(
            String(n) => collect(Int, size(a)) for (n, a) in arrays if a isa AbstractArray
        )
        return _AxisScope(
            Model(OrderedDict{String, ModelVariable}(), Equation[]), Dict{String, ASTExpr}(); sizes
        )
    end
    return _guard_computed_reads(_ReadGuards(_build_templates(), nothing, nothing; axes), e)
end
