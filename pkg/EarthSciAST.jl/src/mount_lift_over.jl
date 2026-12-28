using OrderedCollections: OrderedSet

# esm-spec §4.7: rewrite a resolved mounted component over the mounting
# document's extra axes, before coercion. The result is ordinary ESM.
function _read_mount_lift_axes(raw, where)
    raw === missing && return nothing
    valid = raw isa AbstractVector && !isempty(raw) &&
        all(a -> a isa AbstractString && !isempty(a), raw) && allunique(raw)
    valid || throw(
        SubsystemRefError(
            "$where: `lift_over` must be a non-empty array of distinct index-set names";
            code = ERROR_CODES.LIFT_OVER_INVALID
        )
    )
    return String[a for a in raw]
end

function _mount_lift_fail(where, reason)
    throw(SubsystemRefError("$where: `lift_over` $reason"; code = ERROR_CODES.LIFT_OVER_UNSUPPORTED))
end

function _mount_lift_axis_size(sets, axis, env)
    decl = _raw_get(sets, axis, nothing)
    decl isa IndexSet && return decl.size
    return _raw_get(fold_mount_contribution(decl, env), "size", nothing)
end

function _apply_mount_lift(component, raw_axes, leaf_sets, host_sets, env, where; lifted_siblings = Set{String}(), self_name = nothing)
    axes = _read_mount_lift_axes(raw_axes, where)
    axes === nothing && return component
    for axis in axes
        _raw_haskey(leaf_sets, axis) && throw(
            SubsystemRefError(
                "$where: `lift_over` names '$axis', an index set of the mounted component";
                code = ERROR_CODES.LIFT_OVER_INVALID
            )
        )
    end
    for axis in axes
        _raw_haskey(host_sets, axis) || throw(
            SubsystemRefError(
                "$where: `lift_over` names '$axis', which the mounting document has not declared";
                code = ERROR_CODES.UNDEFINED_INDEX_SET
            )
        )
    end

    # References are NOT expanded (§4.7 item 3 fixes what a reference
    # denotes, its expansion, not that the lift must write it). Each reference
    # the lift meets keeps its call: a definition whose body reads no column of
    # the component keeps its name and gets its arguments read at the cell, and
    # one that does gets a lifted twin in the component's `operators` block
    # (`_lift_reference`). Only a reference the twin construction cannot read
    # is expanded where it stands. Shapes and equation targets are inferred on
    # the expanded image, which is what the reference denotes.
    name = "__lift_over"
    doc = OrderedDict{String, Any}("models" => OrderedDict{String, Any}(name => component))
    expanded = expand_document(doc)["models"][name]
    shapes, expanded_equations = _mount_lift_shapes(expanded)
    _refuse_lifted_reads(component, lifted_siblings, where, self_name)
    lifted = _to_ordered(component)::OrderedDict{String, Any}
    _, equations = _mount_lift_shapes(lifted)
    registry = _component_templates(lifted)
    sizes = Dict{String, Any}()
    axis_size(axis) = get!(() -> _mount_lift_axis_size(host_sets, axis, env), sizes, axis)
    fixed_parameters = Set{String}()

    _mount_lift_systems(lifted) do system, path
        for key in ("discrete_events", "continuous_events", "events", "reactions")
            value = get(system, key, nothing)
            value === nothing && continue
            key == "reactions" && value isa AbstractVector && isempty(value) && continue
            _mount_lift_fail(where, "does not lift `$key` in system '$path'")
        end
        delete!(system, "tests")
        delete!(system, "examples")
        # `_var` has the lift axes too (esm-spec §4.7, item 1).
        placeholder = get(system, "placeholder", nothing)
        placeholder === nothing || (placeholder["shape"] = vcat(axes, placeholder["shape"]))
        for (name, decl) in pairs(get(system, "variables", OrderedDict()))
            key = _mount_lift_key(path, name)
            get(decl, "type", nothing) == "parameter" && !haskey(decl, "update") &&
                push!(fixed_parameters, key)
            decl["shape"] = vcat(axes, shapes[key])
            default = get(decl, "default", nothing)
            default isa AbstractVector || continue
            for axis in Iterators.reverse(axes)
                n = axis_size(axis)
                n isa Integer && !(n isa Bool) && n >= 0 ||
                    _mount_lift_fail(where, "cannot replicate the array default of '$key' over '$axis' without a folded integer size")
                default = fill(default, n)
            end
            decl["default"] = default
        end
    end

    stored_variables = copy(fixed_parameters)
    for (path, eq) in equations
        rhs = eq["rhs"]
        target, kind = _mount_lift_target(eq["lhs"], rhs)
        kind == "D" || continue
        key = _mount_lift_resolve(shapes, path, target)
        key === nothing && continue
        if _lift_op(rhs) == "faq"
            # Explicit output ranges become the derivative LHS ranges after lifting.
            # A partial state layout may lack slots even within the declared axes.
            outputs = _lift_outputs(rhs)
            shape = shapes[key]
            isempty(outputs) || (
                length(outputs) == length(shape) &&
                    all(((loop, axis),) -> _lift_from(rhs, loop) == axis, zip(outputs, shape))
            ) || continue
        end
        push!(stored_variables, key)
    end
    # The two storage sets also identify the reference cache contexts.
    length(stored_variables) == length(fixed_parameters) && (stored_variables = fixed_parameters)
    refs = isempty(registry) ? nothing : _LiftRefs(registry, OrderedDict{String, Any}(), Dict{Any, Any}(), length(axes), where, axes, fixed_parameters)

    task_local_storage(_LIFT_REFS_KEY, refs) do
        for ((path, eq), (_, expanded_eq)) in zip(equations, expanded_equations)
            # During initialization, state values may still need to be defined.
            stored = _lift_op(eq["lhs"]) == "ic" ? fixed_parameters : stored_variables
            _mount_lift_equation!(eq, expanded_eq["rhs"], path, shapes, leaf_sets, axes, axis_size, where; refs, stored_variables = stored)
        end
    end
    if refs !== nothing && !isempty(refs.added)
        _lift_prune_twins!(lifted, refs)
        ops = lifted["operators"]
        for (k, v) in refs.added
            ops[k] = v
        end
    end
    return lifted
end

function _mount_lift_systems(f, system, path = "")
    f(system, path)
    for (name, child) in pairs(get(system, "subsystems", OrderedDict()))
        _mount_lift_systems(f, child, _mount_lift_key(path, name))
    end
    return nothing
end

_mount_lift_key(path, name) = isempty(path) ? String(name) : "$path.$name"

function _mount_lift_resolve(shapes, path, name)
    prefix = path
    while !isempty(prefix)
        key = _mount_lift_key(prefix, name)
        haskey(shapes, key) && return key
        parts = rsplit(prefix, '.'; limit = 2)
        prefix = length(parts) == 2 ? first(parts) : ""
    end
    return haskey(shapes, name) ? String(name) : nothing
end

_lift_op(e) = _raw_get(e, "op", "")
_lift_output_slots(e) = _raw_get(e, "output_idx", Any[])
_lift_outputs(e) = String[s for s in _lift_output_slots(e) if s isa AbstractString]
_lift_ranges(e) = _raw_get(e, "ranges", OrderedDict{String, Any}())
_lift_from(e, loop) = _raw_get(get(_lift_ranges(e), loop, nothing), "from", nothing)

function _mount_lift_target(lhs, rhs)
    lhs isa AbstractString && return (String(lhs), "")
    op = _lift_op(lhs)
    args = _raw_get(lhs, "args", [])
    if op == "index" && length(args) > 1 && all(a -> a isa AbstractString, args) &&
            _lift_op(rhs) == "faq" && args[2:end] == _lift_outputs(rhs)
        return (String(first(args)), "indexed")
    end
    if op in ("D", "ic") && length(args) == 1 && only(args) isa AbstractString
        (op == "ic" || _raw_get(lhs, "wrt", "t") == "t") && return (String(only(args)), op)
    end
    return (nothing, "")
end

# Infer undeclared shapes bottom up from named FAQ output loops and the
# ordered union of the axes read by elementwise expressions (§4.3.4).
function _mount_lift_shapes(component)
    pending = Dict{String, Union{Nothing, Vector{String}}}()
    equations = Tuple{String, Any}[]
    _mount_lift_systems(component) do system, path
        for (name, decl) in pairs(get(system, "variables", OrderedDict()))
            axes = _raw_get(decl, "shape", nothing)
            pending[_mount_lift_key(path, name)] = axes === nothing ? nothing : String[a for a in axes]
        end
        # `_var` has the shape its declaration gives it (esm-spec §6.4).
        placeholder = get(system, "placeholder", nothing)
        placeholder === nothing ||
            (pending[_mount_lift_key(path, PLACEHOLDER_VAR)] = String[a for a in placeholder["shape"]])
        for eq in get(system, "equations", [])
            push!(equations, (path, eq))
        end
    end
    defined = Set{String}()
    for (path, eq) in equations
        target, _ = _mount_lift_target(get(eq, "lhs", nothing), get(eq, "rhs", nothing))
        target === nothing && continue
        key = _mount_lift_resolve(pending, path, target)
        key === nothing || push!(defined, key)
    end
    for key in keys(pending)
        if pending[key] === nothing && !(key in defined)
            pending[key] = String[]
        end
    end
    while true
        changed = false
        for (path, eq) in equations
            target, _ = _mount_lift_target(get(eq, "lhs", nothing), get(eq, "rhs", nothing))
            target === nothing && continue
            key = _mount_lift_resolve(pending, path, target)
            (key === nothing || pending[key] !== nothing) && continue
            shape = String[]
            if _mount_lift_span!(shape, get(eq, "rhs", nothing), path, pending)
                pending[key] = shape
                changed = true
            end
        end
        changed || break
    end
    return Dict{String, Vector{String}}(k => something(s, String[]) for (k, s) in pending), equations
end

function _mount_lift_span!(shape, e, path, shapes)
    if e isa AbstractString
        key = _mount_lift_resolve(shapes, path, e)
        key === nothing && return true
        axes = shapes[key]
        axes === nothing && return false
        union!(shape, axes)
    elseif _lift_op(e) == "faq"
        for loop in _lift_outputs(e)
            axis = _lift_from(e, loop)
            axis === nothing && return false
            axis in shape || push!(shape, axis)
        end
    elseif _is_scalar_op(_lift_op(e)) || _lift_op(e) == "broadcast"
        return all(a -> _mount_lift_span!(shape, a, path, shapes), _raw_get(e, "args", []))
    end
    return true
end

function _mount_lift_names!(names, node, seen = IdDict{Any, Nothing}())
    if node isa AbstractString
        push!(names, node)
    elseif node isa Union{AbstractDict, AbstractVector}
        haskey(seen, node) && return names
        seen[node] = nothing
        if node isa AbstractDict
            union!(names, keys(_lift_ranges(node)))
        end
        for child in values(node)
            _mount_lift_names!(names, child, seen)
        end
    end
    return names
end

_lift_range(axis) = OrderedDict{String, Any}("from" => axis)
_lift_index(base, indices) = OrderedDict{String, Any}("op" => "index", "args" => Any[base, indices...])
_lift_faq(body, output, ranges) = OrderedDict{String, Any}(
    "op" => "faq", "args" => Any[], "expr" => body, "output_idx" => output, "ranges" => ranges
)
_lift_expr(op, args...) = OrderedDict{String, Any}("op" => op, "args" => Any[args...])

"""
    _LiftPlacement

Where the lift axes are in the arrays that an operator model's equations read for
one state (esm-spec §6.4, "Axes of `_var`"). `axes` gives, for each name that has
some of them, one entry per axis of its array, in order: `k` for the `k`-th axis
the name has in the component, `-k` for the `k`-th lift axis. Every other name is
read on its own axes. `foreign` is those of `axes` that another component
declares: a gather of one has a subscript for every axis, and stands as authored.

A mounted component has no placement: every variable of it has the lift axes in
front.
"""
struct _LiftPlacement
    axes::Dict{String, Vector{Int}}
    foreign::Set{String}
    placeholder_rank::Union{Nothing, Int}
