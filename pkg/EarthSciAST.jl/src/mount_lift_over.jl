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

function _apply_mount_lift(component, raw_axes, leaf_sets, host_sets, env, where)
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
    lifted = _to_ordered(component)::OrderedDict{String, Any}
    _, equations = _mount_lift_shapes(lifted)
    registry = _component_templates(lifted)
    refs = isempty(registry) ? nothing : _LiftRefs(registry, OrderedDict{String, Any}(), Dict{Any, Any}(), length(axes), where)
    sizes = Dict{String, Any}()
    axis_size(axis) = get!(() -> _mount_lift_axis_size(host_sets, axis, env), sizes, axis)

    _mount_lift_systems(lifted) do system, path
        for key in ("discrete_events", "continuous_events", "events", "reactions")
            value = get(system, key, nothing)
            value === nothing && continue
            key == "reactions" && value isa AbstractVector && isempty(value) && continue
            _mount_lift_fail(where, "does not lift `$key` in system '$path'")
        end
        delete!(system, "tests")
        delete!(system, "examples")
        for (name, decl) in pairs(get(system, "variables", OrderedDict()))
            key = _mount_lift_key(path, name)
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

    task_local_storage(_LIFT_REFS_KEY, refs) do
        for ((path, eq), (_, expanded_eq)) in zip(equations, expanded_equations)
            _mount_lift_equation!(eq, expanded_eq["rhs"], path, shapes, leaf_sets, axes, axis_size, where; refs)
        end
    end
    if refs !== nothing && !isempty(refs.added)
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
end

function _mount_lift_cell(
        shapes, path, lift_loops, own_loops, own_axes, where, index_sets, output_faq = nothing;
        refs = nothing, params = Set{String}(), value_params = Set{String}()
    )
    return _MountLiftCell(
        shapes, path, lift_loops, own_loops, Dict{String, String}(zip(own_axes, own_loops)),
        where, index_sets, output_faq, refs, params, value_params
    )
end

function _lift_var(cell, name, bound)
    (name isa AbstractString && !(name in bound)) || return nothing
    name in cell.value_params && return nothing
    name in cell.params && return String(name)
    return _mount_lift_resolve(cell.shapes, cell.path, name)
end

function _lift_gather(cell, name, key)
    key in cell.params && _mount_lift_fail(cell.where, "cannot read the array parameter '$name' elementwise in a lifted definition")
    indices = copy(cell.lift_loops)
    for axis in cell.shapes[key]
        loop = get(cell.at, axis, nothing)
        loop === nothing && _mount_lift_fail(cell.where, "cannot read '$name' without a result loop over '$axis'")
        push!(indices, loop)
    end
    return _lift_index(name, indices)
end

const _MOUNT_LIFT_VALUE_KEYS = ("args", "expr", "filter", "key", "lower", "upper")
const _MOUNT_LIFT_FAQ_KEYS = ("expr", "filter", "key")
const _MOUNT_LIFT_SHAPE_OPS = _ops_with(:shape_remap)

function _lift_bound(node, bound)
    inner = union(bound, keys(_lift_ranges(node)), _lift_outputs(node))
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

function _lift_expr_node(cell, node, bound, memo)
    op = _lift_op(node)
    if op == "index"
        args = get(node, "args", [])
        isempty(args) && return node
        base = first(args)
        indices = Any[_lift_at_cell(cell, i, bound, memo) for i in @view(args[2:end])]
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
        if _lift_var(cell, base, bound) !== nothing
            indices = vcat(cell.lift_loops, indices)
        elseif _lift_reads_component(cell, base, bound)
            if _lift_op(base) == "faq" && !isempty(indices) && length(_lift_output_slots(base)) == length(indices)
                base = _lift_indexed_faq(cell, base, bound)
            else
                _mount_lift_fail(cell.where, "cannot read an `index` into a component expression per cell")
            end
        end
        out = copy(node)
        out["args"] = Any[base, indices...]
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
    out = copy(node)
    inner = _lift_bound(node, bound)
    for key in _MOUNT_LIFT_VALUE_KEYS
        haskey(node, key) && (out[key] = _lift_at_cell(cell, node[key], inner, memo))
    end
    return out
