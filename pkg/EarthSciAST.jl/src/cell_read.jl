# ============================================================================
# Reading an array expression at one cell of a grid (esm-spec §4.3.4)
# ============================================================================
#
# The pointwise lift, shape promotion and the elementwise template lift each
# rewrite a whole-array expression into the body of a `faq` that computes one
# cell. They share what this file holds: the per-cell gather of a variable by
# index-set name, the walk that reads an expression's operands at the cell, the
# `faq` that wraps the result, and the rule that names its loop symbols.

# Reads the template references the lifts meet through the flattened system's
# merged registry, each template analysed once (elementwise_refs.jl); cellwise
# variants the lift needs are added to that registry. Nothing is expanded.
struct _ElementwiseContext
    registry::Any
    bodies::Dict{String, Any}          # template => (params, typed body) or nothing
    roles::Dict{String, Any}           # template => _EwRoles (elementwise_refs.jl)
    names::Dict{String, Set{String}}   # template => the names its expansion reads, less params
    reads::Dict{String, Any}           # template => what its body reads (_ew_body_reads)
    anonymous::Dict{Tuple{String, Bool}, Union{Nothing, OpExpr}}   # (template, argument) => _ew_body_anonymous
    axes::Dict{Tuple{String, Bool}, Vector{Vector{String}}}   # (template, unread) => _computed_axes! of its body
    cellwise::Dict{Tuple{String, Vector{String}, Bool}, Any}   # (template, split, at) => (variant, map)
end

_ElementwiseContext(registry) = _ElementwiseContext(
    registry, Dict{String, Any}(), Dict{String, Any}(), Dict{String, Set{String}}(),
    Dict{String, Any}(), Dict{Tuple{String, Bool}, Union{Nothing, OpExpr}}(),
    Dict{Tuple{String, Bool}, Vector{Vector{String}}}(),
    Dict{Tuple{String, Vector{String}, Bool}, Any}()
)

# Op-class memberships for the array rewrites, derived from the registry flags
# (src/op_registry.jl); memberships are pinned literal-for-literal by
# test/op_registry_test.jl.
#
# Nodes that PRODUCE an array (subject to `output_idx` emptiness for the
# reductions — see `_is_array_producer`).
const _ARRAY_PRODUCER_OPS = _ops_with(:array_producer)
# Nodes that carry their own indexing (the array producers plus an `index`
# gather): the leaf-indexing rewrites never descend into them.
const _SELF_INDEXED_OPS = _ops_with(:self_indexed)

# True iff `expr` is an array-PRODUCING node: a `makearray`, or an `faq` with a
# non-empty `output_idx` (a scalar reduction has an empty `output_idx` and
# produces a scalar).
function _is_array_producer(expr::ASTExpr)::Bool
    expr isa OpExpr || return false
    expr.op == "makearray" && return true
    expr.op in _ARRAY_PRODUCER_OPS || return false
    expr.output_idx === nothing && return false
    return any(s -> s isa AbstractString, expr.output_idx)
end

# The rank of the array an array producer yields: a `makearray`'s region rank
# (0 with no region), a `faq`'s count of string output indices.
_producer_rank(v::OpExpr) = v.op == "makearray" ?
    ((v.regions === nothing || isempty(v.regions)) ? 0 : length(v.regions[1])) :
    count(s -> s isa AbstractString, something(v.output_idx, ()))

# The axes of an `n`-axis `makearray` region at which a region value of rank
# `rank` is indexed: every axis when the ranks agree, else the region's
# non-singleton axes (`singleton(d)`: axis `d` spans one cell), since a face or
# strip region pins the others to one line (esm-spec §9.6.8). The caller checks
# that the count matches `rank`.
_region_value_axes(rank::Int, n::Int, singleton) =
    rank == n ? collect(1:n) : Int[d for d in 1:n if !singleton(d)]

# Why a region value of rank `rank` does not fit an `n`-axis region whose
# `_region_value_axes` are `axes` (esm-spec §4.3.2). One message for the
# evaluators and the lift over horizontal axes (§4.7), which apply one rule.
_region_value_misfit(rank::Int, n::Int, axes) =
    "makearray region value produces a rank-$(rank) array but the region has " *
    "$(length(axes)) non-singleton axis/axes of $(n) total (esm-spec §4.3.2: a value " *
    "covers the region's axes in order at its rank, or its non-singleton axes in order)"

"""
    _AxisAlign(axes, var_shapes)

The index sets of a per-cell rewrite's result, positionally parallel to the
rewrite's loop symbols, and every variable's declared index sets. An operand
whose index sets are a subset of `axes` is gathered at the loop over each of
ITS OWN index sets, so a `[lat]` operand in a `[lon, lat, lev]` result
replicates along `lon` and `lev`, and a `[lat, lon]` operand in a `[lon, lat]`
result transposes rather than being read positionally (esm-spec §4.3.4).
"""
struct _AxisAlign
    axes::Vector{String}
    var_shapes::Dict{String, Vector{String}}
end

# An alignment is usable only when its index sets are positionally parallel to
# `loops` and distinct: a result that names one index set on two axes (`[x, x]`,
# a square operator field) has no single loop per name, so such a rewrite reads
# positionally.
function _usable_align(
        align::Union{Nothing, _AxisAlign}, loops::Vector{String}
    )::Union{Nothing, _AxisAlign}
    align === nothing && return nothing
    length(align.axes) == length(loops) || return nothing
    allunique(align.axes) || return nothing
    return align
end

# `index(node, loops…)`: `node`'s element at the current cell, positionally.
_index_wrap(node::ASTExpr, loops::Vector{String})::OpExpr =
    OpExpr("index", ASTExpr[node, (VarExpr(l) for l in loops)...])