end

struct _MountLiftCell
    shapes::Dict{String, Vector{String}}
    path::String
    lift_loops::Vector{String}
    own_loops::Vector{String}
    at::Dict{String, String}
    where::String
    index_sets
    output_faq
    refs::Any                   # `_LiftRefs`, or nothing: references are then refused
    params::Set{String}         # inside a lifted twin's body: its array parameters read at the cell
    value_params::Set{String}   # scalar formals are distinct from caller loops
    ctx::Any                    # inside a lifted twin's body: its `_LiftBodyCtx`; nothing in an equation
    stored_variables::Set{String}
    placement::Union{Nothing, _LiftPlacement}
    target::String              # the variable the equation defines, whose axes the result has
end

function _mount_lift_cell(
        shapes, path, lift_loops, own_loops, own_axes, where, index_sets, output_faq = nothing;
        refs = nothing, params = Set{String}(), value_params = Set{String}(), ctx = nothing,
        stored_variables, placement = nothing, target = ""
    )
    return _MountLiftCell(
        shapes, path, lift_loops, own_loops, Dict{String, String}(zip(own_axes, own_loops)),
        where, index_sets, output_faq, refs, params, value_params, ctx, stored_variables,
        placement, target
    )
end

_lift_is_foreign(cell, name) = cell.placement !== nothing && name in cell.placement.foreign

# One item for each axis of the array of `key`, in its order, from one for each
# lift axis and one for each axis `key` has in the component.
function _lift_place(cell, key, lifted, own)
    cell.placement === nothing && return vcat(lifted, own)
    at = get(cell.placement.axes, key, nothing)
    at === nothing && return own
    count(>(0), at) == length(own) || _mount_lift_fail(
        cell.where, "cannot read '$key', which has $(count(>(0), at)) axes here, with $(length(own)) subscripts"
    )
    return [k > 0 ? own[k] : lifted[-k] for k in at]
end

# Whether the array of `key` has a lift axis.
_lift_has_axes(cell, key) = cell.placement === nothing || haskey(cell.placement.axes, key)

# Whether the `index` arguments `args` read a lifted array at the cell.
function _lift_reads_cell(cell, args)
    n = length(cell.lift_loops)
    first(args) isa AbstractString || return false
    cell.placement === nothing && return length(args) > n && args[2:(n + 1)] == cell.lift_loops
    return n > 0 && all(in(@view(args[2:end])), cell.lift_loops)
end

function _lift_var(cell, name, bound)
    (name isa AbstractString && !(name in bound)) || return nothing
    name in cell.value_params && return nothing
    name in cell.params && return String(name)
    return _mount_lift_resolve(cell.shapes, cell.path, name)
end

function _lift_gather(cell, name, key)
    # A per-column scalar parameter of an all-columns twin, passed as an array
    # over the lift axes (`_lift_all_node`).
    cell.ctx !== nothing && key in cell.ctx.colparams && return _lift_index(name, cell.lift_loops)
    key in cell.params && _mount_lift_fail(cell.where, "cannot read the array parameter '$name' elementwise in a lifted definition")
    own = String[]
    for axis in cell.shapes[key]
        loop = get(cell.at, axis, nothing)
        loop === nothing && _mount_lift_fail(cell.where, "cannot read '$name' without a result loop over '$axis'")
        push!(own, loop)
    end
    indices = _lift_place(cell, key, cell.lift_loops, own)
    return isempty(indices) ? name : _lift_index(name, indices)
end

const _MOUNT_LIFT_VALUE_KEYS = ("args", "expr", "filter", "key", "lower", "upper")
const _MOUNT_LIFT_FAQ_KEYS = ("expr", "filter", "key")
const _MOUNT_LIFT_SHAPE_OPS = _ops_with(:shape_remap)

function _lift_bound(node, bound)
    inner = Set{String}(bound)
    for loop in keys(_lift_ranges(node))
        push!(inner, String(loop))
    end
    union!(inner, _lift_outputs(node))
    var = _lift_op(node) == "integral" ? _raw_get(node, "var", nothing) : nothing
    var isa AbstractString && push!(inner, var)
    return inner
end

function _lift_reads_component(cell, e, bound)
    if e isa AbstractString
        return _lift_var(cell, e, bound) !== nothing
    elseif e isa AbstractVector
        return any(a -> _lift_reads_component(cell, a, bound), e)
    elseif e isa AbstractDict
        if _is_apply_node(e)
            any(v -> _lift_reads_component(cell, v, bound), values(_raw_get(e, "bindings", OrderedDict()))) && return true
            refs = cell.refs
            name = string(_raw_get(e, "name", ""))
            return refs === nothing || !haskey(refs.registry, name) || _lift_def_reads(cell, name, bound)
        end
        inner = _lift_bound(e, bound)
        return any(
            k -> _lift_reads_component(cell, get(e, k, nothing), inner),
            (_MOUNT_LIFT_VALUE_KEYS..., "values")
        )
    end
    return false
end

function _lift_at_cell(cell, e, bound = Set{String}(), memo = IdDict{Any, Any}())
    if e isa AbstractString
        key = _lift_var(cell, e, bound)
        return key === nothing ? e : _lift_gather(cell, e, key)
    elseif e isa AbstractVector
        return Any[_lift_at_cell(cell, a, bound, memo) for a in e]
    elseif e isa AbstractDict
        return get!(() -> _lift_expr_node(cell, e, bound, memo), memo, e)
    end
    return e
end

_is_const_array(e) =
    e isa AbstractDict && _lift_op(e) == "const" && get(e, "value", nothing) isa AbstractVector

# The top-level models that are mount edges carrying `lift_over`.
_lifted_models(models) = Set{String}(
    String(name) for (name, edge) in models
        if edge isa AbstractDict && haskey(edge, "ref") && haskey(edge, "lift_over")
)

# Refuse a lifted component that reads another lifted one by name (esm-spec §4.7
# "Sibling reads"). The rewrite sees one component, so it would leave the read on
# the subscripts of one column, which name no element of the lifted variable.
function _refuse_lifted_reads(component, lifted, where, self_name)
    isempty(lifted) && return
    definitions = get(component, "operators", Dict())
    templates = _TplTable(definitions)
    function visit(model)
        own = model.subsystems
        visited = Set{String}()
        function check(ref)
            (occursin('.', ref) && !any(isspace, ref)) || return
            other = first(eachsplit(ref, '.'))
            other != self_name && other in lifted && !haskey(own, other) && _mount_lift_fail(
                where, "cannot read '$ref' of the lifted sibling '$other' by name; " *
                    "map it to a parameter with a `variable_map`"
            )
            return
        end
        function walk(e)
            if e isa VarExpr
                check(e.name)
            elseif e isa OpExpr
                if _tpl_is_call(e)
                    foreach(walk, e.args)
                    for (key, binding) in pairs(something(e.bindings, Dict()))
                        _tpl_reads_binding(templates, e, key) && walk(binding)
                    end
                else
                    foreach_child(walk, e)
                end
                for clause in something(e.join, [])
                    if clause isa _OverlapJoinSpec
                        foreach(check, clause.src_env)
                        foreach(check, clause.tgt_env)
                    else
                        for (left, right) in clause
                            check(left)
                            check(right)
                        end
                    end
                end
                if _tpl_is_call(e) && haskey(definitions, e.name) && !(e.name in visited)
                    push!(visited, e.name)
                    walk(expression_from_json(definitions[e.name]["body"]))
                end
            end
            return
        end
        foreach_expression(model; subsystems = false) do expr, path, _
            startswith(path, "/tests/") || walk(expr)
        end
        variables = model isa Model ? model.variables : Dict()
        for variable in values(variables), rule in something(variable.update, [])
            rule.handler === nothing && continue
            foreach(check, something(rule.handler.read_vars, []))
            foreach(check, something(rule.handler.read_params, []))
        end
        for sub in values(own)
            sub isa Model && visit(sub)
        end
        return
    end
    visit(haskey(component, "species") ? coerce_reaction_system(component) : coerce_model(component))
    return
end

# Refuse a lifted component that reads the bare array of a component that is not
# lifted (esm-spec §4.7 "Sibling reads"): it would stand whole in an equation for
# one element. `_apply_mount_lift` refuses a read of a lifted one.
function _refuse_sibling_reads(models, lifted)
    siblings = Dict{String, Dict{String, Vector{String}}}()
    for name in sort!(collect(lifted))
        component = models[name]
        where = "model '$name'"
        subsystems = get(component, "subsystems", nothing)
        own = subsystems isa AbstractDict ? Set{String}(_key_names(subsystems)) : Set{String}()
        function parts(read)
            (occursin('.', read) && !any(isspace, read)) || return nothing
            other, variable = String.(split(read, '.'; limit = 2))
            return other == name || other in own ? nothing : (other, variable)
        end
        # A reference the lift kept stands for its expansion.
        doc = OrderedDict{String, Any}("models" => OrderedDict{String, Any}(name => component))
        _, equations = _mount_lift_shapes(expand_document(doc)["models"][name])
        for (_, eq) in equations, read in _lift_bare_reads!(OrderedSet{String}(), get(eq, "rhs", nothing), false)
            p = parts(read)
            (p !== nothing && get(models, first(p), nothing) isa AbstractDict) || continue
            shapes = get!(() -> first(_mount_lift_shapes(models[first(p)])), siblings, first(p))
            isempty(get(shapes, last(p), String[])) || _mount_lift_fail(
                where, "cannot read the whole array '$read' by its bare name; read it through " *
                    "`index`, or map it to a parameter with a `variable_map`"
            )
        end
    end
    return
end

# The names an equation for one element reads without a subscript. `whole` says
# that the operator around `e` reads it as an array.
function _lift_bare_reads!(out, e, whole, visited = IdDict{Any, UInt8}())
    if e isa AbstractString
        whole || push!(out, e)
        return out
    end
    e isa AbstractDict || return out
    flag = whole ? 0x02 : 0x01
    seen = get(visited, e, 0x00)
    iszero(seen & flag) || return out
    visited[e] = seen | flag
    op = _lift_op(e)
    if op == "faq"
        for key in ("expr", "filter", "key")
            _lift_bare_reads!(out, _raw_get(e, key, nothing), false, visited)
        end
    elseif op == "makearray"
        _each(v -> _lift_bare_reads!(out, v, whole, visited), _raw_get(e, "values", []))
    elseif !isempty(op)
        elementwise = op == "broadcast" || _is_scalar_op(op)
        for (i, arg) in enumerate(_raw_get(e, "args", []))
            _lift_bare_reads!(out, arg, op == "index" ? i == 1 : whole || !elementwise, visited)
        end
    end
    return out
end