end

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
    n = length(cell.lift_loops)
    for key in _MOUNT_LIFT_FAQ_KEYS
        _visit_json(get(out, key, nothing)) do _, child
            op = _lift_op(child)
            op == "faq" && return false
            if op == "index"
                args = child["args"]
                if length(args) > n && first(args) isa AbstractString &&
                        args[2:(n + 1)] == cell.lift_loops && !(first(args) in inputs)
                    push!(inputs, first(args))
                end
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
function _lift_uncaptured_faq(node, used)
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
    fresh = _fresh_loops(used, length(shadowed))
    union!(used, fresh)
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
    for (i, loop) in enumerate(outputs)
        axis = _lift_from(node, loop)
        target = axis !== nothing ? get(cell.at, axis, nothing) :
            length(outputs) == length(cell.own_loops) ? cell.own_loops[i] : nothing
        target === nothing && _mount_lift_fail(cell.where, "cannot gather an array-valued `faq` without a corresponding result axis")
        substitution[loop] = axis === nothing ?
            _lift_inline_coordinate(cell, node, loop, _lift_position(cell, target), 1) : target
    end
    return _lift_gather_faq(cell, node, outputs, substitution, bound)
end

# A nested makearray is read positionally. Later regions take precedence,
# and a region's output FAQ is indexed relative to the region's origin.
function _lift_nested_makearray(cell, node, bound)
    coordinates = [_lift_position(cell, loop) for loop in cell.own_loops]
    value = 0.0
    for (region, filling) in zip(node["regions"], node["values"])
        length(region) == length(cell.own_loops) ||
            _mount_lift_fail(cell.where, "nested `makearray` rank differs from the result rank")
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
            length(outputs) == length(region) ||
                _mount_lift_fail(cell.where, "nested `makearray` region FAQ rank differs from the result rank")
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
    out["output_idx"] = vcat(cell.lift_loops, cell.own_loops)
    out["ranges"] = merge(lifted_ranges, _lift_ranges(node))
    return out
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
    out["regions"] = [vcat(lift_bounds, region) for region in regions]
    out["values"] = map(regions, node["values"]) do region, filling
        filling isa Number && return filling
        outputs = _lift_op(filling) == "faq" ? _lift_outputs(filling) : String[]
        if !isempty(outputs)
            filling = _lift_uncaptured_faq(filling, used)
            outputs = _lift_outputs(filling)
            length(outputs) == count ||
                _mount_lift_fail(cell.where, "whole `makearray` region FAQ must have one output loop per result axis")
            region_cell = _mount_lift_cell(
                cell.shapes, cell.path, cell.lift_loops, outputs, own_axes, cell.where, cell.index_sets, filling;
                refs = cell.refs, params = cell.params
            )
            return _lift_prepend_faq(region_cell, filling, lifted_ranges)
        end
        all(b -> length(b) == 2 && first(b) isa Integer && first(b) == last(b), region) ||
            _mount_lift_fail(cell.where, "a scalar `makearray` region value requires a single cell along each original axis")
        scalar_cell = _mount_lift_cell(
            cell.shapes, cell.path, cell.lift_loops, String[], String[], cell.where, cell.index_sets;
            refs = cell.refs, params = cell.params
        )
        ranges = merge(lifted_ranges, OrderedDict{String, Any}(zip(cell.own_loops, region)))
        return _lift_faq(
            _lift_at_cell(scalar_cell, filling), vcat(cell.lift_loops, cell.own_loops), ranges
        )
    end
    return out
end