"""
    _gather_by_name(v, shape, axes, loops) -> OpExpr or Tuple{Symbol, String}

The operand `v` (a variable declared over the index sets `shape`, or an array
producer whose output indices range over them), read at the current cell of a
grid whose loop `loops[d]` runs over the index set `axes[d]`: each of its index
sets is read at the loop over it (esm-spec §4.3.4). A shape equal to the
grid's is the positional gather.

When there is no such read, returns why, with the index set at fault:
`(:foreign, s)` for the first index set of `shape` the grid does not run over;
otherwise `(:repeated, s)` for the first that `shape` names twice, or
`(:grid_repeated, s)` for the first the grid runs over on two axes. Each caller
decides what a refusal means in its position.
"""
function _gather_by_name(
        v::ASTExpr, shape::Vector{String}, axes::Vector{String}, loops::Vector{String}
    )
    shape == axes && return _index_wrap(v, loops)
    for s in shape
        s in axes || return (:foreign, s)
    end
    subs = Vector{ASTExpr}(undef, length(shape) + 1)
    subs[1] = v
    for (d, s) in enumerate(shape)
        s in view(shape, 1:(d - 1)) && return (:repeated, s)
        count(isequal(s), axes) == 1 || return (:grid_repeated, s)
        subs[d + 1] = VarExpr(loops[findfirst(isequal(s), axes)])
    end
    return OpExpr("index", subs)
end

# Promotion's reading of an array variable leaf at the cell: by name under a
# usable alignment, positionally for a variable with no declared shape, a shape
# equal to the result's, or a shape that repeats an index set (there is then no
# single loop per name). An index set the result is not shaped over is
# `E_TREEWALK_ARRAY_SHAPE_MISMATCH`, the build-time twin of `validate()`'s
# `array_shape_mismatch`, unless `on_foreign` handles it.
function _index_wrap_var(
        v::VarExpr, loops::Vector{String}, align::Union{Nothing, _AxisAlign};
        on_foreign = _throw_array_shape_mismatch
    )::OpExpr
    align === nothing && return _index_wrap(v, loops)
    vs = get(align.var_shapes, v.name, nothing)
    (vs === nothing || isempty(vs) || !allunique(vs)) && return _index_wrap(v, loops)
    r = _gather_by_name(v, vs, align.axes, loops)
    r isa OpExpr && return r
    return on_foreign(v, vs, align.axes, last(r))
end

# The index sets a `faq` with output indices names, one per output index in
# `output_idx` order, or `nothing` when any output index ranges over anything
# but `{"from": X}` (an inline interval, an anonymous axis).
function _producer_index_sets(e::OpExpr)::Union{Nothing, Vector{String}}
    (_is_faq_op(e.op) && e.output_idx !== nothing && e.ranges !== nothing) || return nothing
    axes = String[]
    for sym in e.output_idx
        spec = sym isa AbstractString ? get(e.ranges, String(sym), nothing) : nothing
        spec isa IndexSetRef || return nothing
        push!(axes, spec.from)
    end
    return axes
end

# An array producer read at the cell. A `faq` whose output indices range over
# index sets is placed by those names under a usable alignment, like a variable
# declared over them (esm-spec §4.3.4): `k * faq_i(q[i])` over `lat` in a
# `[lat, lon]` result reads its element at the `lat` loop and replicates along
# `lon`, and one naming an index set the result lacks is
# `E_TREEWALK_ARRAY_SHAPE_MISMATCH`, as for a declared variable. Any other
# producer, or one naming an index set twice, is gathered whole, positionally.
function _index_wrap_producer(
        e::OpExpr, loops::Vector{String}, align::Union{Nothing, _AxisAlign}
    )::OpExpr
    align === nothing && return _index_wrap(e, loops)
    sets = _producer_index_sets(e)
    (sets === nothing || isempty(sets) || !allunique(sets)) && return _index_wrap(e, loops)
    r = _gather_by_name(e, sets, align.axes, loops)
    r isa OpExpr && return r
    throw(
        TreeWalkError(
            "E_TREEWALK_ARRAY_SHAPE_MISMATCH",
            "A `faq` operand of an array-level expression ranges over index " *
                "set '$(last(r))' (index sets $(sets)), which the result shape " *
                "$(align.axes) is not shaped over (esm-spec §4.3.4)"
        )
    )
end

_operand_name(v::VarExpr) = "'$(v.name)'"
_operand_name(v::OpExpr) = "(a `$(v.op)`)"

_array_shape_mismatch_text(v::ASTExpr, shape, axes, s) =
    "Operand $(_operand_name(v)) of an array-level expression is declared over " *
    "index set '$(s)' (shape $(shape)), which the result shape " *
    "$(axes) is not shaped over (esm-spec §4.3.4)"

_throw_array_shape_mismatch(v::ASTExpr, shape, axes, s) = throw(
    TreeWalkError("E_TREEWALK_ARRAY_SHAPE_MISMATCH", _array_shape_mismatch_text(v, shape, axes, s))
)

"""
    _read_at_cell(leaf, node, expr; elementwise = true, inner = _is_elementwise_node) -> ASTExpr

The walk every per-cell rewrite of a whole-array expression shares. A variable
reference goes through `leaf(v, elementwise)`. An `OpExpr` goes through
`node(e, elementwise)` first: a result other than `nothing` replaces it (an array producer
wrapped whole, a self-indexed node kept, a refusal thrown). Otherwise its
`args`, and only its `args`, are rewritten, each in element-wise position when
`inner(e)` says the node is element-wise over them, and the node is rebuilt
around them.

Each distinct `OpExpr` is rewritten once per position, by node identity: the
rewrite of a shared subtree depends on whether it sits in element-wise
position, and nothing else, so a structurally-shared input rewrites to a
shared output rather than an exponentially large tree.
"""
function _read_at_cell(
        leaf::L, node::N, expr::ASTExpr;
        elementwise::Bool = true, inner::I = _is_elementwise_node
    ) where {L, N, I}
    memo = (IdDict{OpExpr, ASTExpr}(), IdDict{OpExpr, ASTExpr}())
    return _read_at_cell(leaf, node, inner, expr, elementwise, memo)