function _lift_expr_node(cell, node, bound, memo)
    op = _lift_op(node)
    if op == "index"
        args = get(node, "args", [])
        isempty(args) && return node
        base = first(args)
        indices = Any[_lift_at_cell(cell, i, bound, memo) for i in @view(args[2:end])]
        if _is_apply_node(base) && cell.refs !== nothing && cell.ctx !== nothing
            # An element of an array-valued reference inside a twin's body: a
            # column whose arguments do not depend on the reading element is
            # a parameter of the twin, bound by its caller to the reference
            # lifted over every column (`_lift_reference_all`), so it is
            # evaluated once per right-hand side rather than once per element
            # that reads it.
            hv = _lift_reference_all(cell, base, bound, memo)
            if hv !== nothing
                out = copy(node)
                out["args"] = Any[hv, cell.lift_loops..., indices...]
                return out
            end
        end
        if _is_apply_node(base) && cell.refs !== nothing
            # Retain the call if it can return the cell's column. Otherwise
            # read the expansion with the same rules as an authored base.
            call = _try_lift_reference_call(cell, base, bound, memo, true)
            if call !== nothing
                out = copy(node)
                out["args"] = Any[call, indices...]
                return out
            end
            base = _expand_all(base, cell.refs.registry, cell.refs.where)
        end
        distributed = _lift_distribute_index(cell, base, @view(args[2:end]), bound)
        distributed === nothing || return _lift_at_cell(cell, distributed, bound, memo)
        # esm-spec §4.7 item 2: `index(E, s…)` at the cell is `E` with this
        # cell's inputs, indexed on `E`'s own axes (`_lift_read_array`). An
        # array over the lift axes then its own (a component variable, or an
        # array written in a twin's body that does not depend on the reading
        # element) keeps the direct form `index(v, q…, s…)`.
        read = _lift_read_array(cell, base, bound, memo; indices = length(indices))
        out = copy(node)
        out["args"] = read isa _LiftColumns ? _lift_column_args(cell, read.base, indices, bound) :
            Any[read, indices...]
        return out
    elseif op == "faq"
        return _lift_nested_faq(cell, node, bound)
    elseif op == "makearray"
        return _lift_nested_makearray(cell, node, bound)
    elseif op in ("apply_operator", "apply_expression_template")
        return _lift_reference(cell, node, bound, memo)
    elseif op in _MOUNT_LIFT_SHAPE_OPS
        _lift_reads_component(cell, node, bound) &&
            _mount_lift_fail(cell.where, "cannot read whole-array `$op` of a component variable per cell")
        return node
    elseif isempty(op)
        return node
    end
    _is_const_array(node) && _mount_lift_fail(
        cell.where, "cannot read an array constant in a value position per cell: the lifted " *
            "equation computes one element and nothing says which"
    )
    out = copy(node)
    inner = _lift_bound(node, bound)
    # An elementwise operator reads its operand at the cell; any other operator
    # says itself how it reads an array.
    takes_whole = op != "broadcast" && !_is_scalar_op(op)
    for key in _MOUNT_LIFT_VALUE_KEYS
        haskey(node, key) || continue
        out[key] = if takes_whole && key == "args"
            Any[_is_const_array(a) ? a : _lift_at_cell(cell, a, inner, memo) for a in node[key]]
        else
            _lift_at_cell(cell, node[key], inner, memo)
        end
    end
    return out
end

mutable struct _LiftPointwiseFrame
    axes::Union{Nothing, Vector{String}}
    reordered::Bool
    opaque_operand::Bool
    may_fault_operand::Bool
end

# Read an elementwise combination of component arrays over the same named
# interval axes. Gather each operand in its own axis order and guard the
# result's zero ghost before any operand read (esm-spec §4.3.3, §4.3.4).
function _lift_distribute_index(cell, base, subscripts, bound)
    (_is_object(base) && !isempty(subscripts)) || return nothing
    op = _lift_op(base)
    (op isa AbstractString && _is_scalar_op(op)) || return nothing
    _lift_reads_component(cell, base, bound) || return nothing
    frame = _LiftPointwiseFrame(nothing, false, false, false)
    _lift_pointwise_frame(cell, base, bound, frame) || return nothing
    axes = frame.axes
    (axes !== nothing && length(axes) == length(subscripts)) || return nothing
    # An operand of unknown shape may affect alignment.
    frame.opaque_operand && frame.reordered && return nothing
    checks = Any[]
    for (axis, s) in zip(axes, subscripts)
        set = _raw_get(cell.index_sets, axis, nothing)
        kind = set isa IndexSet ? set.kind : _raw_get(set, "kind", nothing)
        kind == "interval" || return nothing
        size = set isa IndexSet ? set.size : _raw_get(set, "size", nothing)
        _lift_subscript_on_axis(cell, axis, s, size) && continue
        # The result guard can skip an otherwise evaluated scalar lookup.
        size isa Integer && !frame.opaque_operand && !frame.may_fault_operand || return nothing
        # Runtime gathers round the coordinate to nearest, ties away from zero.
        push!(checks, _lift_expr(">=", s, 0.5), _lift_expr("<", s, size + 0.5))
    end
    value = _lift_distribute_pointwise(cell, base, axes, subscripts, bound)
    return isempty(checks) ? value : _lift_expr("ifelse", _lift_expr("and", checks...), value, 0)
end

function _lift_subscript_on_axis(cell, axis, s, size; lookup_bound = nothing)
    s isa Integer && return size isa Integer && 1 <= s <= size
    if lookup_bound !== nothing && cell.ctx !== nothing
        size isa Integer || return false
        bounds = _lift_subscript_bounds(s, name -> _lift_formal_bounds(cell, name, lookup_bound))
        return bounds !== nothing && 1 <= first(bounds) <= last(bounds) <= size
    end
    if s isa AbstractString && get(cell.at, axis, nothing) == s &&
            (cell.output_faq === nothing || _lift_from(cell.output_faq, s) == axis)
        return true
    end
    size isa Integer && (s isa AbstractString || lookup_bound !== nothing) || return false
    bounds = _lift_subscript_bounds(s, name -> _lift_loop_bounds(cell, axis, name, size))
    return bounds !== nothing && 1 <= first(bounds) <= last(bounds) <= size
end

function _lift_loop_bounds(cell, axis, name, size)
    get(cell.at, axis, nothing) == name || return nothing
    if cell.output_faq === nothing || _lift_from(cell.output_faq, name) == axis
        return size >= 1 ? (1, size) : nothing
    end
    return _lift_inline_bounds(get(_lift_ranges(cell.output_faq), name, nothing))
end

function _lift_subscript_bounds(s, symbol_bounds)
    s isa Integer && !(s isa Bool) && return (s, s)
    s isa AbstractString && return symbol_bounds(s)
    # A clamp of an integer offset is bounded by the loop endpoints.
    op = _lift_op(s)
    op in ("min", "max", "+", "-") || return nothing
    args = _raw_get(s, "args", ())
    length(args) == 2 || return nothing
    left, right = args
    if op in ("+", "-")
        right isa Integer && !(right isa Bool) || return nothing
        bounds = _lift_subscript_bounds(left, symbol_bounds)
        bounds === nothing && return nothing
        # Gather arithmetic uses floating-point coordinates.
        offset = op == "+" ? Float64(right) : -Float64(right)
        return (Float64(first(bounds)) + offset, Float64(last(bounds)) + offset)
    end
    left_bounds = _lift_subscript_bounds(left, symbol_bounds)
    right_bounds = _lift_subscript_bounds(right, symbol_bounds)
    (left_bounds === nothing || right_bounds === nothing) && return nothing
    combine = op == "min" ? min : max
    return (combine(first(left_bounds), first(right_bounds)), combine(last(left_bounds), last(right_bounds)))
end

function _lift_inline_bounds(bounds)
    bounds isa AbstractVector && length(bounds) in (2, 3) &&
        all(b -> b isa Integer, bounds) || return nothing
    start, stop = first(bounds), last(bounds)
    step = length(bounds) == 3 ? bounds[2] : 1
    iszero(step) && return nothing
    indices = start:step:stop
    return isempty(indices) ? nothing : minmax(start, last(indices))
end

# Whether `e` is an elementwise expression whose known array leaves are
# component variables over the same index sets.
function _lift_pointwise_frame(cell, e, bound, frame)
    if e isa AbstractString
        key = _lift_var(cell, e, bound)
        key === nothing && return true
        _lift_is_foreign(cell, e) && return false
        shape = get(cell.shapes, key, nothing)
        (shape === nothing || isempty(shape)) && return true
        frame.axes === nothing && (frame.axes = shape)
        frame.axes == shape && return true
        frame.reordered = true
        return length(frame.axes) == length(shape) && allunique(shape) && issetequal(frame.axes, shape)
    end
    e isa Real && return true
    _is_object(e) || return false
    op = _lift_op(e)
    if !(op isa AbstractString && _is_scalar_op(op))
        if op == "index" && _lift_scalar_lookup!(cell, e, bound, frame)
            return true
        end
        frame.opaque_operand |= !(op == "const" && _raw_get(e, "value", nothing) isa Real)
        return _lift_array_rank(cell, e, bound) === nothing
    end
    return all(a -> _lift_pointwise_frame(cell, a, bound, frame), _raw_get(e, "args", Any[]))
end

function _lift_scalar_subscript(cell, s, bound)
    s isa Real && return true
    s isa AbstractString && return s in bound ||
        (cell.ctx !== nothing && _lift_formal_bounds(cell, s, bound) !== nothing)
    op = _lift_op(s)
    op == "const" && return _raw_get(s, "value", nothing) isa Real
    return op isa AbstractString && _is_scalar_op(op) &&
        all(a -> _lift_scalar_subscript(cell, a, bound), _raw_get(s, "args", Any[]))
end

function _lift_scalar_lookup!(cell, e, bound, frame)
    args = _raw_get(e, "args", Any[])
    length(args) > 1 || return false
    key = _lift_var(cell, first(args), bound)
    (key === nothing || key in cell.params) && return false
    shape = get(cell.shapes, key, nothing)
    indices = @view args[2:end]
    shape !== nothing && length(shape) == length(indices) || return false
    all(s -> _lift_scalar_subscript(cell, s, bound), indices) || return false
    # A full lookup contributes no axes. Only skip reads proven in bounds on
    # fixed parameters or ODE states. Observeds can depend on an unfinished recurrence.
    skippable = key in cell.stored_variables && all(zip(shape, indices)) do (axis, s)
        set = _raw_get(cell.index_sets, axis, nothing)
        kind = set isa IndexSet ? set.kind : _raw_get(set, "kind", nothing)
        size = set isa IndexSet ? set.size : _raw_get(set, "size", nothing)
        return kind == "interval" && _lift_subscript_on_axis(cell, axis, s, size; lookup_bound = bound)
    end
    frame.may_fault_operand |= !skippable
    return true
end

# `e` read operand by operand at the subscripts (`_lift_distribute_index`).
function _lift_distribute_pointwise(cell, e, axes, subscripts, bound)
    if e isa AbstractString
        key = _lift_var(cell, e, bound)
        shape = key === nothing ? nothing : get(cell.shapes, key, nothing)
        (shape === nothing || isempty(shape)) && return e
        indices = shape == axes ? subscripts : [subscripts[findfirst(==(axis), axes)] for axis in shape]
        return _lift_index(e, indices)
    end
    _is_object(e) || return e
    op = _lift_op(e)
    (op isa AbstractString && _is_scalar_op(op)) || return e
    out = copy(e)
    out["args"] = Any[_lift_distribute_pointwise(cell, a, axes, subscripts, bound) for a in _raw_get(e, "args", Any[])]
    return out
end

# An array over the lift axes then its own, read at the cell's lift
# coordinates: a component variable, or a twin's lifted array.
struct _LiftColumns
    base::Any
end

# The `index` arguments that read `base` at the cell and at the subscripts `own`
# on its own axes. Only a variable can have the lift axes elsewhere than in front.
function _lift_column_args(cell, base, own, bound)
    key = _lift_var(cell, base, bound)
    key === nothing && return Any[base, cell.lift_loops..., own...]
    _lift_is_foreign(cell, base) && return Any[base, own...]
    if key == PLACEHOLDER_VAR && cell.placement !== nothing && length(own) == cell.placement.placeholder_rank
        for axis in @view cell.shapes[key][(length(own) + 1):end]
            loop = get(cell.at, axis, nothing)
            loop === nothing && _mount_lift_fail(cell.where, "cannot read '_var' without a result loop over '$axis'")
            push!(own, loop)
        end
    end
    return Any[base, _lift_place(cell, key, cell.lift_loops, own)...]
end

