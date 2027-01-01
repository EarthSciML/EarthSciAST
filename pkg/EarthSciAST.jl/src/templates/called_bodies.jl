# What the body of a called definition does with the call (esm-spec §9.6.3
# constraint 5): the three uses that are refused.
#
# "Captured names". A name a body spells that is neither a parameter nor a loop
# symbol the body binds is read in the component where the call stands. When
# that component declares it, and a node around the call binds it as a loop
# symbol, the expansion would read the loop index where the body names the
# variable. Such a document is refused with `operator_free_name_captured`. A
# free name that is not declared is the loop index of the caller, which a body
# may read.
#
# "Captured arguments". The reverse: a call passes a variable of its component
# for a parameter that the body reads inside a loop of that name, so the
# expansion would read the loop index where the call names the variable. Such a
# document is refused with `operator_argument_captured`. A name that a loop
# around the call binds is that loop's index, which a call may pass.
#
# "Calls in scalar fields". A parameter fills a scalar field when the body spells
# it there, or passes it on to a parameter that does. A call or any other
# expression node bound to it is refused with `operator_field_bound_to_call`: the
# field takes a literal, and a node is none, whatever its value.

"""
    _CalledReads

What the calls in a tree read, each name with the definition whose body spells
it. `free` holds the names that no loop of the tree binds; `captured` those that
a loop does bind, under `(loop, name)`. The loop is `nothing` when it has that
name, else the parameter of the enclosing definition that names it. `fields`
holds the parameters of the body the tree is that fill a scalar field, and
`calls` the references of the tree, each with the loop symbols around it.
"""
struct _CalledReads
    free::OrderedDict{String, String}
    captured::OrderedDict{Tuple{Union{Nothing, String}, String}, String}
    fields::Set{String}
    calls::Vector{Tuple{Any, Set{String}}}
end
_CalledReads() = _CalledReads(
    OrderedDict{String, String}(), OrderedDict{Tuple{Union{Nothing, String}, String}, String}(),
    Set{String}(), Tuple{Any, Set{String}}[]
)

"""
    _CalledBodies(named, owner)

Checks the calls that `named`, the registry of the component `owner`, resolves
([`_check_called_bodies`](@ref)). What a definition's body reads is computed
once.
"""
struct _CalledBodies
    named::AbstractDict
    owner::String
    fields_only::Bool
    bodies::Dict{String, _CalledReads}
    arguments::_CapturedArguments
    lowering::Union{Nothing, _Lowering}
end
_CalledBodies(named::AbstractDict, owner, lowering = nothing; fields_only = false) =
    _CalledBodies(
    named, String(owner), fields_only, Dict{String, _CalledReads}(), _CapturedArguments(named),
    lowering
)

# Refuse a call in the body of any definition, called or not, that is bound to a
# parameter which fills a scalar field.
function _check_definition_bodies(c::_CalledBodies)
    fields = _CalledBodies(c.named, c.owner, c.lowering; fields_only = true)
    return foreach(name -> _body_reads(fields, name), _key_names(c.named))
end

"""
    _check_called_bodies(c, tree, declared, scope)

Refuse `tree`, an expression or a field of a component that declares `declared`,
when a loop captures a declared name, whether the body or the call spells it, or
when a call is bound to a parameter which fills a scalar field.
"""
function _check_called_bodies(c::_CalledBodies, tree, declared, scope::String)
    reads = _called_reads(c, tree, nothing, scope)
    captured = reads.captured
    names = [name for (loop, name) in keys(captured) if loop === nothing && name in declared]
    isempty(names) || _refuse_free_name(scope, minimum(names), captured)
    for (call, bound) in reads.calls
        hit = _captured_argument(c.arguments, call, bound, declared)
        hit === nothing || _refuse_argument(scope, hit...)
    end
    return
end

function _refuse_free_name(scope, name, captured)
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

_refuse_argument(scope, name, definition, param) = throw(
    ExpressionTemplateError(
        ERROR_CODES.OPERATOR_ARGUMENT_CAPTURED,
        "$scope: the variable '$name' is passed for the parameter '$param' of definition " *
            "'$definition', whose body reads '$param' inside a loop over '$name', so the body " *
            "would read the loop index. Rename the loop or the variable " *
            "(esm-spec §9.6.3 constraint 5)"
    )
)

_refuse_field_node(scope, node, param, callee) = throw(
    ExpressionTemplateError(
        ERROR_CODES.OPERATOR_FIELD_BOUND_TO_CALL,
        "$scope: $(_node_text(node)) is bound to the parameter '$param' of " *
            "definition '$callee', which fills a scalar field, where only a literal may stand. " *
            "Write the literal in its place (esm-spec §9.6.3 constraint 5)"
    )
)