end

function _read_at_cell(leaf::L, node::N, inner::I, expr::ASTExpr, elementwise::Bool, memo) where {L, N, I}
    expr isa VarExpr && return leaf(expr, elementwise)::ASTExpr
    expr isa OpExpr || return expr
    tbl = elementwise ? memo[1] : memo[2]
    hit = get(tbl, expr, nothing)
    hit === nothing || return hit
    result = node(expr, elementwise)
    if result === nothing
        child = inner(expr)
        result = reconstruct(
            expr; args = ASTExpr[
                _read_at_cell(leaf, node, inner, a, child, memo) for a in expr.args
            ]
        )
    end
    tbl[expr] = result
    return result
end

"""
    _wrap_bare_array_refs(expr, arrayvars, loops; wrap_node, stop_node, align = nothing) -> ASTExpr

`expr` read at the cell `loops` names: a reference to a variable in
`arrayvars` becomes its gather ([`_index_wrap_var`](@ref)), by index-set name
in element-wise position under a usable `align` and positionally elsewhere; an
`OpExpr` for which `wrap_node` holds is gathered whole
([`_index_wrap_producer`](@ref): by the index sets it names in element-wise
position under a usable `align`, else positionally; checked before
`stop_node`); one for which `stop_node` holds is kept as it is.
"""
function _wrap_bare_array_refs(
        expr::ASTExpr, arrayvars::Set{String}, loops::Vector{String};
        wrap_node, stop_node, align::Union{Nothing, _AxisAlign} = nothing
    )::ASTExpr
    align = _usable_align(align, loops)
    leaf(v, elementwise) = v.name in arrayvars ?
        _index_wrap_var(v, loops, elementwise ? align : nothing) : v
    node(e, elementwise) = wrap_node(e) ?
        _index_wrap_producer(e, loops, elementwise ? align : nothing) :
        stop_node(e) ? e : nothing
    # Without an alignment no position reads by name, so every node is read in
    # the one position.
    inner = align === nothing ? Returns(false) : _is_elementwise_node
    return _read_at_cell(leaf, node, expr; elementwise = align !== nothing, inner = inner)
end

# Replace each reference to an ARRAY variable in `arrayvars` with its gather at
# the cell, wrap each array-producing node (`makearray`, a `faq` with output
# indices) whole, and keep each node that carries its own indexing: the
# whole-array broadcast of esm-spec §9.6.8, where `rhs = -c * D(u, x)`
# multiplies the `makearray` a discretization lowered `D(u, x)` to elementwise.
# `align` makes the variable gathers name-based (esm-spec §4.3.4).
_index_array_leaves(
    expr::ASTExpr, arrayvars::Set{String}, loops::Vector{String};
    align::Union{Nothing, _AxisAlign} = nothing
)::ASTExpr = _wrap_bare_array_refs(
    expr, arrayvars, loops;
    wrap_node = _is_array_producer, stop_node = e -> e.op in _SELF_INDEXED_OPS,
    align = align
)

# The per-cell `faq` over `loops` whose body is `body`: the wrapper of every
# lift.
_cell_faq(body::ASTExpr, loops::Vector{String}, ranges::Dict{String, Any})::OpExpr =
    OpExpr("faq", ASTExpr[]; output_idx = Any[l for l in loops], ranges = ranges, expr_body = body)

# Ranges `{"from": axes[d]}` for each loop.
_cell_ranges(loops::Vector{String}, axes::Vector{String}) =
    Dict{String, Any}(loops[d] => IndexSetRef(axes[d]) for d in eachindex(axes))

# ---- Array `faq`s in a `faq`'s body -----------------------------------------------
# A `faq`'s `expr` and `filter` are evaluated once per index tuple (esm-spec
# §4.3.1). An array `faq` (one with output indices) standing in an elementwise
# position there — an operand of the elementwise operators §4.3.4's alignment
# rule descends through — is a whole array the body combines with its other
# operands cell by cell, so each cell reads its element at that cell, never a
# reduction of the whole array: `faq(k, prefix + g[k])` is `prefix[k] + g[k]`.
# A producer over the same output box reads those symbols. Otherwise a named
# producer aligns with the enclosing output indices by set name. A contracted
# index only prevents alignment if it makes one of the producer's axes
# ambiguous. Anonymous operands broadcast positionally in an output-only box.
# The same rules apply to authored producers and views of template references.

_is_array_faq(e::OpExpr) = _is_faq_op(e.op) && _is_array_producer(e)

# Compare an inline range with a declared dense range before the build resolves
# index-set references. Keep the set identity when both ranges name a set.
function _cell_static_range(spec, index_sets, derived_extents)
    if spec isa AbstractVector
        return _is_const_int_range(spec) ? _expand_int_range(spec) : nothing
    end
    (spec isa IndexSetRef && isempty(spec.of)) || return nothing
    set = get(index_sets, spec.from, nothing)
    set isa IndexSet || return nothing
    n = if set.kind == "interval"
        set.size
    elseif set.kind == "categorical"
        set.members === nothing ? nothing : length(set.members)
    elseif set.kind == "derived"
        get(derived_extents, set.from_faq, nothing)
    else
        nothing
    end
    return n === nothing ? nothing : (1:Int(n))
