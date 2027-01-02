# ============================================================================
# Arrays that template references put in the body of a `faq` (esm-spec §4.3.1)
# ============================================================================
#
# An array in the `expr` or `filter` of a `faq` is read at the cell, or refused
# where there is no output index (cell_read.jl). A reference puts one there in
# three ways, and each stays a reference here:
#
# * the array a reference computes is gathered from it: `index(ref, i…)`;
# * an array bound to a parameter that a `faq` of the definition combines
#   elementwise is held by an instance of the definition, whose `faq` then has it
#   as one written there;
# * the arrays a definition's elementwise body combines are read at the caller's
#   cell: a binding at the call site, one the body itself computes in a variant of
#   the definition that takes the caller's output indices as parameters.
#
# A `faq` in a definition's body is read the same way, in a variant of its own.

const _TPL_BODY = "\0body\0"

struct _BodyArrayReader
    tt::_TplTable
    ctx::_ElementwiseContext
    index_sets::Any
    derived_extents::Any
    shapes::Dict{String, Vector{String}}    # array variable => its index sets
    reads::Dict{String, Any}       # definition => what `_body_reads` finds
    read_bodies::Dict{String, String}   # definition => its variant with every body read
    memo::IdDict{OpExpr, ASTExpr}
end

# `model` and the definitions of `tt` it references with the arrays that references put
# in the bodies of `faq`s read at the cell.
function _read_reference_arrays!(tt::_TplTable, model, index_sets, derived_extents)
    _model_has_surviving_refs(model) || return model
    # Variants are registered below, never in the caller's registry.
    tt.reg_owned || (tt.reg = copy(tt.reg); tt.reg_owned = true)
    shapes = Dict{String, Vector{String}}(
        n => String[String(s) for s in v.shape] for (n, v) in model.variables if _is_array_shape(v.shape)
    )
    r = _BodyArrayReader(
        tt, _ElementwiseContext(tt.reg), index_sets, derived_extents, shapes,
        Dict{String, Any}(), Dict{String, String}(), IdDict{OpExpr, ASTExpr}()
    )
    map_expressions!(e -> _read_reference_arrays(r, e), model)
    return model
end

# `params` are the parameters of the definition whose body `e` is in, `nothing` in an
# equation.
function _read_reference_arrays(
        r::_BodyArrayReader, e::ASTExpr, params::Union{Nothing, Vector{String}} = nothing, shapes = r.shapes
    )
    e isa OpExpr || return e
    return get!(r.memo, e) do
        # Read on its own first: what it becomes holds the references below it.
        read = _index_of_application(r, e, params !== nothing, shapes)
        read === e || return _read_reference_arrays(r, read, params, shapes)
        n = map_children(c -> _read_reference_arrays(r, c, params, shapes), e)
        _tpl_is_call(n) &&
            return _reference_with_read_body(r, _instance_with_body_arrays(r, n, params, shapes))
        (_is_faq_op(n.op) && n.expr_body !== nothing) || return n
        cell = _BodyCell(n)
        memo = IdDict{OpExpr, ASTExpr}()
        body = _reference_arrays_at_cell(r, cell, n.expr_body, memo)
        filt = n.filter === nothing ? nothing : _reference_arrays_at_cell(r, cell, n.filter, memo)
        (body === n.expr_body && filt === n.filter) ? n : reconstruct(n; expr_body = body, filter = filt)
    end
end