# The rank of an array-valued expression over its own axes (`nothing` for a
# scalar). An elementwise operation's is its operands' largest (§4.3.4 rule 2
# pads the others).
function _lift_array_rank(cell, e, bound)
    if e isa AbstractString
        key = _lift_var(cell, e, bound)
        key === nothing && return nothing
        shape = get(cell.shapes, key, nothing)
        return shape === nothing || isempty(shape) ? nothing : length(shape)
    end
    e isa AbstractDict || return nothing
    op = _lift_op(e)
    args = get(e, "args", Any[])
    if op == "faq"
        n = length(_lift_output_slots(e))
        return n > 0 ? n : nothing
    elseif op == "makearray"
        regions = get(e, "regions", Any[])
        return isempty(regions) ? nothing : length(first(regions))
    elseif op == "index"
        isempty(args) && return nothing
        r = _lift_array_rank(cell, first(args), bound)
        r === nothing && return nothing
        rest = r - (length(args) - 1)
        return rest > 0 ? rest : nothing
    elseif op in ("transpose", "concat")
        return isempty(args) ? nothing : _lift_array_rank(cell, first(args), bound)
    elseif op == "reshape"
        n = length(get(e, "shape", Any[]))
        return n > 0 ? n : nothing
    elseif isempty(op) || op in ("const", "D", "ic", "Pre") || _is_apply_node(e)
        return nothing
    end
    ranks = [r for r in (_lift_array_rank(cell, a, bound) for a in args) if r !== nothing]
    return isempty(ranks) ? nothing : maximum(ranks)
end

# An array-valued expression read as an array at the cell (§4.7 item 2): the
# expression with this cell's inputs, over its own axes. A component variable
# is a `_LiftColumns`, read by the caller at the lift coordinates; an
# array-valued `faq` keeps its output loops with its body read at the cell (or,
# read by element in a twin's body with `indices` subscripts and independent
# of the reading element, is the twin's lifted array); a `makearray` keeps its
# regions with each value read at the cell; any other operation keeps its op
# with each array operand read the same way and each scalar one read at the
# cell. A `reshape`, `transpose` or `concat` stays refused.
function _lift_read_array(cell, e, bound, memo; indices = -1)
    _lift_var(cell, e, bound) !== nothing && return _LiftColumns(e)
    (e isa AbstractDict && _lift_reads_component(cell, e, bound)) || return e
    op = _lift_op(e)
    if op == "faq"
        slots = _lift_output_slots(e)
        isempty(slots) && return _lift_at_cell(cell, e, bound, memo)
        if cell.ctx !== nothing && length(slots) == indices
            hv = _lift_anon_array(cell, e, bound, memo)
            hv === nothing || return _LiftColumns(hv)
        end
        return _lift_indexed_faq(cell, e, bound)
    elseif op == "index" || _is_apply_node(e)
        return _lift_at_cell(cell, e, bound, memo)
    elseif op in _MOUNT_LIFT_SHAPE_OPS
        # Read at the cell, the operand would read the enclosing lift loop; read
        # over every column, the op's shape, perm or axis would need renumbering.
        _mount_lift_fail(cell.where, "cannot read whole-array `$op` of a component variable per cell")
    elseif op == "makearray"
        out = copy(e)
        out["values"] = Any[_lift_array_operand(cell, v, bound, memo) for v in e["values"]]
        return out
    elseif haskey(e, "args")
        out = copy(e)
        out["args"] = Any[_lift_array_operand(cell, a, bound, memo) for a in e["args"]]
        return out
    end
    return e
end

# `_lift_read_array` as a value: a component variable becomes the array over
# its own axes at the cell, a `faq` over its own index sets.
function _lift_array_value(cell, e, bound, memo)
    read = _lift_read_array(cell, e, bound, memo)
    read isa _LiftColumns || return read
    key = _lift_var(cell, read.base, bound)
    shape = cell.shapes[key]
    used = union(Set{String}(bound), cell.lift_loops, cell.own_loops, [String(read.base)])
    loops = _fresh_loops(used, length(shape))
    ranges = OrderedDict{String, Any}(l => OrderedDict{String, Any}("from" => a) for (l, a) in zip(loops, shape))
    return OrderedDict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => Any[loops...], "ranges" => ranges,
        "expr" => _lift_index(read.base, _lift_place(cell, key, cell.lift_loops, loops)),
    )
end

# An operand of an array read at the cell: an array one read as an array, a
# scalar one read at the cell.
_lift_array_operand(cell, e, bound, memo) =
    _lift_array_rank(cell, e, bound) === nothing ? _lift_at_cell(cell, e, bound, memo) :
    _lift_array_value(cell, e, bound, memo)

function _lift_faq_body(cell, node, bound)
    out = copy(node)
    inner = _lift_bound(node, bound)
    memo = IdDict{Any, Any}()
    if haskey(node, "args")
        # Preserve named array inputs. A computed FAQ input retains its output
        # loops, exactly as when the cell indexes the same array in the body.
        out["args"] = Any[
            _lift_op(arg) == "faq" && !isempty(_lift_output_slots(arg)) ?
                _lift_indexed_faq(cell, arg, inner) : arg for arg in node["args"]
        ]
    end
    for key in _MOUNT_LIFT_FAQ_KEYS
        haskey(node, key) && (out[key] = _lift_at_cell(cell, node[key], inner, memo))
    end
    return out
end

# Newly indexed component fields are array inputs of this computed FAQ.
function _lift_indexed_faq(cell, node, bound)
    out = _lift_faq_body(cell, node, bound)
    inputs = Any[get(out, "args", [])...]
    for key in _MOUNT_LIFT_FAQ_KEYS
        _visit_json(get(out, key, nothing)) do _, child
            op = _lift_op(child)
            op == "faq" && return false
            if op == "index"
                args = child["args"]
                _lift_reads_cell(cell, args) && !(first(args) in inputs) && push!(inputs, first(args))
            end
            return true
        end
    end
    out["args"] = inputs
    return out
end

# Substitute gathered loop values while respecting shadowing by nested FAQ
# ranges. Structural names in expression nodes stay as authored.
function _lift_substitute(e, substitution)
    isempty(substitution) && return e
    e isa AbstractString && return get(substitution, e, e)
    e isa AbstractVector && return Any[_lift_substitute(a, substitution) for a in e]
    e isa AbstractDict || return e
    if _is_apply_node(e)
        # A definition that reads a substituted loop by its free name (its
        # caller's loop, dynamically scoped) is called through a twin that
        # takes that loop as a parameter, so the substitution reaches it.
        refs = get(task_local_storage(), _LIFT_REFS_KEY, nothing)
        name = string(_raw_get(e, "name", ""))
        if refs !== nothing && haskey(refs.registry, name)
            dyn = sort!(collect(intersect(_lift_free_names(refs, name), keys(substitution))))
            isempty(dyn) || (e = _lift_close_reference(refs, e, name, dyn))
        end
    end
    out = copy(e)
    if _is_apply_node(e)
        b = _raw_get(e, "bindings", nothing)
        b isa AbstractDict && (out["bindings"] = OrderedDict{String, Any}(string(k) => _lift_substitute(v, substitution) for (k, v) in pairs(b)))
        return out
    end
    bound = _lift_bound(e, Set{String}())
    inner = Dict(k => v for (k, v) in substitution if !(k in bound))
    for key in (_MOUNT_LIFT_VALUE_KEYS..., "values")
        haskey(e, key) && (out[key] = _lift_substitute(e[key], inner))
    end
    ranges = _lift_ranges(e)
    if any(r -> r isa AbstractVector, values(ranges))
        out["ranges"] = OrderedDict{String, Any}(
            k => (r isa AbstractVector ? _lift_substitute(r, inner) : r) for (k, r) in pairs(ranges)
        )
    end
    return out
end

# The output symbols are inserted into nested FAQs when their arrays are
# gathered. Alpha-rename any output that a nested range would capture.
function _lift_uncaptured_faq(node, fresh)
    outputs = _lift_outputs(node)
    captures = Set{String}()
    _visit_json(node) do _, child
        if child !== node && child isa AbstractDict
            union!(captures, intersect(outputs, _lift_bound(child, Set{String}())))
        end
        return true
    end
    isempty(captures) && return node
    shadowed = filter(in(captures), outputs)
    renamed = Dict{String, String}(zip(shadowed, fresh))
    out = copy(node)
    out["output_idx"] = Any[name isa AbstractString ? get(renamed, name, name) : name for name in _lift_output_slots(node)]
    ranges = OrderedDict{String, Any}()
    for (name, range) in pairs(_lift_ranges(node))
        if _raw_haskey(range, "of")
            range = copy(range)
            range["of"] = String[get(renamed, parent, parent) for parent in range["of"]]
        end
        ranges[get(renamed, name, name)] = range
    end
    out["ranges"] = ranges
    join = _raw_get(node, "join", nothing)
    if join !== nothing
        out["join"] = map(join) do clause
            rewritten = copy(clause)
            for key in ("on", "syms")
                haskey(clause, key) && (rewritten[key] = _lift_substitute(clause[key], renamed))
            end
            return rewritten
        end
    end
    for key in ("args", _MOUNT_LIFT_FAQ_KEYS...)
        haskey(node, key) && (out[key] = _lift_substitute(node[key], renamed))
    end
    return out
end

function _lift_gather_faq(cell, node, outputs, substitution, bound)
    out = copy(node)
    out["output_idx"] = String[]
    out["ranges"] = OrderedDict{String, Any}(
        k => _lift_substitute_range(cell, v, substitution)
            for (k, v) in pairs(_lift_ranges(node)) if !(k in outputs)
    )
    for key in ("args", _MOUNT_LIFT_FAQ_KEYS...)
        haskey(node, key) && (out[key] = _lift_substitute(node[key], substitution))
    end
    # Keep the substituted loop symbols bound, even when a variable has the
    # same name in this component.
    inner = union(bound, cell.own_loops)
    if isempty(out["ranges"]) && !haskey(out, "filter")
        return _lift_at_cell(cell, out["expr"], inner)
    end
    return _lift_faq_body(cell, out, inner)
end

function _lift_substitute_range(cell, range, substitutions)
    range isa AbstractVector && return _lift_substitute(range, substitutions)
    range isa AbstractDict || return range
    parents = get(range, "of", nothing)
    if parents === nothing
        declaration = _raw_get(cell.index_sets, get(range, "from", ""), nothing)
        if _raw_get(declaration, "kind", nothing) == "ragged"
            parents = _raw_get(declaration, "of", nothing)
        end
    end
    parents === nothing && return range
    replaced = _lift_substitute(parents, substitutions)
    all(p -> p isa AbstractString, replaced) ||
        _mount_lift_fail(cell.where, "a dependent range parent must resolve to a loop name")
    replaced == parents && return range
    out = copy(range)
    out["of"] = replaced
    return out
end

_lift_offset(coordinate, offset) = iszero(offset) ? coordinate : _lift_expr("+", coordinate, offset)

function _lift_position(cell, loop)
    bounds = get(_lift_ranges(cell.output_faq), loop, nothing)
    if bounds isa AbstractVector && length(bounds) in (2, 3) && first(bounds) isa Integer
        start = first(bounds)
        step = length(bounds) == 3 ? bounds[2] : 1
        if step isa Integer && step != 1
            return _lift_offset(_lift_expr("/", _lift_offset(loop, -start), step), 1)
        end
        return _lift_offset(loop, 1 - start)
    end
    return loop
end

function _lift_inline_coordinate(cell, node, symbol, coordinate, origin)
    bounds = get(_lift_ranges(node), symbol, nothing)
    if bounds === nothing || _lift_from(node, symbol) !== nothing
        return _lift_offset(coordinate, 1 - origin)
    end
    if bounds isa AbstractVector && length(bounds) in (2, 3)
        start = first(bounds)
        step = length(bounds) == 3 ? bounds[2] : 1
        if start isa Integer && step isa Integer
            return step == 1 ? _lift_offset(coordinate, start - origin) :
                _lift_offset(_lift_expr("*", _lift_offset(coordinate, -origin), step), start)
        end
    end
    return _mount_lift_fail(cell.where, "unreadable range for FAQ output '$symbol'")