end

function _same_cell_range(a, b, index_sets, derived_extents)
    if a isa IndexSetRef && b isa IndexSetRef
        return a.from == b.from && a.of == b.of
    elseif !(a isa IndexSetRef || b isa IndexSetRef)
        return isequal(a, b)
    end
    ar = _cell_static_range(a, index_sets, derived_extents)
    return ar !== nothing && ar == _cell_static_range(b, index_sets, derived_extents)
end

# The whole index sets on the enclosing output axes, in loop order.
function _cell_faq_align(f::OpExpr, loops::Vector{String})::Union{Nothing, _AxisAlign}
    (f.join === nothing && f.join_gates === nothing && f.distinct !== true) || return nothing
    f.ranges === nothing && return nothing
    axes = String[]
    for l in loops
        spec = get(f.ranges, l, nothing)
        (spec isa IndexSetRef && isempty(spec.of)) || return nothing
        push!(axes, spec.from)
    end
    return _AxisAlign(axes, Dict{String, Vector{String}}())
end

# Literal output slots have extent one and bind no symbol.
function _cell_faq_shape(f::OpExpr, index_sets, derived_extents)
    f.ranges === nothing && return nothing
    extents = Int[]
    for slot in f.output_idx
        if slot isa AbstractString
            r = _cell_static_range(get(f.ranges, String(slot), nothing), index_sets, derived_extents)
            r === nothing && return nothing
            push!(extents, length(r))
        else
            push!(extents, 1)
        end
    end
    return extents
end

function _positional_producer_at_cell(f::OpExpr, p::OpExpr, index_sets, derived_extents)
    (f.join === nothing && f.join_gates === nothing && f.distinct !== true) || return nothing
    f.ranges === nothing && return nothing
    all(k -> k in f.output_idx, keys(f.ranges)) || return nothing
    shape = if p.op == "makearray"
        p.regions === nothing && return nothing
        _makearray_extents(p)
    else
        _cell_faq_shape(p, index_sets, derived_extents)
    end
    shape === nothing && return nothing
    target = _cell_faq_shape(f, index_sets, derived_extents)
    subs = ASTExpr[p]
    for (d, n) in enumerate(shape)
        if n == 1
            push!(subs, IntExpr(1))
            continue
        end
        slot = get(f.output_idx, d, 1)
        if !(slot isa AbstractString) || (target !== nothing && n != target[d])
            throw(
                TreeWalkError(
                    "E_TREEWALK_BROADCAST_SHAPE",
                    "A `$(p.op)` operand with extents $shape cannot broadcast to the " *
                        "enclosing faq on axis $d (esm-spec §4.3.4)"
                )
            )
        end
        push!(subs, _faq_position(f.ranges, String(slot), VarExpr(slot)))
    end
    return OpExpr("index", subs)
end

# An array with no index sets of its own, or a `faq` over some.
_is_array_node(e::ASTExpr) = e isa OpExpr && (
    _is_array_producer(e) || e.op in _SHAPE_REMAP_OPS ||
        (e.op == "const" && _assembled_extents(e) !== nothing)
)

# The static extents of an array node, or `nothing`. `operands` gives the axes of a
# variable (`_operand_shapes`).
function _array_node_extents(e::OpExpr, operands, index_sets, derived_extents)
    _is_array_faq(e) && return _cell_faq_shape(e, index_sets, derived_extents)
    if e.op in ("transpose", "concat")
        known = _operand_extents(e, operands, index_sets, derived_extents, IdDict{OpExpr, Union{Nothing, _KnownExtents}}())
        return known === nothing ? nothing : known.extents
    end
    e.op == "reshape" || return _assembled_extents(e)
    e.shape === nothing && return nothing
    extents = Any[
        n isa Integer ? Int(n) : _cell_static_range(IndexSetRef(String(n)), index_sets, derived_extents)
            for n in e.shape
    ]
    return any(isnothing, extents) ? nothing : Int[n isa Int ? n : length(n) for n in extents]
end

# The extents of an operand, and the index sets its axes name, if any.
const _KnownExtents = @NamedTuple{extents::Vector{Int}, sets::Vector{String}}

# The extents of `e`, an operand of a `transpose` or `concat` (esm-spec §4.3.5) or one
# itself, `nothing` where they are not known here or do not fit together. A shared node
# is read once.
function _operand_extents(e::ASTExpr, operands, index_sets, derived_extents, memo)::Union{Nothing, _KnownExtents}
    known(extents, sets = String[]) = extents === nothing ? nothing : _KnownExtents((extents, sets))
    function over(sets)
        ranges = [_cell_static_range(IndexSetRef(String(s)), index_sets, derived_extents) for s in sets]
        return any(isnothing, ranges) ? nothing : known(Int[length(r) for r in ranges], String.(sets))
    end
    if e isa VarExpr
        sets = operands(e.name)
        return sets === nothing ? nothing : over(sets)
    end
    e isa OpExpr || return known(Int[])
    return get!(memo, e) do
        if _is_faq_op(e.op)
            _is_array_faq(e) || return known(Int[])
            sets = _producer_index_sets(e)
            return sets === nothing ? known(_cell_faq_shape(e, index_sets, derived_extents)) : over(sets)
        end
        e.op == "const" && !(e.value isa AbstractArray) && return known(Int[])
        combines = e.op in ("transpose", "concat") || _is_elementwise_node(e)
        (combines || e.op == "index") || return known(_array_node_extents(e, operands, index_sets, derived_extents))
        isempty(e.args) && return nothing
        read = combines ? e.args : view(e.args, 1:1)
        args = _KnownExtents[]
        for a in read
            extents = _operand_extents(a, operands, index_sets, derived_extents, memo)
            extents === nothing && return nothing
            push!(args, extents)
        end
        e.op == "index" && return known(args[1].extents[length(e.args):end])
        if e.op == "transpose"
            return length(args) == 1 ?
                known(args[1].extents[_transpose_perm(e, length(args[1].extents)) .+ 1]) : nothing
        end
        e.op == "concat" && return known(_concat_extents([a.extents for a in args], something(e.axis, 0) + 1))
        # By position (esm-spec §4.3.4 rule 2); operands over different index sets align
        # by name, which is not read here.
        named = unique(a.sets for a in args if !isempty(a.sets))
        length(named) > 1 && return nothing
        out = ones(Int, maximum(a -> length(a.extents), args))
        for a in args, (d, n) in enumerate(a.extents)
            out[d] == 1 ? (out[d] = n) : n == 1 || n == out[d] || return nothing
        end
        return known(out, isempty(named) ? String[] : only(named))
    end