_node_text(node) = _is_apply_node(node) ? "a call of '$(_raw_get(node, "name"))'" :
    "an expression ('$(_raw_get(node, "op"))')"

# What the body of the definition `name` reads.
function _body_reads(c::_CalledBodies, name::String)
    return get!(c.bodies, name) do
        decl = _TemplateDecl(c.named[name])
        view = _BodyView(Set{String}(decl.params), Dict{String, Any}(), Dict{String, String}())
        reads = _called_reads(c, decl.body, view, "$(c.owner).operators.$name")
        _structural_walk!(reads.fields, decl.body, view.params, true; dense_bounds = false)
        c.fields_only && return reads
        for n in _raw_free_leaves!(Set{String}(), decl.body, _NO_LOOPS)
            n in view.params || occursin('.', n) || (reads.free[n] = name)
        end
        reads
    end
end

# Whether a rewrite may put a name or a number in the place of `node`, in a
# definition's body as it is written: a definition of its op has one for a body. Any
# other definition writes a reference, which stays a node.
function _may_become_leaf(node, L::_Lowering)
    op = _raw_get(node, "op")
    op isa AbstractString || return false
    scope = _definitions_in_scope(L)
    for rule in get(scope.by_operator, String(op), scope.rules)
        (_is_object(rule.body) || _is_array(rule.body)) && continue
        if rule.pattern isa AbstractString
            rule.pattern in rule.params && return true
            continue
        end
        _is_object(rule.pattern) || continue
        root = _raw_get(rule.pattern, "op")
        (root == op || (root isa AbstractString && root in rule.params)) && return true
    end
    return false
end

# What the references in `tree` read through the definitions they name. `bv`
# views `tree` as a body with its parameters, and is `nothing` for a component's
# field. `scope` names the tree in a refusal.
function _called_reads(c::_CalledBodies, tree, bv::Union{Nothing, _BodyView}, scope::String)
    out = _CalledReads()
    is_param(s) = bv !== nothing && s in bv.params
    capture!(loop, name, definition) = get!(out.captured, (loop, name), definition)
    _visit_in_loops(tree, bv) do n, bound
        _is_apply_node(n) || return
        callee = string(_raw_get(n, "name"))
        haskey(c.named, callee) || return
        push!(out.calls, (n, bound))
        inner = _body_reads(c, callee)
        bindings = _raw_get(n, "bindings")
        _is_object(bindings) || (bindings = Dict{String, Any}())
        for (param, given) in pairs(bindings)
            string(param) in inner.fields || continue
            if _is_object(given) && _raw_get(given, "op") != "apply_operator" && c.lowering !== nothing
                if c.fields_only
                    _may_become_leaf(given, c.lowering) && continue  # judged where it is used
                else
                    given, _ = _rewrite_to_fixpoint(given, c.lowering, scope; bv = bv)
                end
            end
            _is_object(given) &&
                _refuse_field_node(scope, given, param, callee)
            given isa AbstractString && is_param(given) && push!(out.fields, String(given))
        end
        for (name, definition) in inner.free
            if name in bound && !is_param(name)
                capture!(nothing, name, definition)
            else
                get!(out.free, name, definition)
            end
            foreach(s -> is_param(s) && capture!(s, name, definition), bound)
        end
        for ((loop, name), definition) in inner.captured
            if loop === nothing
                capture!(nothing, name, definition)
                continue
            end
            given = _raw_get(bindings, loop)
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
    _each_read(v -> _raw_free_leaves!(out, v, inner), x)
    return out
end

# Call `f` on each expression the raw node `x` holds, and on each name its `join`
# clauses read. Use _each for untyped collections so new foreach methods
# do not invalidate callers, and keep dictionary access dynamic.
function _each_read(f, x)
    for (k, v) in _dynamic(pairs, x)
        key = string(k)
        if _is_operand_field(x, key)
            _is_array(v) ? _each(f, v) : f(v)
        elseif key == "bindings" && _is_object(v)
            _each(f, _dynamic(values, v))
        elseif key == "ranges" && _is_object(v)
            # An entry is an index-set reference (no reads) or a list of bounds.
            _each(r -> _is_array(r) && _each(f, r), _dynamic(values, v))
        elseif key == "join" && _is_array(v)
            foreach(f, _raw_join_names(v))
        end
    end
    return
end

# The key columns and overlap envelope factors `join` clauses name.
function _raw_join_names(clauses)
    out = String[]
    add!(names) = _is_array(names) && append!(out, (String(n) for n in names if n isa AbstractString))
    for clause in clauses
        _is_object(clause) || continue
        on = _raw_get(clause, "on")
        _is_array(on) && _each(add!, on)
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
        _is_object(entries) && union!(out, _key_names(entries))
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