end

function _lift_nested_faq(cell, node, bound)
    outputs = _lift_outputs(node)
    isempty(outputs) && return _lift_faq_body(cell, node, bound)
    substitution = Dict{String, Any}()
    # A literal output index is a dimension too: positions count it.
    slots = _lift_output_slots(node)
    for (i, loop) in enumerate(slots)
        loop isa AbstractString || continue
        axis = _lift_from(node, loop)
        target = axis !== nothing ? get(cell.at, axis, nothing) :
            length(slots) == length(cell.own_loops) ? cell.own_loops[i] : nothing
        target === nothing && _mount_lift_fail(cell.where, "cannot gather an array-valued `faq` without a corresponding result axis")
        substitution[loop] = axis === nothing ?
            _lift_inline_coordinate(cell, node, loop, _lift_position(cell, target), 1) : target
    end
    return _lift_gather_faq(cell, node, outputs, substitution, bound)
end

# A `faq` region value of a `makearray` region (one bound pair per axis of the
# variable), with one named output loop per axis. Which axes the value covers
# is the evaluator's rule (`_region_value_axes`, esm-spec §4.3.2): every axis
# in order at the region's rank, else the region's non-singleton axes in order.
# An axis a named output loop covers keeps it; any other axis (a literal output
# index, or a singleton axis the value leaves out) gets a fresh loop over the
# region's one position there, so the value is read at the cell on every axis
# (§4.7, item 2) and its box is the region's.
function _lift_cover_region(cell, node, region, fresh)
    slots = _lift_output_slots(node)
    n = length(region)
    single(d) = length(region[d]) == 2 && first(region[d]) isa Integer && first(region[d]) == last(region[d])
    if length(slots) != n || any(d -> !(slots[d] isa AbstractString) && !single(d), 1:n)
        # Keep the evaluator's squeezed placement when authored slots do not fit.
        slots = _lift_outputs(node)
    end
    axes = _region_value_axes(length(slots), n, single)
    length(axes) == length(slots) ||
        _mount_lift_fail(cell.where, _region_value_misfit(length(slots), n, axes))
    ranges = OrderedDict{String, Any}(_lift_ranges(node))
    loops = String[]
    for d in 1:n
        i = findfirst(==(d), axes)
        if i !== nothing && slots[i] isa AbstractString
            push!(loops, slots[i])
        else
            single(d) || _mount_lift_fail(
                cell.where, "a literal output index fills axis $d of a region of more than one element there (esm-spec §4.3.2)"
            )
            ranges[fresh[d]] = Any[first(region[d]), last(region[d])]
            push!(loops, fresh[d])
        end
    end
    out = copy(node)
    out["output_idx"] = loops
    out["ranges"] = ranges
    return out
end

# A nested makearray is read positionally. Later regions take precedence,
# and a region's output FAQ is indexed relative to the region's origin.
function _lift_nested_makearray(cell, node, bound)
    coordinates = [_lift_position(cell, loop) for loop in cell.own_loops]
    value = 0.0
    for (region, filling) in zip(node["regions"], node["values"])
        length(region) == length(cell.own_loops) ||
            _mount_lift_fail(cell.where, "nested `makearray` rank differs from the result rank")
        # An empty region holds no cell, so its value is never read (esm-spec
        # §4.3.2); it would otherwise sit in an eagerly evaluated `ifelse`.
        _makearray_region_empty(region) && continue
        test = nothing
        for (coordinate, bounds) in zip(coordinates, region)
            length(bounds) == 2 && all(n -> n isa Integer && !(n isa Bool), bounds) ||
                _mount_lift_fail(cell.where, "nested `makearray` has a region without folded integer bounds")
            inside = _lift_expr(
                "and", _lift_expr(">=", coordinate, first(bounds)), _lift_expr("<=", coordinate, last(bounds))
            )
            test = test === nothing ? inside : _lift_expr("and", test, inside)
        end
        outputs = _lift_op(filling) == "faq" ? _lift_outputs(filling) : String[]
        element = if isempty(outputs)
            _lift_at_cell(cell, filling, bound)
        else
            used = _mount_lift_names!(Set{String}(), filling)
            union!(used, cell.own_loops, cell.lift_loops, bound)
            filling = _lift_cover_region(cell, filling, region, _fresh_loops(used, length(region)))
            outputs = _lift_outputs(filling)
            substitution = Dict{String, Any}()
            for (sym, coordinate, bounds) in zip(outputs, coordinates, region)
                substitution[sym] = _lift_inline_coordinate(cell, filling, sym, coordinate, first(bounds))
            end
            _lift_gather_faq(cell, filling, outputs, substitution, bound)
        end
        value = test === nothing ? element : _lift_expr("ifelse", test, element, value)
    end
    return value
end

function _lift_prepend_faq(cell, node, lifted_ranges)
    out = _lift_faq_body(cell, node, Set{String}())
    out["output_idx"] = _lift_place(cell, cell.target, cell.lift_loops, cell.own_loops)
    out["ranges"] = merge(lifted_ranges, _lift_ranges(node))
    return out
end

# A reference to an array that fills several cells of `region` in an operator
# model's equation, as the `faq` of its elements there; any other value as it is.
function _lift_region_reference(cell, filling, region, loops)
    (cell.placement !== nothing && cell.refs !== nothing && _is_apply_node(filling)) || return filling
    decl = get(cell.refs.registry, string(_raw_get(filling, "name", "")), nothing)
    body = decl === nothing ? nothing : _raw_get(decl, "body", nothing)
    _lift_array_valued(body) || return filling
    all(b -> length(b) == 2 && all(x -> x isa Integer, b), region) || return filling
    rank = _lift_op(body) == "faq" ? length(_lift_output_slots(body)) : length(first(body["regions"]))
    wide = [d for (d, b) in enumerate(region) if first(b) != last(b)]
    axes = rank == length(region) ? eachindex(region) : wide
    length(axes) == rank || return filling
    ranges = OrderedDict{String, Any}(l => Any[b...] for (l, b) in zip(loops, region))
    subscripts = Any[_lift_expr("+", loops[d], 1 - first(region[d])) for d in axes]
    return _lift_faq(_lift_index(filling, subscripts), Any[loops...], ranges)
end

function _lift_whole_makearray(cell, node, own_axes, lifted_ranges, axis_size, used)
    lift_bounds = map(values(lifted_ranges)) do range
        axis = range["from"]
        size = axis_size(axis)
        size === nothing && _mount_lift_fail(cell.where, "whole `makearray` needs the size of lift axis '$axis'")
        Any[1, size]
    end
    regions = node["regions"]
    count = length(cell.own_loops)
    for region in regions
        length(region) == count || _mount_lift_fail(cell.where, "whole `makearray` region rank differs from the result rank")
    end
    out = copy(node)
    out["regions"] = [_lift_place(cell, cell.target, lift_bounds, region) for region in regions]
    # The output aliases and singleton loops are distinct within each FAQ.
    # Sibling FAQs reuse the same names.
    fresh = _fresh_loops(used, count)
    out["values"] = map(regions, node["values"]) do region, filling
        filling isa Number && return filling
        # An empty region stays empty with the lift axes prepended; its value is
        # never read (esm-spec §4.3.2), so it is not lifted.
        _makearray_region_empty(region) && return 0
        filling = _lift_region_reference(cell, filling, region, fresh)
        outputs = _lift_op(filling) == "faq" ? _lift_outputs(filling) : String[]
        if !isempty(outputs)
            filling = _lift_uncaptured_faq(filling, cell.own_loops)
            filling = _lift_cover_region(cell, filling, region, fresh)
            outputs = _lift_outputs(filling)
            region_cell = _mount_lift_cell(
                cell.shapes, cell.path, cell.lift_loops, outputs, own_axes, cell.where, cell.index_sets, filling;
                refs = cell.refs, params = cell.params, ctx = cell.ctx, stored_variables = cell.stored_variables,
                placement = cell.placement, target = cell.target
            )
            return _lift_prepend_faq(region_cell, filling, lifted_ranges)
        end
        all(b -> length(b) == 2 && first(b) isa Integer && first(b) == last(b), region) ||
            _mount_lift_fail(cell.where, "a scalar `makearray` region value requires a single cell along each original axis")
        scalar_cell = _mount_lift_cell(
            cell.shapes, cell.path, cell.lift_loops, String[], String[], cell.where, cell.index_sets;
            refs = cell.refs, params = cell.params, ctx = cell.ctx, stored_variables = cell.stored_variables,
            placement = cell.placement, target = cell.target
        )
        ranges = merge(lifted_ranges, OrderedDict{String, Any}(zip(cell.own_loops, region)))
        return _lift_faq(
            _lift_at_cell(scalar_cell, filling),
            _lift_place(cell, cell.target, cell.lift_loops, cell.own_loops), ranges
        )
    end
    return out
end

function _mount_lift_equation!(eq, expanded_rhs, path, shapes, index_sets, axes, axis_size, mount_noun; refs = nothing, stored_variables, placement = nothing)
    lhs, rhs = eq["lhs"], eq["rhs"]
    target, kind = _mount_lift_target(lhs, expanded_rhs)
    where = "$mount_noun, equation for $(repr(lhs))"
    target === nothing && _mount_lift_fail(where, "requires a variable, an identity indexed definition, `D(x)`, or `ic(x)`")
    key = _mount_lift_resolve(shapes, path, target)
    key === nothing && _mount_lift_fail(where, "requires a component variable on the left-hand side")
    own_axes = shapes[key]
    faq = rhs
    if kind == "indexed" && _is_apply_node(rhs)
        faq = expanded_rhs
        # Keep joins on the expanded FAQ, where all of their ranges are bound.
        # A forwarding definition also needs expansion if it has no FAQ body.
        decl = refs.registry[rhs["name"]]
        if !isempty(_raw_get(faq, "join", ())) || _lift_op(_raw_get(decl, "body", nothing)) != "faq"
            rhs = faq
        end
    end
    used = _mount_lift_names!(Set{String}(), lhs)
    _mount_lift_names!(used, rhs)
    faq === rhs || _mount_lift_names!(used, faq)
    loops = _fresh_loops(used, length(axes) + length(own_axes))
    union!(used, loops)
    lift_loops, own_loops = loops[1:length(axes)], loops[(length(axes) + 1):end]
    lifted_ranges = OrderedDict{String, Any}(l => _lift_range(a) for (l, a) in zip(lift_loops, axes))
    lifted_rhs = if _lift_op(faq) == "faq" && !isempty(_lift_outputs(faq))
        faq = _lift_uncaptured_faq(faq, own_loops)
        own_loops = _lift_outputs(faq)
        length(own_loops) == length(own_axes) ||
            _mount_lift_fail(where, "right-hand-side FAQ output rank differs from the result rank")
        read_axes = String[something(_lift_from(faq, l), a) for (l, a) in zip(own_loops, own_axes)]
        cell = _mount_lift_cell(shapes, path, lift_loops, own_loops, read_axes, where, index_sets, faq; refs, stored_variables, placement, target = key)
        if _lift_op(rhs) == "faq" || !allunique(read_axes)
            _lift_prepend_faq(cell, faq, lifted_ranges)
        else
            ranges = copy(lifted_ranges)
            for (loop, axis) in zip(own_loops, read_axes)
                ranges[loop] = get(_lift_ranges(faq), loop, _lift_range(axis))
            end
            _lift_faq(
                _lift_at_cell(cell, rhs, Set{String}(own_loops)), _lift_place(cell, key, lift_loops, own_loops), ranges
            )
        end
    else
        allunique(own_axes) || _mount_lift_fail(where, "cannot gather a result shaped over the same axis twice")
        cell = _mount_lift_cell(shapes, path, lift_loops, own_loops, own_axes, where, index_sets; refs, stored_variables, placement, target = key)
        if _lift_op(rhs) == "makearray"
            _lift_whole_makearray(cell, rhs, own_axes, lifted_ranges, axis_size, used)
        else
            ranges = merge(lifted_ranges, OrderedDict{String, Any}(l => _lift_range(a) for (l, a) in zip(own_loops, own_axes)))
            _lift_faq(_lift_at_cell(cell, rhs), _lift_place(cell, key, lift_loops, own_loops), ranges)
        end
    end
    eq["rhs"] = lifted_rhs
    kind == "indexed" && (eq["lhs"] = target)
    if kind == "D"
        output = _lift_place(cell, key, lift_loops, own_loops)
        ranges = get(lifted_rhs, "ranges", nothing)
        if ranges === nothing
            ranges = merge(lifted_ranges, OrderedDict{String, Any}(l => _lift_range(a) for (l, a) in zip(own_loops, own_axes)))
        end
        deriv = copy(lhs)
        deriv["args"] = Any[_lift_index(target, output)]
        eq["lhs"] = _lift_faq(deriv, output, ranges)
    end
    return nothing