end

# The extents of arrays joined along `axis`, a scalar being one element long.
function _concat_extents(parts, axis::Int)
    parts = [isempty(p) ? [1] : copy(p) for p in parts]
    out = copy(first(parts))
    checkbounds(Bool, out, axis) || return nothing
    out[axis] = 0
    for part in parts
        length(part) == length(out) || return nothing
        n, part[axis] = part[axis], out[axis]
        part == out || return nothing
        out[axis] += n
    end
    return out
end

# `e` with each array it combines elementwise (reached from `e` through elementwise
# operators only) replaced by `read` of it; every other node is kept whole.
function _map_elementwise_arrays(read, e::ASTExpr, memo::IdDict{OpExpr, ASTExpr} = IdDict{OpExpr, ASTExpr}())
    e isa OpExpr || return e
    hit = get(memo, e, nothing)
    hit === nothing || return hit
    r = if _is_array_node(e)
        read(e)
    elseif _is_elementwise_node(e)
        na = ASTExpr[_map_elementwise_arrays(read, a, memo) for a in e.args]
        all(((a, b),) -> a === b, zip(na, e.args)) ? e : reconstruct(e; args = na)
    else
        e
    end
    memo[e] = r
    return r
end

# The same for the array producers alone, kept where `read` of one is `nothing`.
_map_elementwise_producers(read, e::ASTExpr, memo::IdDict{OpExpr, ASTExpr}) =
    _map_elementwise_arrays(a -> _is_array_producer(a) ? something(read(a), a) : a, e, memo)

# The element of an array producer in the enclosing cell, or `nothing` if
# the ranges do not identify that element.
function _nested_array_at_cell(
        f::OpExpr, p::OpExpr, loops::Vector{String}, align::Union{Nothing, _AxisAlign},
        index_sets, derived_extents
    )::Union{Nothing, ASTExpr}
    same_range(l) = haskey(f.ranges, l) && haskey(p.ranges, l) &&
        _same_cell_range(f.ranges[l], p.ranges[l], index_sets, derived_extents)
    if _is_faq_op(p.op) && _output_idx_strings(p) == loops &&
            f.ranges !== nothing && p.ranges !== nothing && all(same_range, loops)
        # The enclosing loop holds coordinates; index reads one-based positions.
        return OpExpr("index", ASTExpr[p; _faq_positions_at_coordinates(p, ASTExpr[VarExpr(l) for l in loops])])
    end
    sets = _producer_index_sets(p)
    # Where the cell's own axes name no index set, there is no name to align by.
    unnamed = f.ranges !== nothing && !any(r -> r isa IndexSetRef, values(f.ranges))
    (sets === nothing || unnamed) && return _positional_producer_at_cell(f, p, index_sets, derived_extents)
    (align === nothing || !allunique(sets)) && return nothing
    for s in sets
        count(r -> r isa IndexSetRef && r.from == s, values(f.ranges)) > 1 && return nothing
    end
    return _index_wrap_producer(p, loops, align)
end

# Read array producers at the cell of each `faq`'s body and filter.
function _cell_read_producers(f::OpExpr, index_sets, derived_extents)::OpExpr
    (_is_faq_op(f.op) && f.expr_body !== nothing) || return f
    loops = _output_idx_strings(f)
    isempty(loops) && return f
    align = _cell_faq_align(f, loops)
    memo = IdDict{OpExpr, ASTExpr}()
    read(p) = _nested_array_at_cell(f, p, loops, align, index_sets, derived_extents)
    body = _map_elementwise_producers(read, f.expr_body, memo)
    filt = f.filter === nothing ? nothing : _map_elementwise_producers(read, f.filter, memo)
    (body === f.expr_body && filt === f.filter) && return f
    return reconstruct(f; expr_body = body, filter = filt)
end

# Apply the rewrite innermost first, preserving shared subtrees.
function _cell_read_nested_producers(e::ASTExpr, memo::IdDict{OpExpr, ASTExpr}, index_sets, derived_extents)
    e isa OpExpr || return e
    hit = get(memo, e, nothing)
    hit === nothing || return hit
    r = map_children(c -> _cell_read_nested_producers(c, memo, index_sets, derived_extents), e)
    r isa OpExpr && _is_faq_op(r.op) && (r = _cell_read_producers(r, index_sets, derived_extents))
    memo[e] = r
    return r
end

# A gather outside an inline `faq` has no element to read, so its value is 0
# (esm-spec §4.3.3). `_guard_inline_gathers` writes that test into each gather whose
# subscript, affine in the loop symbols around it, reaches outside the `faq`: a gather
# that stays inside is left as it stands. `loops` holds the first and last value of
# each enclosing loop symbol.
const _LoopSpans = Dict{String, Tuple{Float64, Float64}}