# `index(E, s…)`, `E` applying a definition that combines arrays elementwise, or combining
# them itself in a definition's body, with `E` as the `faq` over its index sets that the
# application denotes (esm-spec §9.6.11), or over its extents when the arrays are the
# definition's own and have no index sets.
# Any other expression as it is, and one in a definition's body whose arrays are its
# parameters: an instance of that definition holds them (`_instance_with_body_arrays`).
function _index_of_application(r::_BodyArrayReader, e::OpExpr, in_body::Bool, shapes)
    (e.op == "index" && length(e.args) >= 2) || return e
    (in_body ? _is_elementwise(r, e.args[1]) : _applies_elementwise(r, e.args[1])) || return e
    base = e.args[1]
    _refuse_anonymous_arrays(base, VarExpr("index(…)"), r.ctx)
    axes = _application_axes(base, shapes, r.ctx)
    array = if !isempty(axes)
        _lift_elementwise_application(base, axes, shapes, r.ctx, "index(…)")
    else
        extents = _own_array_extents(r, base, shapes)
        extents === nothing && return e
        loops = _fresh_loops(base, length(extents); ctx = r.ctx)
        _cell_faq(base, loops, Dict{String, Any}(l => Any[1, n] for (l, n) in zip(loops, extents)))
    end
    return reconstruct(e; args = ASTExpr[array; e.args[2:end]])
end

# `call` with each elementwise combination of arrays bound to a parameter the definition
# reads as a whole array, `2 u` for the `p` of `Σ_k p[k]`, as the `faq` over its index sets
# that it is: the call is given an array computed before it.
function _call_with_computed_arrays(r::_BodyArrayReader, call::OpExpr, params, shapes)
    call.bindings === nothing && return call
    roles = _ew_roles(r.ctx, call.name)
    roles === nothing && return call
    bindings = Dict{String, ASTExpr}(call.bindings)
    for (p, v) in call.bindings
        (get(roles.role, p, :none) == :array && _is_elementwise(r, v)) || continue
        axes = _application_axes(v, shapes, r.ctx)
        isempty(axes) && continue
        bindings[p] = _read_reference_arrays(
            r, _lift_elementwise_application(v, axes, shapes, r.ctx, "the argument `$p`"), params, shapes
        )
    end
    return bindings == call.bindings ? call : reconstruct(call; bindings)
end

# The extents of the arrays that the definitions `e` applies compute and combine
# elementwise, placed by position (§4.3.4); `nothing` when there are none, or one is not
# known here.
function _own_array_extents(r::_BodyArrayReader, e::ASTExpr, shapes)::Union{Nothing, Vector{Int}}
    out = Int[]
    known = true
    intern = _InternCtx()
    seen = Base.IdSet{OpExpr}()
    function walk(x)
        x isa OpExpr || return
        if _tpl_is_call(x)
            # Expansion reparses the body, so repeated calls have distinct identities.
            key = _intern_expr(x, intern)
            key in seen && return
            push!(seen, key)
            return walk(_expanded_root(x, r.tt.reg))
        end
        if _is_array_node(x)
            n = _array_node_extents(x, n -> get(shapes, n, nothing), r.index_sets, r.derived_extents)
            n === nothing && return (known = false; nothing)
            for (d, k) in enumerate(n)
                d > length(out) ? push!(out, k) : (out[d] = max(out[d], k))
            end
        elseif _is_elementwise_node(x)
            foreach(walk, x.args)
        end
        return
    end
    walk(e)
    return known && !isempty(out) ? out : nothing
end

# Whether `e` combines its operands elementwise, itself or in the body of the definition
# it applies.
function _is_elementwise(r::_BodyArrayReader, e::ASTExpr)
    e isa OpExpr || return false
    if _tpl_is_call(e)
        t = _ew_template(r.ctx, e.name)
        t === nothing && return false
        body = last(t)
        (body isa VarExpr || _is_elementwise(r, body)) && return true
        # Value positions also include subscripts and reduction bodies and filters.
        roles = _ew_roles(r.ctx, e.name)
        return !isempty(roles.free_value) || any(v -> v in (:value, :mixed), values(roles.role))
    end
    return !_is_array_node(e) && _is_elementwise_node(e)
end

# The same, and applies a definition that does.
_applies_elementwise(r::_BodyArrayReader, e::ASTExpr) =
    _is_elementwise(r, e) && (_tpl_is_call(e) || any(a -> _applies_elementwise(r, a), (e::OpExpr).args))

# The `faq` whose cell an array is read at, and the index sets of its output axes.
struct _BodyCell
    faq::OpExpr
    align::Union{Nothing, _AxisAlign}
    _BodyCell(f::OpExpr) = new(f, something(f.output_idx, Any[]) == Any[] ? nothing : _cell_faq_align(f))