end

# ---------------------------------------------------------------------------
# References through the lift
# ---------------------------------------------------------------------------
#
# A definition reference the lift meets stays a reference (esm-spec §9.6.4:
# a reference denotes its expansion, so a reference whose expansion is the
# lifted expansion denotes the same thing).
#
# * A definition whose body reads no column of the component -- every
#   parameter a value, no free read of a component variable, no array result --
#   is called as it stands: its arguments are read at the cell.
# * Otherwise it is called through its LIFTED TWIN, a definition added to the
#   component's `operators` block whose parameters are the original ones plus
#   the cell's lift coordinates (`q`) and, when the body is an array, the
#   element's own coordinates (`e`). In the twin's body an array parameter bound
#   to a component column, and each free read of a component variable, is read
#   at `q`, as item 2 reads it in the expansion; an array-valued body is read
#   positionally at `e`, as item 2 reads a nested `makearray` or `faq`. The twin
#   is built once per definition and per way of binding it, and a reference in
#   its body is lifted the same way, so the definition graph survives the lift.
#
# A reference whose twin cannot be read this way (an array parameter bound to a
# computed array, a body that reads an array parameter elementwise) is expanded
# where it stands and the expansion lifted -- what the lift did to every
# reference before.

struct _LiftRefs
    registry::Dict{String, Any}
    added::OrderedDict{String, Any}
    twins::Dict{Any, Any}
    nlift::Int
    where::String
    free::Dict{String, Set{String}}
    axes::Vector{String}                 # the lift axes, in order
    hoisted::Dict{String, Vector{Any}}   # twin => its column parameters (`_LiftBodyCtx.items`)
    twinq::Dict{String, Vector{String}}  # twin => the names its body reads the lift coordinates by
    anon::IdDict{Any, String}            # an array written in a body => its definition ("" if none)
    initial_storage::Set{String}
end
_LiftRefs(registry, added, twins, nlift, where, axes, initial_storage) = _LiftRefs(
    registry, added, twins, nlift, where, Dict{String, Set{String}}(), collect(String, axes),
    Dict{String, Vector{Any}}(), Dict{String, Vector{String}}(), IdDict{Any, String}(), initial_storage
)

# The body of a twin being lifted: its parameters, the per-column scalars
# passed as arrays over the lift axes (`colparams`), and the column parameters it gains
# (`items`, each `(parameter, definition, bindings)`, the bindings lifted at
# the body's cell, in its parameters' names).
struct _LiftBodyCtx
    params::Set{String}
    colparams::Set{String}
    items::Vector{Any}
    used::Set{String}
    param_bounds::Dict{String, Tuple{Integer, Integer}}
end

_LiftBodyCtx(params, colparams, items, used) =
    _LiftBodyCtx(params, colparams, items, used, Dict{String, Tuple{Integer, Integer}}())

_lift_formal_bounds(cell, name, bound) = name in bound ? nothing : get(cell.ctx.param_bounds, name, nothing)

# Only output coordinates with a known interval, or formals that already
# carry such a proof, can supply bounds to another definition.
function _lift_caller_bounds(cell, name, bound)
    if cell.ctx !== nothing
        return _lift_formal_bounds(cell, name, bound)
    end
    name in bound || return nothing
    for (axis, loop) in cell.at
        loop == name || continue
        set = _raw_get(cell.index_sets, axis, nothing)
        kind = set isa IndexSet ? set.kind : _raw_get(set, "kind", nothing)
        size = set isa IndexSet ? set.size : _raw_get(set, "size", nothing)
        kind == "interval" && size isa Integer || return nothing
        return _lift_loop_bounds(cell, axis, name, size)
    end
    return nothing
end

const _LIFT_REFS_KEY = :earthsciast_mount_lift_refs

# The names the body of `name` reads from its caller: neither a parameter nor
# bound in the body, including those the definitions it calls read and it
# does not bind.
function _lift_free_names(refs::_LiftRefs, name::String)
    cached = get(refs.free, name, nothing)
    cached === nothing || return cached
    refs.free[name] = Set{String}()     # the definition graph is acyclic (§9.7.3)
    decl = refs.registry[name]
    out = Set{String}()
    function walk(e, bound)
        if e isa AbstractString
            e in bound || push!(out, e)
        elseif e isa AbstractVector
            _each(a -> walk(a, bound), e)
        elseif e isa AbstractDict
            if _is_apply_node(e)
                _each(v -> walk(v, bound), values(_raw_get(e, "bindings", OrderedDict())))
                m = string(_raw_get(e, "name", ""))
                if haskey(refs.registry, m)
                    for f in _lift_free_names(refs, m)
                        f in bound || push!(out, f)
                    end
                end
                return
            end
            inner = _lift_bound(e, bound)
            for k in (_MOUNT_LIFT_VALUE_KEYS..., "values")
                haskey(e, k) && walk(e[k], inner)
            end
            for range in values(_lift_ranges(e))
                range isa AbstractVector && walk(range, inner)
            end
        end
        return
    end
    walk(_raw_get(decl, "body", nothing), Set{String}(_lift_params(decl)))
    refs.free[name] = out
    return out
end

# A call of `name` that passes the caller names `dyn` explicitly: a twin whose
# parameters are `name`'s followed by fresh formals for `dyn`. Substitute
# only free reads, including those passed on to another closing call.
function _lift_close_reference(refs::_LiftRefs, node, name::String, dyn::Vector{String})
    key = (:close, name, dyn)
    cname, formals = get(refs.twins, key, (nothing, String[]))
    if cname === nothing
        decl = refs.registry[name]
        params = _lift_params(decl)
        body = _raw_get(decl, "body", nothing)
        used = _mount_lift_names!(union(_lift_free_names(refs, name), params), body)
        formals = _fresh_loops(used, length(dyn))
        body = _lift_substitute(body, Dict{String, Any}(zip(dyn, formals)))
        base = name * "__close"
        cname = base
        n = 1
        while haskey(refs.registry, cname) || haskey(refs.added, cname)
            n += 1
            cname = base * string(n)
        end
        closed = OrderedDict{String, Any}("params" => Any[params..., formals...], "body" => body)
        refs.registry[cname] = closed
        refs.added[cname] = closed
        refs.twins[key] = (cname, formals)
    end
    out = copy(node)
    out["name"] = cname
    b = OrderedDict{String, Any}(string(k) => v for (k, v) in pairs(_raw_get(node, "bindings", OrderedDict())))
    for (d, p) in zip(dyn, formals)
        b[p] = d
    end
    out["bindings"] = b
    return out
end

_lift_params(decl) = String[string(p) for p in _raw_get(decl, "params", Any[])]

# The parameters of `name` its body reads as arrays: an `index` base, an input
# of a `faq`, or an argument passed on to such a parameter of a nested reference.
function _lift_array_params(refs::_LiftRefs, name::String, seen = Dict{String, Set{String}}())
    haskey(seen, name) && return seen[name]
    decl = refs.registry[name]
    params = Set{String}(_lift_params(decl))
    out = Set{String}()
    seen[name] = out
    _visit_json(_raw_get(decl, "body", nothing)) do _, n
        _is_object(n) || return true
        op = _lift_op(n)
        if op == "index"
            args = _raw_get(n, "args", Any[])
            !isempty(args) && first(args) isa AbstractString && first(args) in params && push!(out, first(args))
        elseif op == "faq"
            for a in _raw_get(n, "args", Any[])
                a isa AbstractString && a in params && push!(out, a)
            end
        elseif _is_apply_node(n)
            m = string(_raw_get(n, "name", ""))
            if haskey(refs.registry, m)
                inner = _lift_array_params(refs, m, seen)
                for (k, v) in pairs(_raw_get(n, "bindings", OrderedDict()))
                    v isa AbstractString && v in params && string(k) in inner && push!(out, v)
                end
            end
        end
        return true
    end
    return out
end

# Whether the body of `name`, or of a definition it references, reads a
# variable of the component by a free name (resolved at the site, as the
# expansion would resolve it).
function _lift_def_reads(cell, name::String, caller_bound)
    refs = cell.refs::_LiftRefs
    decl = refs.registry[name]
    params = Set{String}(_lift_params(decl))
    function reads(e, bound)
        if e isa AbstractString
            return !(e in bound || e in params) && _mount_lift_resolve(cell.shapes, cell.path, e) !== nothing
        elseif e isa AbstractVector
            return any(a -> reads(a, bound), e)
        elseif e isa AbstractDict
            if _is_apply_node(e)
                any(v -> reads(v, bound), values(_raw_get(e, "bindings", OrderedDict()))) && return true
                m = string(_raw_get(e, "name", ""))
                return !haskey(refs.registry, m) || _lift_def_reads(cell, m, bound)
            end
            inner = _lift_bound(e, bound)
            return any(k -> reads(get(e, k, nothing), inner), (_MOUNT_LIFT_VALUE_KEYS..., "values"))
        end
        return false
    end
    return reads(_raw_get(decl, "body", nothing), caller_bound)
end

_lift_array_valued(body) = _lift_op(body) == "makearray" || (_lift_op(body) == "faq" && !isempty(_lift_outputs(body)))

function _try_lift_reference_call(cell, node, bound, memo, whole)
    refs = cell.refs
    name = string(_raw_get(node, "name", ""))
    haskey(refs.registry, name) || return nothing
    try
        return _lift_reference_call(cell, node, bound, memo, whole)
    catch e
        (e isa SubsystemRefError && e.code == ERROR_CODES.LIFT_OVER_UNSUPPORTED) || rethrow()
        return nothing
    end
end

function _lift_reference(cell, node, bound, memo)
    refs = cell.refs
    refs === nothing && _mount_lift_fail(cell.where, "found a definition reference after expansion")
    call = _try_lift_reference_call(cell, node, bound, memo, false)
    call === nothing || return call
    expanded = _expand_all(node, refs.registry, refs.where)
    return _lift_at_cell(cell, expanded, bound, memo)
end

# The body of a twin that returns the cell's whole column (`whole`): a `faq`
# keeps its output loops and a `makearray` its regions, each read at the cell.
function _lift_whole_body(bcell, body, bound)
    if _lift_op(body) == "faq" && !isempty(_lift_output_slots(body))
        return _lift_indexed_faq(bcell, body, bound)
    elseif _lift_op(body) == "makearray"
        out = copy(body)
        out["values"] = Any[
            (_lift_op(v) == "faq" && !isempty(_lift_output_slots(v))) ? _lift_indexed_faq(bcell, v, bound) :
                _lift_at_cell(bcell, v, bound) for v in body["values"]
        ]
        return out
    end
    return _mount_lift_fail(bcell.where, "cannot return a whole column from a definition whose body is not a `faq` or `makearray`")
end