_is_inline_gather(e::OpExpr) = e.op == "index" && !isempty(e.args) &&
    e.args[1] isa OpExpr && _is_array_faq(e.args[1])

# Whether `e` holds a gather of an inline `faq`, for each node reached.
function _holds_inline_gather(e::ASTExpr, seen::IdDict{OpExpr, Bool})::Bool
    e isa OpExpr || return false
    hit = get(seen, e, nothing)
    hit === nothing || return hit
    held = _is_inline_gather(e)
    foreach_child(c -> (held |= _holds_inline_gather(c, seen)), e)
    return seen[e] = held
end

# The least and greatest value of a subscript, or `nothing` when it is not affine
# in `loops`.
function _subscript_span(e::ASTExpr, loops::_LoopSpans)::Union{Nothing, Tuple{Float64, Float64}}
    e isa IntExpr && return (Float64(e.value), Float64(e.value))
    e isa NumExpr && return (e.value, e.value)
    e isa VarExpr && return get(loops, e.name, nothing)
    (e isa OpExpr && e.op in ("+", "-", "*", "/")) || return nothing
    spans = [_subscript_span(a, loops) for a in e.args]
    (isempty(spans) || any(isnothing, spans)) && return nothing
    length(spans) == 1 && return e.op == "-" ? (-spans[1][2], -spans[1][1]) : spans[1]
    return foldl(spans) do (a, b), (c, d)
        e.op == "+" && return (a + c, b + d)
        e.op == "-" && return (a - d, b - c)
        return extrema(e.op == "*" ? (a * c, a * d, b * c, b * d) : (a / c, a / d, b / c, b / d))
    end
end

# `memos` holds the results found under each set of loops, so a shared node is
# rewritten once per set.
function _guard_inline_gathers(
        e::ASTExpr, loops::_LoopSpans, seen, memos::Dict{_LoopSpans, IdDict{OpExpr, ASTExpr}},
        index_sets, derived_extents
    )
    (e isa OpExpr && _holds_inline_gather(e, seen)) || return e
    return _guard_inline_gathers(e, loops, seen, memos, get!(IdDict{OpExpr, ASTExpr}, memos, loops), index_sets, derived_extents)
end

function _guard_inline_gathers(e::ASTExpr, loops, seen, memos, memo::IdDict, index_sets, derived_extents)
    (e isa OpExpr && _holds_inline_gather(e, seen)) || return e
    hit = get(memo, e, nothing)
    hit === nothing || return hit
    inner = loops
    if _is_faq_op(e.op) && e.ranges !== nothing
        inner = copy(loops)
        for (name, spec) in e.ranges
            range = _cell_static_range(spec, index_sets, derived_extents)
            if range === nothing || isempty(range)
                delete!(inner, name)
            else
                inner[name] = minmax(Float64(first(range)), Float64(last(range)))
            end
        end
    end
    below = inner === loops ? memo : get!(IdDict{OpExpr, ASTExpr}, memos, inner)
    r = map_children(c -> _guard_inline_gathers(c, inner, seen, memos, below, index_sets, derived_extents), e)
    if _is_inline_gather(r)
        f = r.args[1]::OpExpr
        subs = view(r.args, 2:length(r.args))
        tests = ASTExpr[]
        for (name, sub) in zip(_faq_subscript_slots(f, length(subs)), subs)
            range = name isa AbstractString ?
                _cell_static_range(get(_ranges_dict(f), name, nothing), index_sets, derived_extents) : (1:1)
            span = _subscript_span(sub, loops)
            (range === nothing || span === nothing) && continue
            span[1] < 1 && push!(tests, OpExpr(">=", ASTExpr[sub, IntExpr(1)]))
            span[2] > length(range) && push!(tests, OpExpr("<=", ASTExpr[sub, IntExpr(length(range))]))
        end
        isempty(tests) ||
            (r = OpExpr("ifelse", ASTExpr[foldl((a, b) -> OpExpr("and", ASTExpr[a, b]), tests), r, NumExpr(0.0)]))
    end
    return memo[e] = r
end

# A derivative with a `faq` left-hand side also evaluates its right-hand side
# at each cell. A `makearray` right-hand side has its own output box, handled by
# the array-equation lowering, and so has a top-level `faq` in the left-hand
# side's frame; one in another frame is read at the cell.
function _cell_read_rhs_producers(
        lhs::OpExpr, rhs::ASTExpr, variables, operands, index_sets, derived_extents
    )::ASTExpr
    _is_faq_op(lhs.op) || return rhs
    rhs isa OpExpr && rhs.op == "makearray" && return rhs
    if rhs isa OpExpr && _is_faq_op(rhs.op)
        return _is_array_producer(rhs) ?
            _faq_rhs_at_cell(lhs, rhs, variables, operands, index_sets, derived_extents) : rhs
    end
    loops = _output_idx_strings(lhs)
    isempty(loops) && return rhs
    align = _cell_faq_align(lhs, loops)
    frame = _lhs_frame_align(lhs, loops, variables)
    function read(p)
        r = _element_at_lhs_cell(lhs, loops, p, frame, operands, index_sets, derived_extents)
        (r === p && _is_array_producer(p)) || return r
        return something(_nested_array_at_cell(lhs, p, loops, align, index_sets, derived_extents), p)
    end
    return _read_variables_at_cell(lhs, _map_elementwise_arrays(read, rhs), loops, variables)
end

