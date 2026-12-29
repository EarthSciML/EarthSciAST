# tree_walk/operand_axes.jl — the axes of an operand of an elementwise array
# definition, and the subscripts it is read at in one cell of the result
# (esm-spec §4.3.4).

# One axis: the index set it is named by, or the extent of an axis without a
# name (`missing` where the document does not fix it).
const _Axis = Union{String, Int, Missing}

# What the axes are read from. `sizes` holds the extents of the arrays that
# declare no shape, by name: those the caller hands to the build and the states
# their indexed derivatives size. `anonymous` holds the index sets that shape
# promotion and the caller's data register for axes without a name: they are
# axes of their variable alone, so they tie it to no other array.
struct _AxisScope
    model::Model
    defs::Dict{String, ASTExpr}
    index_sets::AbstractDict
    derived_extents::AbstractDict
    sizes::Dict{String, Vector{Int}}
    lower_bounds::Dict{String, Vector{Int}}
    anonymous::Set{String}
    memo::Dict{String, Union{Nothing, Vector{_Axis}}}
    joined::IdDict{OpExpr, Union{Nothing, Vector{_Axis}}}    # of elementwise nodes
end

_AxisScope(
    model, defs; index_sets = nothing, derived_extents = _EMPTY_DERIVED_EXTENTS,
    sizes = Dict{String, Vector{Int}}(), lower_bounds = Dict{String, Vector{Int}}()
) = _AxisScope(
    model, defs, something(index_sets, OrderedDict{String, IndexSet}()), derived_extents, sizes,
    lower_bounds, _anonymous_axis_sets(model), Dict{String, Union{Nothing, Vector{_Axis}}}(),
    IdDict{OpExpr, Union{Nothing, Vector{_Axis}}}()
)

# The index sets registered for the axes of a definition over inline intervals
# (`<name>__<output index>`, `promote_downstream_shapes`) and of data given
# without a declared shape (`<name>__data<k>`, `_adopt_data_shapes`): each is
# spelled after the variable whose axis it is.
_anonymous_axis_sets(model::Model) = Set{String}(
    String(s) for (name, v) in model.variables if _is_array_shape(v.shape)
        for s in v.shape if startswith(String(s), name * "__")
)

function _axis_extent(w::_AxisScope, a::_Axis)
    a isa String || return a
    ext = _declared_shape_extents((a,), w.index_sets, w.derived_extents)
    return ext === nothing ? missing : only(ext)
end

const _NO_PARAM_AXES = Dict{String, Union{Nothing, Vector{_Axis}}}()

# The axes of the value `e` denotes, in order: `[]` for a scalar, `nothing`
# where the document does not determine them. `params` gives those of the
# parameters of the template body being read.
function _operand_axes(w::_AxisScope, e::ASTExpr, params = _NO_PARAM_AXES)::Union{Nothing, Vector{_Axis}}
    (e isa NumExpr || e isa IntExpr) && return _Axis[]
    e isa VarExpr && return haskey(params, e.name) ? params[e.name] : _name_operand_axes(w, e.name)
    e isa OpExpr || return nothing
    literal = _constant_array_operand(e)
    literal === nothing || return _Axis[_const_op_dims(literal.value)...]
    _tpl_is_call(e) && return _call_operand_axes(w, e, params)
    if e.op in ("const", "true", "false")
        return _Axis[]
    elseif _is_faq_op(e.op)
        return _faq_operand_axes(e)
    elseif e.op == "makearray"
        ext = _makearray_extents(e)
        return ext === nothing ? nothing : _Axis[ext...]
    elseif e.op == "index"
        # One subscript per axis (esm-spec §4.3.3), each a scalar, reads one
        # element.
        all(k -> _operand_axes(w, k, params) == [], @view e.args[2:end]) || return nothing
        base = _operand_axes(w, e.args[1], params)
        return base === nothing || length(base) == length(e.args) - 1 ? _Axis[] : nothing
    elseif e.op in _SHAPE_REMAP_OPS
        return _remapped_operand_axes(w, e, params)
    elseif _is_scalar_op(e.op) && e.op != "Pre" && isempty(_bound_symbols(e))
        join() = _joined_axes(w, (_operand_axes(w, a, params) for a in e.args), e)
        return params === _NO_PARAM_AXES ? get!(join, w.joined, e) : join()
    end
    return nothing
end

function _name_operand_axes(w::_AxisScope, name::String)
    v = get(w.model.variables, name, nothing)
    if v === nothing
        haskey(w.sizes, name) && return _Axis[w.sizes[name]...]
        return _Axis[]  # a loop symbol
    end
    v.shape === nothing || return _Axis[String(s) for s in v.shape]
    haskey(w.sizes, name) && return _Axis[w.sizes[name]...]
    haskey(w.memo, name) && return w.memo[name]
    w.memo[name] = nothing  # a cyclic definition is refused elsewhere
    def = get(w.defs, name, nothing)
    axes = if def !== nothing
        _operand_axes(w, def)
    else
        _is_data_fed(v) || _externally_fed(v) ? nothing : _Axis[]
    end
    return w.memo[name] = axes
end