end

# What the body of a definition holds, through the references it makes: whether its value
# path computes an array, the parameters read on that path, those that bound a range of an
# array there, and the ones that decide how a `faq` of the body reads an array: `in_faq`
# where it combines them elementwise, `bounds` where they bound its ranges or the array's.
# `indexed` are those an `index` of the body reads an element of in an elementwise
# combination of them.
const _BodyReads = @NamedTuple{
    computes::Bool, value::Set{String}, extents::Set{String}, in_faq::Set{String}, bounds::Set{String},
    indexed::Set{String},
}
_no_body_reads() = _BodyReads((false, (Set{String}() for _ in 1:5)...))

function _body_reads(r::_BodyArrayReader, name::AbstractString)::_BodyReads
    return get!(r.reads, String(name)) do
        t = _ew_template(r.ctx, name)
        t === nothing && return _no_body_reads()
        params, body = t
        _, value, extents, in_faq, bounds, indexed = _no_body_reads()
        computes = Ref(false)
        seen = Set{Tuple{UInt, Bool, UInt, Bool}}()
        # Adds the parameters that bound the ranges of `node`, if it is a `faq`.
        function bounded_by!(set, node)
            for spec in values(something(node.ranges, Dict{String, Any}()))
                spec isa AbstractVector || continue
                for b in _dynamic(Vector{Any}, spec)::Vector{Any}
                    b isa VarExpr && b.name in params && push!(set, b.name)
                end
            end
            return
        end
        # `val`: on the value path of the body; `faq`: the one whose value path this is;
        # `element`: on that of the elementwise base of an `index`.
        function walk(e, val, faq, bound, element = false)
            if e isa VarExpr
                (e.name in params && !(e.name in bound)) || return
                val && push!(value, e.name)
                faq === nothing || push!(in_faq, e.name)
                element && push!(indexed, e.name)
                return
            end
            e isa OpExpr || return
            if isempty(bound)
                key = (objectid(e), val, faq === nothing ? UInt(0) : objectid(faq), element)
                key in seen && return
                push!(seen, key)
            end
            if _tpl_is_call(e)
                inner = _body_reads(r, e.name)
                roles = element ? _ew_roles(r.ctx, e.name) : nothing
                computes[] |= val && inner.computes
                inner.computes && faq !== nothing && bounded_by!(bounds, faq)
                for (p, v) in something(e.bindings, ())
                    read = p in inner.value
                    walk(
                        v, val && read, p in inner.in_faq ? e : (read ? faq : nothing), bound,
                        p in inner.indexed || (roles !== nothing && get(roles.role, p, :none) in (:value, :mixed))
                    )
                    v isa VarExpr && v.name in params || continue
                    p in inner.extents && val && push!(extents, v.name)
                    (p in inner.bounds || (p in inner.extents && faq !== nothing)) && push!(bounds, v.name)
                end
            elseif _is_elementwise_node(e)
                foreach(a -> walk(a, val, faq, bound, element), e.args)
            else
                if _is_array_node(e)
                    computes[] |= val
                    val && bounded_by!(extents, e)
                    faq === nothing || foreach(n -> bounded_by!(bounds, n), (e, faq))
                end
                own = _is_faq_op(e.op) ? _faq_bound(e, bound) : bound
                in_body(c) = _is_faq_op(e.op) && (c === e.expr_body || c === e.filter)
                read_element = e.op == "index" && !isempty(e.args) && _is_elementwise(r, e.args[1])
                foreach_child(e) do c
                    walk(c, false, in_body(c) ? e : nothing, own, read_element && c === e.args[1])
                end
            end
            return
        end
        walk(body, true, nothing, Set{String}())
        _BodyReads((computes[], value, extents, in_faq, bounds, indexed))
    end
end