# `rhs` with each array variable it combines elementwise replaced by its element at
# the cell the left-hand side `lhs` names, placed by index-set name (esm-spec §4.3.4
# rule 1). A loop symbol of `lhs` shadows a variable.
function _read_variables_at_cell(lhs::OpExpr, rhs::ASTExpr, loops::Vector{String}, variables)
    frame = _lhs_frame_align(lhs, loops, variables)
    frame === nothing && return rhs
    subscripts = _lhs_subscripts(lhs)
    function leaf(v, elementwise)
        var = elementwise && !(v.name in loops) ? get(variables, v.name, nothing) : nothing
        (var === nothing || var.shape === nothing || isempty(var.shape)) && return v
        r = _gather_by_name(v, var.shape, frame.axes, loops)
        r isa OpExpr || _throw_array_shape_mismatch(v, var.shape, frame.axes, last(r))
        return substitute(r, subscripts)
    end
    return _read_at_cell(leaf, (e, _) -> _is_elementwise_node(e) ? nothing : e, rhs)
end

# The gather a derivative's `faq` left-hand side differentiates.
function _lhs_gather(lhs::OpExpr)
    gather = lhs.expr_body::OpExpr
    return gather.op == "index" ? gather : first(gather.args)
end

# The cell each symbol of a derivative's `faq` left-hand side names: `k` or `k + c`.
function _lhs_subscripts(lhs::OpExpr)
    subscripts = Dict{String, ASTExpr}()
    for sub in view(_lhs_gather(lhs).args, 2:length(_lhs_gather(lhs).args))
        shifted = _offset_subscript(sub)
        shifted === nothing || (subscripts[first(shifted)] = sub)
    end
    return subscripts
end

# The index set each output axis of a derivative's `faq` left-hand side is over:
# the one its range names, or the one declared for the axis its symbol
# subscripts. `nothing` when an axis has none.
function _lhs_frame_align(lhs::OpExpr, loops::Vector{String}, variables)
    gather = _lhs_gather(lhs)
    (gather isa OpExpr && gather.op == "index" && first(gather.args) isa VarExpr) || return nothing
    var = get(variables, first(gather.args).name, nothing)
    shape = var === nothing || var.shape === nothing ? String[] : var.shape
    axes = String[]
    for l in loops
        spec = get(lhs.ranges, l, nothing)
        if spec isa IndexSetRef
            push!(axes, spec.from)
        else
            d = findfirst(view(gather.args, 2:length(gather.args))) do a
                shifted = _offset_subscript(a)
                shifted !== nothing && first(shifted) == l
            end
            (d === nothing || d > length(shape)) && return nothing
            push!(axes, shape[d])
        end
    end
    return _AxisAlign(axes, Dict{String, Vector{String}}())
end

# The right-hand `faq` of a derivative with a `faq` left-hand side, read at the
# left-hand side's cell. An index symbol is local to the `faq` that binds it
# (esm-spec §4.3), so the right-hand side is an array of its own: over index sets
# the left-hand side has, it is placed by their names (§4.3.4 rule 1), over any
# other it is refused, and over inline ranges its `p`-th element goes to the `p`-th
# cell, whatever either side calls its symbols and wherever its ranges start. Two
# sides in one frame are kept as they are: evaluating the body under the left-hand
# side's symbols is then the same.
function _faq_rhs_at_cell(lhs::OpExpr, rhs::OpExpr, variables, operands, index_sets, derived_extents)::ASTExpr
    loops = _output_idx_strings(lhs)
    (isempty(loops) || lhs.ranges === nothing || rhs.ranges === nothing) && return rhs
    same_range(l) = _same_cell_range(
        get(lhs.ranges, l, nothing), get(rhs.ranges, l, nothing), index_sets, derived_extents
    )
    frame = _lhs_frame_align(lhs, loops, variables)
    sets = _producer_index_sets(rhs)
    one_frame = rhs.output_idx == lhs.output_idx && all(same_range, loops) &&
        (sets === nothing || frame === nothing || sets == frame.axes)
    return one_frame ? rhs : _element_at_lhs_cell(lhs, loops, rhs, frame, operands, index_sets, derived_extents)
end

# The element of the array `e` at the cell the `faq` left-hand side `lhs` names,
# whose axes are over the index sets of `frame` where those are known: a `faq` over
# index sets is placed by their names, and one over a set that is not the frame's is
# refused, whatever its size; any other array is placed by position (esm-spec §4.3.4).
function _element_at_lhs_cell(
        lhs::OpExpr, loops::Vector{String}, e::OpExpr, frame::Union{Nothing, _AxisAlign},
        operands, index_sets, derived_extents
    )::ASTExpr
    sets = _producer_index_sets(e)
    if sets !== nothing && !isempty(sets) && frame !== nothing
        if allunique(sets) && all(s -> count(isequal(s), frame.axes) == 1, sets)
            subscripts = _lhs_subscripts(lhs)
            return OpExpr(
                "index", ASTExpr[
                    e; [
                        lhs.ranges[l] isa IndexSetRef ? VarExpr(l) : get(subscripts, l, VarExpr(l))
                            for l in (loops[findfirst(isequal(s), frame.axes)] for s in sets)
                    ]
                ]
            )
        end
        sets == frame.axes || throw(
            TreeWalkError(
                ERROR_CODES.ARRAY_SHAPE_MISMATCH,
                "the left-hand side of an equation names cells over the index sets " *
                    "$(frame.axes), but its right-hand side reads a faq over $sets (esm-spec §4.3.4)"
            )
        )
    end
    extents = _array_node_extents(e, operands, index_sets, derived_extents)
    return _positional_element(lhs, loops, e, extents, index_sets, derived_extents)
end

