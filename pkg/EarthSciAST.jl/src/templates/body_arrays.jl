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
    shapes::Any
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
    shapes(name) = haskey(model.variables, name) ? model.variables[name].shape : nothing
    r = _BodyArrayReader(
        tt, _ElementwiseContext(tt.reg), index_sets, derived_extents, shapes,
        Dict{String, Any}(), Dict{String, String}(), IdDict{OpExpr, ASTExpr}()
    )
    map_expressions!(e -> _read_reference_arrays(r, e), model)
    return model
end

# `params` are the parameters of the definition whose body `e` is in.
function _read_reference_arrays(r::_BodyArrayReader, e::ASTExpr, params::Vector{String} = String[])
    e isa OpExpr || return e
    return get!(r.memo, e) do
        n = map_children(c -> _read_reference_arrays(r, c, params), e)
        _tpl_is_call(n) &&
            return _reference_with_read_body(r, _instance_with_body_arrays(r, n, params))
        (_is_faq_op(n.op) && n.expr_body !== nothing) || return n
        cell = _BodyCell(n)
        memo = IdDict{OpExpr, ASTExpr}()
        body = _reference_arrays_at_cell(r, cell, n.expr_body, memo)
        filt = n.filter === nothing ? nothing : _reference_arrays_at_cell(r, cell, n.filter, memo)
        (body === n.expr_body && filt === n.filter) ? n : reconstruct(n; expr_body = body, filter = filt)
    end
end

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
const _BodyReads = @NamedTuple{
    computes::Bool, value::Set{String}, extents::Set{String}, in_faq::Set{String}, bounds::Set{String},
}
_no_body_reads() = _BodyReads((false, Set{String}(), Set{String}(), Set{String}(), Set{String}()))

function _body_reads(r::_BodyArrayReader, name::AbstractString)::_BodyReads
    return get!(r.reads, String(name)) do
        t = _ew_template(r.ctx, name)
        t === nothing && return _no_body_reads()
        params, body = t
        _, value, extents, in_faq, bounds = out = _no_body_reads()
        computes = Ref(false)
        seen = Set{Tuple{UInt, Bool, UInt}}()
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
        # `val`: on the value path of the body; `faq`: the one whose value path this is.
        function walk(e, val, faq, bound)
            if e isa VarExpr
                (e.name in params && !(e.name in bound)) || return
                val && push!(value, e.name)
                faq === nothing || push!(in_faq, e.name)
                return
            end
            e isa OpExpr || return
            if isempty(bound)
                key = (objectid(e), val, faq === nothing ? UInt(0) : objectid(faq))
                key in seen && return
                push!(seen, key)
            end
            if _tpl_is_call(e)
                inner = _body_reads(r, e.name)
                computes[] |= val && inner.computes
                inner.computes && faq !== nothing && bounded_by!(bounds, faq)
                for (p, v) in something(e.bindings, ())
                    read = p in inner.value
                    walk(v, val && read, p in inner.in_faq ? e : (read ? faq : nothing), bound)
                    v isa VarExpr && v.name in params || continue
                    p in inner.extents && val && push!(extents, v.name)
                    (p in inner.bounds || (p in inner.extents && faq !== nothing)) && push!(bounds, v.name)
                end
            elseif _is_elementwise_node(e)
                foreach(a -> walk(a, val, faq, bound), e.args)
            else
                if _is_array_node(e)
                    computes[] |= val
                    val && bounded_by!(extents, e)
                    faq === nothing || foreach(n -> bounded_by!(bounds, n), (e, faq))
                end
                own = _is_faq_op(e.op) ? _faq_bound(e, bound) : bound
                in_body(c) = _is_faq_op(e.op) && (c === e.expr_body || c === e.filter)
                foreach_child(c -> walk(c, false, in_body(c) ? e : nothing, own), e)
            end
            return
        end
        walk(body, true, nothing, Set{String}())
        _BodyReads((computes[], value, extents, in_faq, bounds))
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

# `call`, or its instance holding each array bound to a parameter that a `faq` of the
# definition combines elementwise, and each number that such a read depends on.
function _instance_with_body_arrays(r::_BodyArrayReader, call::OpExpr, params)
    call.bindings === nothing && return call
    reads = _body_reads(r, call.name)
    S = Set{String}(
        p for (p, v) in call.bindings if
            (p in reads.in_faq && _is_array_valued(r, v)) || (p in reads.bounds && v isa IntExpr)
    )
    isempty(S) && return call
    names = Dict{String, Set{String}}(p => _tpl_free_leaves(v) for (p, v) in call.bindings)
    call = _tpl_substituted_call(r.tt, call, S, names, Set{String}(), params)
    # A value substituted beside another may bring its own.
    return _instance_with_body_arrays(r, call, params)
end

# `call` re-pointed at the variant of its definition whose own `faq`s read their arrays
# at the cell.
function _reference_with_read_body(r::_BodyArrayReader, call::OpExpr)
    name = String(call.name)
    variant = get!(r.read_bodies, name) do
        t = _ew_template(r.ctx, name)
        t === nothing && return name
        body = _read_reference_arrays(r, t[2], t[1])
        body = _cell_read_nested_producers(
            body, IdDict{OpExpr, ASTExpr}(), r.index_sets, r.derived_extents; shapes = r.shapes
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
        cell.faq, array, cell.align, r.index_sets, r.derived_extents; shapes = r.shapes
    )
    return array === e ? gathered : reconstruct(gathered; args = ASTExpr[e; gathered.args[2:end]])
end