# The placement in a twin's body: its array parameters `lifted` have the axes of
# the variables that `bindings` gives them, or those in `computed`.
function _lift_param_placement(cell, lifted, bindings, bound, computed = Dict{String, Vector{Int}}())
    cell.placement === nothing && return nothing
    axes = Dict{String, Vector{Int}}(
        p => get(() -> cell.placement.axes[_lift_var(cell, bindings[p], bound)], computed, p) for p in lifted
    )
    foreign = Set{String}(p for p in lifted if _lift_is_foreign(cell, bindings[p]))
    return _LiftPlacement(axes, foreign, nothing)
end

# The computed array `v` that an operator model's equation passes to a
# definition, for every cell at once: `v` with the lift axes after its own, and
# its placement. Nothing in a mounted component, or when `v` reads a loop.
function _lift_computed_array(cell, v, bound)
    refs = cell.refs::_LiftRefs
    n = length(cell.lift_loops)
    (cell.placement !== nothing && v isa AbstractDict && n > 0) || return nothing
    names = _lift_raw_free(refs, v)
    (isdisjoint(names, bound) && isdisjoint(names, cell.own_loops)) || return nothing
    if _lift_op(v) == "faq" && !isempty(_lift_outputs(v)) && length(_lift_outputs(v)) == length(_lift_output_slots(v))
        array = _lift_indexed_faq(cell, v, bound)
        own = _lift_outputs(v)
    else
        own_axes = _lift_elementwise_axes(cell, v)
        (own_axes === nothing || isempty(own_axes)) && return nothing
        used = union!(_mount_lift_names!(Set{String}(), v), cell.lift_loops)
        own = _fresh_loops(used, length(own_axes))
        at = _mount_lift_cell(
            cell.shapes, cell.path, cell.lift_loops, own, own_axes, cell.where, cell.index_sets;
            refs, cell.params, cell.value_params, cell.ctx, cell.stored_variables, cell.placement, cell.target
        )
        ranges = OrderedDict{String, Any}(l => _lift_range(a) for (l, a) in zip(own, own_axes))
        array = _lift_faq(_lift_at_cell(at, v, bound), Any[own...], ranges)
    end
    # The array reads no loop of the equation, so its cell has loops of its own.
    used = union!(_mount_lift_names!(Set{String}(), array), cell.lift_loops)
    loops = _fresh_loops(used, n)
    array = _lift_substitute(array, Dict{String, Any}(zip(cell.lift_loops, loops)))
    array["output_idx"] = Any[own..., loops...]
    ranges = OrderedDict{String, Any}(string(k) => r for (k, r) in pairs(_lift_ranges(array)))
    for (l, axis) in zip(loops, refs.axes)
        ranges[l] = _lift_range(axis)
    end
    array["ranges"] = ranges
    return array, Int[1:length(own); -(1:n)]
end

# The axes of an elementwise expression of variables, or nothing for any other.
function _lift_elementwise_axes(cell, e)
    e isa AbstractString || e isa AbstractDict || return String[]
    if e isa AbstractString
        (e in cell.params || e in cell.value_params) && return nothing
        key = _mount_lift_resolve(cell.shapes, cell.path, e)
        return key === nothing ? nothing : cell.shapes[key]
    end
    op = _lift_op(e)
    (op isa AbstractString && _is_scalar_op(op)) || return nothing
    axes = String[]
    for arg in e["args"]
        more = _lift_elementwise_axes(cell, arg)
        more === nothing && return nothing
        union!(axes, more)
    end
    return axes
end

function _lift_reference_call(cell, node, bound, memo, whole::Bool = false)
    refs = cell.refs::_LiftRefs
    name = string(_raw_get(node, "name", ""))
    dyn = sort!(collect(intersect(_lift_free_names(refs, name), bound)))
    if !isempty(dyn)
        node = _lift_close_reference(refs, node, name, dyn)
        name = node["name"]
    end
    decl = refs.registry[name]
    body = _raw_get(decl, "body", nothing)
    array_valued = _lift_array_valued(body)
    whole && !array_valued && return nothing
    params = _lift_params(decl)
    b = _raw_get(node, "bindings", OrderedDict())
    arr = _lift_array_params(refs, name)
    lifted_arr = String[]
    computed = Dict{String, Vector{Int}}()
    nb = OrderedDict{String, Any}()
    for p in params
        v = _raw_get(b, p, p)
        if p in arr
            column = v isa AbstractString ? _lift_var(cell, v, bound) : nothing
            if column !== nothing
                _lift_has_axes(cell, column) && push!(lifted_arr, p)
                nb[p] = v
            elseif !_lift_reads_component(cell, v, bound)
                nb[p] = v
            else
                array = _lift_computed_array(cell, v, bound)
                array === nothing && _mount_lift_fail(cell.where, "cannot pass a computed array to '$name' per cell")
                nb[p], computed[p] = array
                push!(lifted_arr, p)
            end
        else
            nb[p] = _lift_at_cell(cell, v, bound, memo)
        end
    end
    if isempty(lifted_arr) && (whole || !array_valued) && !_lift_def_reads(cell, name, Set{String}())
        out = copy(node)
        out["bindings"] = nb
        return out
    end
    own_axes = String[]
    if array_valued && !whole
        byloop = Dict(l => a for (a, l) in cell.at)
        for l in cell.own_loops
            haskey(byloop, l) || _mount_lift_fail(cell.where, "cannot read an array-valued reference without its result axes")
            push!(own_axes, byloop[l])
        end
    end
    param_bounds = Dict{String, Tuple{Integer, Integer}}()
    for p in params
        p in arr && continue
        v = nb[p]
        v isa AbstractString || continue
        bounds = _lift_caller_bounds(cell, v, bound)
        bounds === nothing || (param_bounds[p] = bounds)
    end
    placement = _lift_param_placement(cell, lifted_arr, nb, bound, computed)
    key = (
        name, sort(lifted_arr), own_axes, cell.path, whole, cell.stored_variables === refs.initial_storage,
        param_bounds, placement === nothing ? nothing : placement.axes,
    )
    tname, qs, es = get(refs.twins, key, (nothing, String[], String[]))
    if tname === nothing
        used = _mount_lift_names!(Set{String}(), body)
        union!(used, params)
        qs = _fresh_loops(used, refs.nlift)
        union!(used, qs)
        es = _fresh_loops(used, length(own_axes))
        bctx = _LiftBodyCtx(Set{String}(params), Set{String}(), Any[], union(used, es), param_bounds)
        lifted_params = Set{String}(lifted_arr)
        bcell = _mount_lift_cell(
            cell.shapes, cell.path, qs, es, own_axes, cell.where, cell.index_sets;
            refs, params = lifted_params, value_params = Set{String}(p for p in params if !(p in lifted_params)),
            ctx = bctx, stored_variables = cell.stored_variables, placement
        )
        newbody = whole ? _lift_whole_body(bcell, body, Set{String}()) : _lift_at_cell(bcell, body)
        base = name * (whole ? "__liftcol" : "__lift")
        tname = base
        n = 1
        while haskey(refs.registry, tname) || haskey(refs.added, tname)
            n += 1
            tname = base * string(n)
        end
        # A parameter the lifted body no longer reads (an array read only
        # through a column parameter) is dropped, so no caller passes it.
        kept = _lift_drop_unread!(newbody, params)
        refs.added[tname] = OrderedDict{String, Any}(
            "params" => Any[kept..., qs..., es..., (first(it) for it in bctx.items)...],
            "body" => newbody
        )
        refs.hoisted[tname] = bctx.items
        refs.twinq[tname] = qs
        refs.twins[key] = (tname, qs, es)
    end
    for (q, l) in zip(qs, cell.lift_loops)
        nb[q] = l
    end
    for (e, l) in zip(es, cell.own_loops)
        nb[e] = _lift_position(cell, l)
    end
    _lift_resolve_hoisted!(cell, tname, nb, bound) ||
        _mount_lift_fail(cell.where, "cannot pass the columns '$tname' reads to it at this cell")
    _lift_prune_bindings!(refs, tname, nb)
    return OrderedDict{String, Any}("op" => "apply_operator", "args" => Any[], "name" => tname, "bindings" => nb)
end

# ---- Columns evaluated once per right-hand side -----------------------------------
# An array-valued reference read by element inside a twin's body, whose
# arguments do not depend on the element reading it, is the same column for
# every element of that cell. Read per element (the `__liftcol` twin), the
# column is recomputed by each read, and a column built from other columns
# (the jh2010 mass at faces sums arrival layers, each of which reads the fall
# distance, itself a departure search) costs a power of the column length per
# element. Instead the twin takes the column as an ARRAY PARAMETER: its body
# reads `index(p, <lift coordinates>..., s...)`, and each caller binds `p` to
# the reference lifted over every column, `<name>__liftall(...)`, whose result
# carries the lift axes ahead of its own. A caller that is itself a twin's body
# passes the column on as a parameter of its own the same way, so the binding
# reaches the mounting equation, where the build evaluates a computed array
# bound to an array parameter once per right-hand side into a buffer
# (call.jl `_hoist_array_arguments`). The reference stays a reference
# throughout: the all-columns twin is its body lifted over the columns, and
# the element it returns is the element the cell's twin returned.
#
# An array written in a body and read by element (`index(faq(m; e), s)`) is
# treated the same way, as the array-valued definition it denotes (a
# definition of its own, `__arr<k>`, over the body's parameters it reads).

# The names `e` (an expression lifted at a cell) reads, less those bound in it.
function _lift_strings!(out, e, bound = Set{String}())
    if e isa AbstractString
        e in bound || push!(out, String(e))
    elseif e isa AbstractVector
        _each(a -> _lift_strings!(out, a, bound), e)
    elseif e isa AbstractDict
        if _is_apply_node(e)
            _each(v -> _lift_strings!(out, v, bound), values(_raw_get(e, "bindings", OrderedDict())))
            return out
        end
        inner = _lift_bound(e, bound)
        for k in (_MOUNT_LIFT_VALUE_KEYS..., "values")
            haskey(e, k) && _lift_strings!(out, e[k], inner)
        end
    end
    return out
end

# A scalar binding `lv` (lifted at `cell`) of an all-columns twin: `(:scalar,
# lv)` when it is the same for every column, `(:col, a)` when it varies with
# the column (`a` the array over the lift axes it reads), `(:bad, nothing)`
# when it depends on the element or on a loop of the body.
function _lift_column_value(cell, lv, bound)
    names = _lift_strings!(Set{String}(), lv)
    (isdisjoint(names, cell.own_loops) && isdisjoint(names, bound)) || return (:bad, nothing)
    # Leave a read of an already-hoisted column in this twin. Its parameter
    # is local to the twin and cannot be used in a sibling column binding.
    cell.ctx !== nothing && any(it -> first(it) in names, cell.ctx.items) && return (:bad, nothing)
    any(n -> n in cell.lift_loops, names) || return (:scalar, lv)
    if _lift_op(lv) == "index"
        args = lv["args"]
        if length(args) == length(cell.lift_loops) + 1 && first(args) isa AbstractString &&
                args[2:end] == cell.lift_loops && _lift_var(cell, first(args), bound) !== nothing
            return (:col, first(args))
        end
    end
    used = _mount_lift_names!(Set{String}(), lv)
    union!(used, cell.lift_loops)
    os = _fresh_loops(used, length(cell.lift_loops))
    refs = cell.refs::_LiftRefs
    body = _lift_substitute(lv, Dict{String, Any}(zip(cell.lift_loops, os)))
    return (:col, _lift_faq(body, Any[os...], OrderedDict{String, Any}(o => _lift_range(a) for (o, a) in zip(os, refs.axes))))
end