function _mount_lift_equation!(eq, expanded_rhs, path, shapes, index_sets, axes, axis_size, mount_noun; refs = nothing)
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
        faq = _lift_uncaptured_faq(faq, used)
        own_loops = _lift_outputs(faq)
        length(own_loops) == length(own_axes) ||
            _mount_lift_fail(where, "right-hand-side FAQ output rank differs from the result rank")
        read_axes = String[something(_lift_from(faq, l), a) for (l, a) in zip(own_loops, own_axes)]
        cell = _mount_lift_cell(shapes, path, lift_loops, own_loops, read_axes, where, index_sets, faq; refs)
        if _lift_op(rhs) == "faq" || !allunique(read_axes)
            _lift_prepend_faq(cell, faq, lifted_ranges)
        else
            ranges = copy(lifted_ranges)
            for (loop, axis) in zip(own_loops, read_axes)
                ranges[loop] = get(_lift_ranges(faq), loop, _lift_range(axis))
            end
            _lift_faq(_lift_at_cell(cell, rhs, Set{String}(own_loops)), vcat(lift_loops, own_loops), ranges)
        end
    else
        allunique(own_axes) || _mount_lift_fail(where, "cannot gather a result shaped over the same axis twice")
        cell = _mount_lift_cell(shapes, path, lift_loops, own_loops, own_axes, where, index_sets; refs)
        if _lift_op(rhs) == "makearray"
            _lift_whole_makearray(cell, rhs, own_axes, lifted_ranges, axis_size, used)
        else
            ranges = merge(lifted_ranges, OrderedDict{String, Any}(l => _lift_range(a) for (l, a) in zip(own_loops, own_axes)))
            _lift_faq(_lift_at_cell(cell, rhs), loops, ranges)
        end
    end
    eq["rhs"] = lifted_rhs
    kind == "indexed" && (eq["lhs"] = target)
    if kind == "D"
        output = vcat(lift_loops, own_loops)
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
end
_LiftRefs(registry, added, twins, nlift, where) = _LiftRefs(registry, added, twins, nlift, where, Dict{String, Set{String}}())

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
            foreach(a -> walk(a, bound), e)
        elseif e isa AbstractDict
            if _is_apply_node(e)
                foreach(v -> walk(v, bound), values(_raw_get(e, "bindings", OrderedDict())))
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
    nb = OrderedDict{String, Any}()
    for p in params
        v = _raw_get(b, p, p)
        if p in arr
            if v isa AbstractString && _lift_var(cell, v, bound) !== nothing
                push!(lifted_arr, p)
                nb[p] = v
            elseif !_lift_reads_component(cell, v, bound)
                nb[p] = v
            else
                _mount_lift_fail(cell.where, "cannot pass a computed array to '$name' per cell")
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
    key = (name, sort(lifted_arr), own_axes, cell.path, whole)
    tname, qs, es = get(refs.twins, key, (nothing, String[], String[]))
    if tname === nothing
        used = _mount_lift_names!(Set{String}(), body)
        union!(used, params)
        qs = _fresh_loops(used, refs.nlift)
        union!(used, qs)
        es = _fresh_loops(used, length(own_axes))
        bcell = _mount_lift_cell(
            cell.shapes, cell.path, qs, es, own_axes, cell.where, cell.index_sets;
            refs, params = Set{String}(lifted_arr), value_params = Set{String}(setdiff(params, lifted_arr))
        )
        newbody = whole ? _lift_whole_body(bcell, body, Set{String}()) : _lift_at_cell(bcell, body)
        base = name * (whole ? "__liftcol" : "__lift")
        tname = base
        n = 1
        while haskey(refs.registry, tname) || haskey(refs.added, tname)
            n += 1
            tname = base * string(n)
        end
        refs.added[tname] = OrderedDict{String, Any}("params" => Any[params..., qs..., es...], "body" => newbody)
        refs.twins[key] = (tname, qs, es)
    end
    for (q, l) in zip(qs, cell.lift_loops)
        nb[q] = l
    end
    for (e, l) in zip(es, cell.own_loops)
        nb[e] = _lift_position(cell, l)
    end
    return OrderedDict{String, Any}("op" => "apply_operator", "args" => Any[], "name" => tname, "bindings" => nb)
end