# Whether `e` combines an array elementwise or is one.
function _is_array_valued(r::_BodyArrayReader, e::ASTExpr)::Bool
    e isa OpExpr || return false
    if _tpl_is_call(e)
        reads = _body_reads(r, e.name)
        return reads.computes ||
            any(((p, v),) -> p in reads.value && _is_array_valued(r, v), something(e.bindings, ()))
    end
    _is_array_node(e) && return true
    return _is_elementwise_node(e) && any(a -> _is_array_valued(r, a), e.args)
end

# The same, a variable that is an array included.
_reads_array(r::_BodyArrayReader, e::ASTExpr, shapes) =
    _is_array_valued(r, e) || !isempty(_ew_reads(e, shapes, r.ctx))

# `call`, or its instance holding each array bound to a parameter that a `faq` of the
# definition combines elementwise, or an `index` of it reads in an elementwise combination,
# and each number that such a read depends on.
function _instance_with_body_arrays(r::_BodyArrayReader, call::OpExpr, params, shapes)
    call.bindings === nothing && return call
    reads = _body_reads(r, call.name)
    S = Set{String}(
        p for (p, v) in call.bindings if
            (p in reads.in_faq && _is_array_valued(r, v)) || (p in reads.bounds && v isa IntExpr) ||
            (p in reads.indexed && _reads_array(r, v, shapes))
    )
    isempty(S) && return _call_with_computed_arrays(r, call, params, shapes)
    names = Dict{String, Set{String}}(p => _tpl_free_leaves(v) for (p, v) in call.bindings)
    call = _tpl_substituted_call(r.tt, call, S, names, Set{String}(), something(params, String[]))
    # A value substituted beside another may bring its own.
    return _instance_with_body_arrays(r, call, params, shapes)
end

# `call` re-pointed at the variant of its definition whose own `faq`s read their arrays
# at the cell.
function _reference_with_read_body(r::_BodyArrayReader, call::OpExpr)
    name = String(call.name)
    variant = get!(r.read_bodies, name) do
        t = _ew_template(r.ctx, name)
        t === nothing && return name
        # Parameters shadow model variables only within this definition.
        shapes = isdisjoint(t[1], keys(r.shapes)) ? r.shapes : filter(p -> first(p) ∉ t[1], r.shapes)
        body = _read_reference_arrays(r, t[2], t[1], shapes)
        body = _cell_read_nested_producers(
            body, IdDict{OpExpr, ASTExpr}(), r.index_sets, r.derived_extents; shapes = n -> get(shapes, n, nothing)
        )
        body === t[2] ? name : _register_body_variant!(r, name, _TPL_BODY, t[1], body)
    end
    return variant == name ? call : reconstruct(call; name = variant)
end

function _register_body_variant!(r::_BodyArrayReader, name, mark, params, body)
    decl = OrderedDict{String, Any}(string(k) => v for (k, v) in pairs(r.tt.reg[name]))
    foreach(f -> delete!(decl, f), ("match", "where", "priority"))
    decl["reference_only"] = true
    decl["params"] = Any[params...]
    decl["body"] = serialize_expression(body)
    variant = string(name, mark)
    n = 1
    while haskey(r.tt.reg, variant) && _canonical_compact(r.tt.reg[variant]) != _canonical_compact(decl)
        variant = string(name, mark, n += 1)
    end
    haskey(r.tt.reg, variant) || _tpl_reg_add!(r.tt, variant, decl)
    reads = _tpl_memo(r.tt, nothing, :instance_reads, () -> Dict{String, Set{String}}())
    haskey(reads, name) && (reads[variant] = reads[name])
    return variant
end

# `e`, on the value path of a body, with the arrays its references compute read at `cell`.
function _reference_arrays_at_cell(r::_BodyArrayReader, cell::_BodyCell, e::ASTExpr, memo)
    e isa OpExpr || return e
    return get!(memo, e) do
        if _tpl_is_call(e)
            _is_array_valued(r, e) ? _reference_at_cell(r, cell, e, memo) : e
        elseif !_is_array_node(e) && _is_elementwise_node(e)
            args = ASTExpr[_reference_arrays_at_cell(r, cell, a, memo) for a in e.args]
            all(splat(===), zip(args, e.args)) ? e : reconstruct(e; args)
        else
            e
        end
    end