# What is known of the axes of each variable of `model` before its shapes are final, by
# name: the index sets they are over, none for a scalar, and `nothing` where neither the
# declaration nor the definition in `equations` settles them (esm-spec §4.3.4).
function _operand_shapes(equations, model::Model, index_sets, derived_extents)
    scope = _AxisScope(model, Dict{String, ASTExpr}(_bare_definitions(equations)); index_sets, derived_extents)
    integrated = Set{String}(
        eq.lhs.args[1].name for eq in equations
            if eq.lhs isa OpExpr && eq.lhs.op == "D" && first(eq.lhs.args) isa VarExpr
    )
    for (name, v) in model.variables
        settled = v.type == ParameterVariable ? !(v.default isa Union{AbstractArray, _RaggedInlineArray}) :
            haskey(scope.defs, name) || name in integrated
        settled || (scope.memo[name] = nothing)
    end
    return function (name)
        axes = _name_operand_axes(scope, name)
        return axes === nothing || !all(a -> a isa String, axes) ? nothing : String[a for a in axes]
    end
end

function _faq_operand_axes(o::OpExpr)
    ranges = _ranges_dict(o)
    axes = _Axis[]
    for x in something(o.output_idx, ())
        x isa AbstractString || (push!(axes, 1); continue)
        r = get(ranges, String(x), nothing)
        push!(
            axes, r isa IndexSetRef ? (isempty(r.of) ? String(r.from) : missing) :
                r isa AbstractVector && _is_const_int_range(r) ? length(_expand_int_range(r)) : missing
        )
    end
    return axes
end

# `reshape`, `transpose` and `concat` give axes without names (§4.3.5).
function _remapped_operand_axes(w::_AxisScope, o::OpExpr, params)
    if o.op == "reshape"
        o.shape === nothing && return nothing
        return _Axis[s isa Integer ? Int(s) : _axis_extent(w, String(s)) for s in o.shape]
    end
    parts = [_operand_axes(w, a, params) for a in o.args]
    (isempty(parts) || any(isnothing, parts)) && return nothing
    exts = [_Axis[_axis_extent(w, a) for a in p] for p in parts]
    if o.op == "transpose"
        length(exts) == 1 || return nothing
        return exts[1][_transpose_perm(o, length(exts[1])) .+ 1]
    end
    o.op == "concat" || return nothing
    ax = something(o.axis, 0) + 1
    exts = [isempty(x) ? _Axis[1] : x for x in exts]
    out = copy(exts[1])
    all(x -> length(x) == length(out), exts) && ax <= length(out) || return nothing
    out[ax] = sum(x[ax] for x in exts)
    return out
end

# A reference that denotes no literal: an array template's output axes, or the
# axes its body has with the parameters' own.
function _call_operand_axes(w::_AxisScope, call::OpExpr, params)
    _tpl_is_elem(call) && return _Axis[]
    tt = _build_templates()
    tt === nothing && return nothing
    info = _tpl_call_info(tt, call.name)
    info === nothing && return nothing
    isempty(info.outs) || return _faq_operand_axes(_tpl_def(tt, call.name).closed.body)
    # Scalar arguments alone do not imply a scalar result. An elementwise
    # body can also combine array literals, which a scalar call cannot read
    # at the enclosing definition's subscripts.
    axes = _operand_axes(w, _tpl_def(tt, call.name).closed.body)
    axes == [] || return nothing
    b = something(call.bindings, Dict{String, ASTExpr}())
    return all(p -> _operand_axes(w, _call_arg(b, p), params) == [], info.scalars) ? _Axis[] : nothing
end

# The axes of an elementwise combination: the union of the named ones; without
# a name, by position, where an extent of 1 repeats.
function _joined_axes(w::_AxisScope, operands, at::OpExpr)
    all_axes = collect(Union{Nothing, Vector{_Axis}}, operands)
    any(isnothing, all_axes) && return nothing
    arrays = Vector{_Axis}[a for a in all_axes if !isempty(a)]::Vector{Vector{_Axis}}
    isempty(arrays) && return _Axis[]
    named = _Axis[]
    for a in arrays, x in a
        x isa String && !(x in named) && push!(named, x)
    end
    isempty(named) || return named
    out = _Axis[1 for _ in 1:maximum(length, arrays)]
    for a in arrays, (d, x) in enumerate(a)
        isequal(out[d], 1) && (out[d] = x; continue)
        ismissing(out[d]) && !isequal(x, 1) && (out[d] = x)
    end
    return out
end

# The subscripts at which one cell `idx` of a result over the index sets `sh`
# reads an operand with `axes`, or the reason there are none. A named axis is
# read at the result's axis of that name; one without a name at the result's
# axis in the same position, where an extent of 1 repeats. The result's other
# axes repeat the operand (esm-spec §4.3.4).
function _operand_subscripts(w::_AxisScope, axes::Vector{_Axis}, sh::Vector{String}, idx::Vector{String})
    isequal(axes, sh) && return ASTExpr[VarExpr(i) for i in idx]
    names = String[a for a in axes if a isa String]
    allunique(names) || return "it has an index set twice, and its axes are not those of the definition"
    subs = ASTExpr[]
    for (d, a) in enumerate(axes)
        if a isa String
            p = findfirst(==(a), sh)
            p === nothing || (push!(subs, VarExpr(idx[p])); continue)
            a in w.anonymous || return "it is an array over '$a', which the definition is not"
            a = _axis_extent(w, a)
        end
        d <= length(sh) || return "it has $(length(axes)) axes and the definition $(length(sh))"
        if isequal(a, 1)
            push!(subs, IntExpr(1))
            continue
        end
        ext = _axis_extent(w, sh[d])
        ismissing(a) || ismissing(ext) || a == ext ||
            return "its axis $d has $a elements and the definition's, '$(sh[d])', has $ext"
        push!(subs, VarExpr(idx[d]))
    end
    return subs
end
