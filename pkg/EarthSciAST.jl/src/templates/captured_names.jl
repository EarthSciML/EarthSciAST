# The free names of definition bodies that a loop around a call captures
# (esm-spec §9.6.3 constraint 5, "Captured names").
#
# A name a body spells that is neither a parameter nor a loop symbol the body
# binds is read in the component where the call stands. When that component
# declares it, and a node around the call binds it as a loop symbol, the
# expansion would read the loop index where the body names the variable. Such a
# document is refused with `operator_free_name_captured`. A free name that is not
# declared is the loop index of the caller, which a body may read.

"""
    _CalledReads

What the calls in a tree read, each name with the definition whose body spells
it. `free` holds the names that no loop of the tree binds; `captured` those that
a loop does bind, under `(loop, name)`. The loop is `nothing` when it has that
name, else the parameter of the enclosing definition that names it.
"""
struct _CalledReads
    free::OrderedDict{String, String}
    captured::OrderedDict{Tuple{Union{Nothing, String}, String}, String}
end
_CalledReads() = _CalledReads(
    OrderedDict{String, String}(), OrderedDict{Tuple{Union{Nothing, String}, String}, String}()
)

"""
    _CapturedNames(named)

Checks the calls that `named`, one component's registry, resolves
([`_check_captured_names`](@ref)). What a definition's body reads is computed
once.
"""
struct _CapturedNames
    named::AbstractDict
    bodies::Dict{String, _CalledReads}
end
_CapturedNames(named::AbstractDict) = _CapturedNames(named, Dict{String, _CalledReads}())

"""
    _check_captured_names(c, tree, declared, scope)

Refuse `tree`, an expression or a field of a component that declares `declared`,
when a loop captures a declared name.
"""
function _check_captured_names(c::_CapturedNames, tree, declared, scope::String)
    captured = _called_reads(c, tree, nothing).captured
    names = [name for (loop, name) in keys(captured) if loop === nothing && name in declared]
    isempty(names) && return
    name = minimum(names)
    throw(
        ExpressionTemplateError(
            ERROR_CODES.OPERATOR_FREE_NAME_CAPTURED,
            "$scope: the body of definition '$(captured[(nothing, name)])' reads the variable " *
                "'$name', and a loop over '$name' is around the call, so the body would read " *
                "the loop index. Rename the loop, or pass the variable as a parameter " *
                "(esm-spec §9.6.3 constraint 5)"
        )
    )
end

# What the body of the definition `name` reads.
function _body_reads(c::_CapturedNames, name::String)
    return get!(c.bodies, name) do
        decl = _TemplateDecl(c.named[name])
        view = _BodyView(Set{String}(decl.params), Dict{String, Any}(), Dict{String, String}())
        reads = _called_reads(c, decl.body, view)
        for n in _raw_free_leaves!(Set{String}(), decl.body, _NO_LOOPS)
            n in view.params || occursin('.', n) || (reads.free[n] = name)
        end
        reads
    end
end

# What the references in `tree` read through the definitions they name. `bv`
# views `tree` as a body with its parameters, and is `nothing` for a component's
# field.
function _called_reads(c::_CapturedNames, tree, bv::Union{Nothing, _BodyView})
    out = _CalledReads()
    is_param(s) = bv !== nothing && s in bv.params
    capture!(loop, name, definition) = get!(out.captured, (loop, name), definition)
    _visit_in_loops(tree, bv) do n, bound
        _is_apply_node(n) || return
        callee = string(_raw_get(n, "name"))
        haskey(c.named, callee) || return
        inner = _body_reads(c, callee)
        for (name, definition) in inner.free
            if name in bound && !is_param(name)
                capture!(nothing, name, definition)
            else
                get!(out.free, name, definition)
            end
            foreach(s -> is_param(s) && capture!(s, name, definition), bound)
        end
        bindings = _raw_get(n, "bindings")
        for ((loop, name), definition) in inner.captured
            if loop === nothing
                capture!(nothing, name, definition)
                continue
            end
            given = _is_object(bindings) ? _raw_get(bindings, loop) : nothing
            given isa AbstractString || continue
            if is_param(given)
                capture!(String(given), name, definition)
            elseif given == name
                capture!(nothing, name, definition)
            end
        end
    end
    return out
end

# Add to `out` the names a raw expression reads and does not bind itself: its
# variable leaves, and the `join` key columns and overlap envelope factors, which
# name variables as a leaf does. A binding value of a nested reference is a read.
# The raw form of `_tpl_free_leaves` and `_tpl_free_join_names`.
function _raw_free_leaves!(out::Set{String}, x, bound::Set{String})
    if x isa AbstractString
        x in bound || push!(out, String(x))
        return out
    end
    _is_object(x) && _raw_get(x, "op") isa AbstractString || return out
    inner = _names_bound_in(x, bound, nothing)
    read!(v) = _raw_free_leaves!(out, v, inner)
    for (k, v) in pairs(x)
        key = string(k)
        if _is_operand_field(x, key)
            _is_array(v) ? foreach(read!, v) : read!(v)
        elseif key == "bindings" && _is_object(v)
            foreach(read!, values(v))
        elseif key == "ranges" && _is_object(v)
            # An entry is an index-set reference (no reads) or a list of bounds.
            foreach(r -> _is_array(r) && foreach(read!, r), values(v))
        elseif key == "join" && _is_array(v)
            foreach(n -> n in inner || push!(out, n), _raw_join_names(v))
        end
    end
    return out
end

# The key columns and overlap envelope factors `join` clauses name.
function _raw_join_names(clauses)
    out = String[]
    add!(names) = _is_array(names) && append!(out, (String(n) for n in names if n isa AbstractString))
    for clause in clauses
        _is_object(clause) || continue
        on = _raw_get(clause, "on")
        _is_array(on) && foreach(add!, on)
        overlap = _raw_get(clause, "overlap")
        _is_object(overlap) && foreach(k -> add!(_raw_get(overlap, k)), ("src_env", "tgt_env"))
    end
    return out
end

# The variables, species and parameters the raw component `comp` declares.
function _declared_names(comp)
    out = Set{String}()
    for block in ("variables", "species", "parameters")
        entries = _raw_get(comp, block)
        _is_object(entries) && union!(out, string.(keys(entries)))
    end
    return out
end

# The names `comp` ("") and each of its subsystems declare, by path.
function _declared_names_by_path(comp, path::String = "", out = Dict{String, Set{String}}())
    out[path] = _declared_names(comp)
    subs = _raw_get(comp, "subsystems")
    for (k, sub) in pairs(_is_object(subs) ? subs : Dict{String, Any}())
        _is_object(sub) || continue
        _declared_names_by_path(sub, isempty(path) ? string(k) : "$path.$(k)", out)
    end
    return out
end