end

# The element at `cell` of the array the reference `call` computes.
function _reference_at_cell(r::_BodyArrayReader, cell::_BodyCell, call::OpExpr, memo)
    root = _expanded_root(call, r.tt.reg)
    root isa OpExpr || return call
    _is_array_node(root) && return _array_at_cell(r, cell, root, call)
    # An elementwise body: each binding is read at the cell where it is a value ...
    at(v) = _array_at_cell(r, cell, v, memo)
    call = _ew_ref_at_cell(
        call, Dict{String, Vector{String}}(), r.ctx, at, nothing, Set{String}();
        computes = false, computed = v -> _is_array_valued(r, v)
    )
    _body_reads(r, call.name).computes || return call
    # ... and the arrays of the body itself at the output indices it is passed.
    name = String(call.name)
    params, body = _ew_template(r.ctx, name)
    taken = union(Set{String}(params), _ew_template_names(r.ctx, name))
    loops = _output_idx_strings(cell.faq)
    fresh = Dict{String, String}()
    for l in loops
        c = l * "_cell"
        while c in taken
            c *= "_"
        end
        push!(taken, c)
        fresh[l] = c
    end
    frame = OpExpr(
        "faq", ASTExpr[];
        output_idx = Any[slot isa AbstractString ? fresh[slot] : slot for slot in cell.faq.output_idx],
        ranges = Dict{String, Any}(fresh[l] => cell.faq.ranges[l] for l in loops), expr_body = body
    )
    body = _array_at_cell(r, _BodyCell(frame), body, IdDict{OpExpr, ASTExpr}())
    bindings = Dict{String, ASTExpr}(something(call.bindings, ())...)
    foreach(l -> bindings[fresh[l]] = VarExpr(l), loops)
    elements = Pair{String, ASTExpr}[]
    body = _pass_makearray_elements!(elements, body, taken, IdDict{OpExpr, ASTExpr}())
    passed = [first(e) => substitute(last(e), bindings) for e in elements]
    names = String[params; [fresh[l] for l in loops]; first.(passed)]
    variant = _register_body_variant!(r, name, _TPL_BODY * "cell", names, body)
    return reconstruct(call; name = variant, bindings = merge!(bindings, Dict{String, ASTExpr}(passed)))
end

# `body` with each element of a `makearray` on its value path turned into a parameter,
# recorded in `elements`: the body of a call cannot build a `makearray`, its caller can.
function _pass_makearray_elements!(elements, body::ASTExpr, taken, memo)
    body isa OpExpr || return body
    return get!(memo, body) do
        if body.op == "index" && body.args[1] isa OpExpr && body.args[1].op == "makearray"
            p = "_element"
            while p in taken
                p *= "_"
            end
            push!(taken, p)
            push!(elements, p => body)
            VarExpr(p)
        elseif _tpl_is_call(body) || _is_elementwise_node(body)
            map_children(c -> _pass_makearray_elements!(elements, c, taken, memo), body)
        else
            body
        end
    end
end

# `e` with every array on its value path read at `cell`.
function _array_at_cell(r::_BodyArrayReader, cell::_BodyCell, e::ASTExpr, memo::IdDict)
    e = _reference_arrays_at_cell(r, cell, e, memo)
    return _map_elementwise_arrays(a -> _array_at_cell(r, cell, a, a), e)
end

# The element at `cell` of the array node `array`, gathered from `e`, which denotes it.
function _array_at_cell(r::_BodyArrayReader, cell::_BodyCell, array::OpExpr, e::OpExpr)
    slots = cell.faq.output_idx
    (slots === nothing || isempty(slots)) && _refuse_array_body(e)
    gathered = _nested_array_at_cell(
        cell.faq, array, cell.align, r.index_sets, r.derived_extents; shapes = n -> get(r.shapes, n, nothing)
    )
    return array === e ? gathered : reconstruct(gathered; args = ASTExpr[e; gathered.args[2:end]])
end