# The free names of the raw expression `e` (as `_lift_free_names` reads a body).
function _lift_raw_free(refs::_LiftRefs, e, bound = Set{String}(), out = Set{String}())
    if e isa AbstractString
        e in bound || push!(out, String(e))
    elseif e isa AbstractVector
        _each(a -> _lift_raw_free(refs, a, bound, out), e)
    elseif e isa AbstractDict
        if _is_apply_node(e)
            _each(v -> _lift_raw_free(refs, v, bound, out), values(_raw_get(e, "bindings", OrderedDict())))
            m = string(_raw_get(e, "name", ""))
            if haskey(refs.registry, m)
                for f in _lift_free_names(refs, m)
                    f in bound || push!(out, f)
                end
            end
            return out
        end
        inner = _lift_bound(e, bound)
        for k in (_MOUNT_LIFT_VALUE_KEYS..., "values")
            haskey(e, k) && _lift_raw_free(refs, e[k], inner, out)
        end
    end
    return out
end

function _lift_unique_name(refs::_LiftRefs, base)
    name = base
    n = 1
    while haskey(refs.registry, name) || haskey(refs.added, name)
        n += 1
        name = base * string(n)
    end
    return name
end

# The reference `node` read by element in a twin's body, as a column parameter
# of that twin (or nothing when its arguments depend on the element).
function _lift_reference_all(cell, node, bound, memo)
    refs = cell.refs::_LiftRefs
    name = string(_raw_get(node, "name", ""))
    haskey(refs.registry, name) || return nothing
    decl = refs.registry[name]
    arr = _lift_array_params(refs, name)
    b = _raw_get(node, "bindings", OrderedDict())
    lb = OrderedDict{String, Any}()
    for p in _lift_params(decl)
        v = _raw_get(b, p, p)
        if p in arr
            v isa AbstractString || return nothing
            lb[p] = String(v)
        else
            lb[p] = try
                _lift_at_cell(cell, v, bound, memo)
            catch e
                (e isa SubsystemRefError && e.code == ERROR_CODES.LIFT_OVER_UNSUPPORTED) || rethrow()
                return nothing
            end
        end
    end
    return _lift_all_value(cell, name, lb, bound)
end

# An array written in a twin's body and read by element, as a column
# parameter (or nothing).
function _lift_anon_array(cell, base, bound, memo)
    refs = cell.refs::_LiftRefs
    ctx = cell.ctx::_LiftBodyCtx
    syn = get(refs.anon, base, nothing)
    if syn === nothing
        free = _lift_raw_free(refs, base)
        ps = sort!([f for f in free if f in ctx.params])
        ok = all(f -> f in ctx.params || _mount_lift_resolve(cell.shapes, cell.path, f) !== nothing, free)
        syn = ok ? _lift_unique_name(refs, "__arr") : ""
        ok && (refs.registry[syn] = OrderedDict{String, Any}("params" => Any[ps...], "body" => base))
        refs.anon[base] = syn
    end
    isempty(syn) && return nothing
    ps = _lift_params(refs.registry[syn])
    node = OrderedDict{String, Any}(
        "op" => "apply_operator", "args" => Any[], "name" => syn,
        "bindings" => OrderedDict{String, Any}(p => p for p in ps)
    )
    return _lift_reference_all(cell, node, bound, memo)
end

# `name` with the bindings `lb` (lifted at `cell`) as a column: the
# all-columns call, or, inside a twin's body, the column parameter of that
# twin bound to it (`_LiftBodyCtx.items`).
function _lift_all_value(cell, name, lb, bound)
    ctx = cell.ctx
    # Inside a twin's body the column is a parameter: its own columns are
    # bound where the twin is called (`_lift_resolve_hoisted!`).
    node = _lift_all_node(cell, name, lb, bound; resolve = ctx === nothing)
    node === nothing && return nothing
    ctx === nothing && return node
    for (hp, n2, l2) in ctx.items
        n2 == name && isequal(l2, lb) && return hp
    end
    k = length(ctx.items) + 1
    hp = "__col$k"
    while hp in ctx.used
        k += 1
        hp = "__col$k"
    end
    push!(ctx.used, hp)
    push!(ctx.items, (hp, name, lb))
    return hp
end

# The call of `name`'s all-columns twin with the bindings `lb` lifted at
# `cell`, or nothing when they depend on the element or a body loop.
function _lift_all_node(cell, name, lb, bound; resolve::Bool = true)
    refs = cell.refs::_LiftRefs
    decl = refs.registry[name]
    body = _raw_get(decl, "body", nothing)
    (
        _lift_op(body) == "faq" && !isempty(_lift_outputs(body)) &&
            length(_lift_outputs(body)) == length(_lift_output_slots(body))
    ) || return nothing
    # Column buffers accept named axes or dense positional axes starting at 1.
    # Other coordinate ranges still work through the ordinary element call.
    # An axis named by a parameter is the index set this call binds it to.
    params = _lift_params(decl)
    for o in _lift_outputs(body)
        r = get(_lift_ranges(body), o, nothing)
        if r isa AbstractVector
            (length(r) == 2 && first(r) == 1 && last(r) isa Real && isinteger(last(r))) || return nothing
        else
            axis = _raw_get(r, "from", nothing)
            (axis !== nothing && isempty(_raw_get(r, "of", ()))) || return nothing
            axis in params && (axis = get(lb, axis, axis))
            set = _raw_get(cell.index_sets, axis, nothing)
            kind = set isa IndexSet ? set.kind : _raw_get(set, "kind", nothing)
            kind in ("interval", "derived") || return nothing
        end
    end
    for f in _lift_free_names(refs, name)
        (f in bound || _mount_lift_resolve(cell.shapes, cell.path, f) === nothing) && return nothing
    end
    arr = _lift_array_params(refs, name)
    lifted_arr = String[]
    colp = OrderedDict{String, Any}()
    nb = OrderedDict{String, Any}()
    for p in params
        v = get(lb, p, p)
        if p in arr
            v isa AbstractString || return nothing
            column = _lift_var(cell, v, bound)
            if column !== nothing
                _lift_has_axes(cell, column) && push!(lifted_arr, p)
            elseif v in bound || v in cell.lift_loops || v in cell.own_loops || _lift_reads_component(cell, v, bound)
                return nothing
            end
            nb[p] = v
        else
            kind, val = _lift_column_value(cell, v, bound)
            kind === :bad && return nothing
            kind === :col ? (colp[p] = val) : (nb[p] = val)
        end
    end
    cols = sort!(collect(keys(colp)))
    placement = _lift_param_placement(cell, lifted_arr, nb, bound)
    key = (
        :all, name, sort(lifted_arr), cols, cell.path, cell.stored_variables === refs.initial_storage,
        placement === nothing ? nothing : placement.axes,
    )
    tname = get(refs.twins, key, nothing)
    if tname === nothing
        used = _mount_lift_names!(Set{String}(), body)
        union!(used, params)
        qs = _fresh_loops(used, refs.nlift)
        union!(used, qs)
        sc = Set{String}(p for p in params if !(p in arr) && !haskey(colp, p))
        bctx = _LiftBodyCtx(Set{String}(params), Set{String}(cols), Any[], used)
        bcell = _mount_lift_cell(
            cell.shapes, cell.path, qs, String[], String[], cell.where, cell.index_sets;
            refs, params = Set{String}(vcat(lifted_arr, cols)), value_params = sc, ctx = bctx,
            stored_variables = cell.stored_variables, placement
        )
        wb = try
            _lift_whole_body(bcell, body, Set{String}())
        catch e
            (e isa SubsystemRefError && e.code == ERROR_CODES.LIFT_OVER_UNSUPPORTED) || rethrow()
            refs.twins[key] = ""
            return nothing
        end
        out = copy(wb)
        out["output_idx"] = Any[qs..., _lift_output_slots(wb)...]
        ranges = OrderedDict{String, Any}(q => _lift_range(a) for (q, a) in zip(qs, refs.axes))
        for (k, r) in pairs(_lift_ranges(wb))
            ranges[string(k)] = r
        end
        out["ranges"] = ranges
        tname = _lift_unique_name(refs, name * "__liftall")
        kept = _lift_drop_unread!(out, params)
        refs.added[tname] = OrderedDict{String, Any}(
            "params" => Any[kept..., (first(it) for it in bctx.items)...], "body" => out
        )
        refs.hoisted[tname] = bctx.items
        refs.twinq[tname] = qs
        refs.twins[key] = tname
    end
    isempty(tname) && return nothing
    for (p, v) in colp
        nb[p] = v
    end
    resolve && (_lift_resolve_hoisted!(cell, tname, nb, bound) || return nothing)
    _lift_prune_bindings!(refs, tname, nb)
    return OrderedDict{String, Any}("op" => "apply_operator", "args" => Any[], "name" => tname, "bindings" => nb)
end

# Bind, at a call of the twin `tname` with bindings `nb` at `cell`, each
# column parameter the twin's body gained: the column its body named, with the
# twin's parameters read as this call binds them.
function _lift_resolve_hoisted!(cell, tname, nb, bound)
    refs = cell.refs::_LiftRefs
    items = get(refs.hoisted, tname, nothing)
    (items === nothing || isempty(items)) && return true
    sub = Dict{String, Any}(k => v for (k, v) in nb)
    for (q, l) in zip(refs.twinq[tname], cell.lift_loops)
        sub[q] = l
    end
    for (hp, rname, tlb) in items
        slb = OrderedDict{String, Any}(k => _lift_substitute(v, sub) for (k, v) in tlb)
        val = _lift_all_value(cell, rname, slb, bound)
        val === nothing && return false
        nb[hp] = val
    end
    return true
end

# Drop the bindings of parameters the twin `tname` no longer declares.
function _lift_prune_bindings!(refs::_LiftRefs, tname, nb)
    decl = get(refs.added, tname, nothing)
    decl === nothing && return nb
    keep = Set{String}(_lift_params(decl))
    for k in collect(keys(nb))
        k in keep || delete!(nb, k)
    end
    return nb
end

# The parameters `params` the lifted body `body` reads (a `faq`'s input list
# aside); a name it does not read is also dropped from those lists.
function _lift_drop_unread!(body, params)
    reads = Set{String}()
    function names(e)
        return if e isa AbstractString
            push!(reads, String(e))
        elseif e isa AbstractVector
            _each(names, e)
        elseif e isa AbstractDict
            for (k, v) in e
                (k == "args" && _lift_op(e) == "faq") && continue
                names(v)
            end
        end
    end
    names(body)
    kept = String[p for p in params if p in reads]
    # A `faq`'s input list names only what the body reads: an input the
    # lifted body no longer reads (an array now read through a column
    # parameter) would otherwise be taken for a free read of the component.
    _visit_json(body) do _, n
        if _is_object(n) && _lift_op(n) == "faq" && haskey(n, "args")
            args = n["args"]
            any(a -> a isa AbstractString && !(a in reads), args) &&
                (n["args"] = Any[a for a in args if !(a isa AbstractString && !(a in reads))])
        end
        return true
    end
    return kept
end

# Drop, to a fixed point, every parameter of an added twin its body does not
# read, and its binding at every call of the twin (in the equations and in
# the twins' bodies). A body can stop reading a parameter once a reference in
# it takes a column instead (an array read only by the column), and a call
# that still passed the array would pass it bare.
function _lift_prune_twins!(lifted, refs::_LiftRefs)
    while true
        changed = false
        for (_, decl) in refs.added
            ps = _lift_params(decl)
            kept = _lift_drop_unread!(decl["body"], ps)
            length(kept) == length(ps) && continue
            decl["params"] = Any[kept...]
            changed = true
        end
        changed || return nothing
        prune = function (_, n)
            if _is_apply_node(n)
                decl = get(refs.added, string(_raw_get(n, "name", "")), nothing)
                if decl !== nothing && haskey(n, "bindings")
                    keep = Set{String}(_lift_params(decl))
                    b = n["bindings"]
                    for k in collect(keys(b))
                        string(k) in keep || delete!(b, k)
                    end
                end
            end
            return true
        end
        for (_, decl) in refs.added
            _visit_json(prune, decl["body"])
        end
        _mount_lift_systems(lifted) do system, _
            _visit_json(prune, get(system, "equations", Any[]))
        end
    end
    return
end