# The element of `e`, an array of `extents` without index sets of its own, at the cell
# the `faq` left-hand side `lhs` names: its position among the cells along each axis
# in turn, or 1 where `e` has one element (esm-spec §4.3.4 rule 2). `e` itself when
# either side's extents are not static.
function _positional_element(lhs::OpExpr, loops, e::OpExpr, extents, index_sets, derived_extents)
    cells = _cell_faq_shape(lhs, index_sets, derived_extents)
    (extents === nothing || cells === nothing) && return e
    _broadcasts_onto(extents, cells) || throw(
        TreeWalkError(
            ERROR_CODES.ARRAY_SHAPE_MISMATCH,
            "the left-hand side of an equation names cells over extents $cells, but its " *
                "right-hand side reads an array of extents $extents (esm-spec §4.3.4)"
        )
    )
    subs = ASTExpr[n == 1 ? IntExpr(1) : _faq_position(lhs.ranges, l, VarExpr(l)) for (n, l) in zip(extents, loops)]
    return OpExpr("index", ASTExpr[e; subs])
end

# The first array `faq` in an elementwise position of `e` (reached from `e`
# through elementwise operators only), or `nothing`.
function _first_elementwise_faq(e::ASTExpr)
    found = Ref{Any}(nothing)
    probe(p) = (found[] === nothing && _is_array_faq(p) && (found[] = p); nothing)
    _map_elementwise_producers(probe, e, IdDict{OpExpr, ASTExpr}())
    return found[]
end

# The first array `faq` left in an elementwise position of a `faq`'s `expr`
# or `filter` anywhere in `e`, as `(enclosing faq, nested faq)`, or `nothing`.
# Each node is visited once.
function _first_unread_producer(e::ASTExpr, seen::IdDict{OpExpr, Nothing} = IdDict{OpExpr, Nothing}())
    e isa OpExpr || return nothing
    haskey(seen, e) && return nothing
    seen[e] = nothing
    if _is_faq_op(e.op)
        for fld in (e.expr_body, e.filter)
            fld === nothing && continue
            p = _first_elementwise_faq(fld)
            p === nothing || return (e, p::OpExpr)
        end
    end
    for c in child_exprs(e)
        r = _first_unread_producer(c, seen)
        r === nothing || return r
    end
    return nothing
end

"""
    _fresh_loops(exprs, n; ctx = nothing) -> Vector{String}

The loop symbols of a lift: `_p0 … _p<n-1>`, the prefix lengthened by one `_`
until none is a name `exprs` (one expression or several) reads or binds
([`_used_names!`](@ref), template applications expanded through `ctx`). The
Rust binding makes the same choice, so the two write the same lifted equation
(esm-spec §9.6.11).
"""
function _fresh_loops(exprs, n::Integer; ctx = nothing)::Vector{String}
    used = Set{String}()
    seen = IdDict{OpExpr, Nothing}()
    for e in (exprs isa ASTExpr ? (exprs,) : exprs)
        _used_names!(used, e, ctx, seen)
    end
    return _fresh_loops(used, n)
end

function _fresh_loops(used::Set{String}, n::Integer)::Vector{String}
    prefix = "_p"
    while true
        loops = String["$(prefix)$(d)" for d in 0:(n - 1)]
        any(in(used), loops) || return loops
        prefix = "_" * prefix
    end
    return
end

"""
    _used_names!(out, e, ctx = nothing) -> out

Every name `e` reads or binds: variable references and, on every node, the
symbols it binds (`_bound_symbols`: `int_var`, range keys, `output_idx`), a
range's `of` parents, `wrt` and `dim`, through every expression-bearing field.
With a template context (`_ElementwiseContext`), an application contributes its
expansion's names. Each node is visited once. The Rust binding's `names_in`.
"""
function _used_names!(out::Set{String}, e, ctx = nothing, seen::IdDict{OpExpr, Nothing} = IdDict{OpExpr, Nothing}())
    if e isa VarExpr
        push!(out, e.name)
        return out
    end
    e isa OpExpr || return out
    haskey(seen, e) && return out
    seen[e] = nothing
    if e.op == "apply_operator" && ctx !== nothing && _ew_template(ctx, e.name) !== nothing
        # The names of the expansion, without expanding: the body's (less its
        # parameters, memoized per template) and the bindings' (esm-spec §9.6.11).
        union!(out, _ew_template_names(ctx, e.name))
        e.bindings === nothing || foreach(v -> _used_names!(out, v, ctx, seen), values(e.bindings))
        return out
    end
    union!(out, _bound_symbols(e))
    if e.ranges !== nothing
        for r in values(e.ranges)
            r isa IndexSetRef && union!(out, r.of)
        end
    end
    for f in (e.wrt, e.dim)
        f === nothing || push!(out, f)
    end
    foreach_child(c -> _used_names!(out, c, ctx, seen), e)
    return out
end

"""
    _register_synthetic_index_set!(registry, name, extent, who) -> registry

Add the interval index set `name` of size `extent` to `registry`, the flattened
`index_sets`, for an axis a lift or a promotion made that no declared index
set names. An entry already there of that size is reused; one of another size
is one the document declared, and is refused with `DimensionPromotionError`
rather than shadowed. `who` and `what` name the lift and the axis for the
message.
"""
function _register_synthetic_index_set!(
        registry::AbstractDict{String, IndexSet}, name::String, extent::Int,
        who::String, what::String
    )
    if haskey(registry, name)
        registry[name].size == extent && return registry
        throw(
            DimensionPromotionError(
                "$(who) needs the index set '$(name)' of size $(extent) for " *
                    "$(what), but the document declares '$(name)' with a different size"
            )
        )
    end
    registry[name] = IndexSet("interval"; size = extent)
    return registry
end
