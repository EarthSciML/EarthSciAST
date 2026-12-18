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

    # Expand references in the selected component with the registry closed in
    # the leaf's scope. The rewrite handles both array-role and elementwise
    # template arguments after substitution.
    name = "__lift_over"
    doc = OrderedDict{String, Any}("models" => OrderedDict{String, Any}(name => component))
    lifted = expand_document(doc)["models"][name]
    shapes, equations = _mount_lift_shapes(lifted)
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

    for (path, eq) in equations
        _mount_lift_equation!(eq, path, shapes, leaf_sets, axes, axis_size, where)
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
end

function _mount_lift_cell(shapes, path, lift_loops, own_loops, own_axes, where, index_sets, output_faq = nothing)
    return _MountLiftCell(
        shapes, path, lift_loops, own_loops, Dict{String, String}(zip(own_axes, own_loops)),
        where, index_sets, output_faq
    )
end

_lift_var(cell, name, bound) =
    name isa AbstractString && !(name in bound) ? _mount_lift_resolve(cell.shapes, cell.path, name) : nothing

function _lift_gather(cell, name, key)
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
        _mount_lift_fail(cell.where, "found a definition reference after expansion")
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
    out = copy(e)
    bound = _lift_bound(e, Set{String}())
    inner = Dict(k => v for (k, v) in substitution if !(k in bound))
    for key in (_MOUNT_LIFT_VALUE_KEYS..., "values")
        haskey(e, key) && (out[key] = _lift_substitute(e[key], inner))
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
        # An empty region stays empty with the lift axes prepended; its value is
        # never read (esm-spec §4.3.2), so it is not lifted.
        _makearray_region_empty(region) && return 0
        outputs = _lift_op(filling) == "faq" ? _lift_outputs(filling) : String[]
        if !isempty(outputs)
            filling = _lift_uncaptured_faq(filling, used)
            outputs = _lift_outputs(filling)
            length(outputs) == count ||
                _mount_lift_fail(cell.where, "whole `makearray` region FAQ must have one output loop per result axis")
            region_cell = _mount_lift_cell(
                cell.shapes, cell.path, cell.lift_loops, outputs, own_axes, cell.where, cell.index_sets, filling
            )
            return _lift_prepend_faq(region_cell, filling, lifted_ranges)
        end
        all(b -> length(b) == 2 && first(b) isa Integer && first(b) == last(b), region) ||
            _mount_lift_fail(cell.where, "a scalar `makearray` region value requires a single cell along each original axis")
        scalar_cell = _mount_lift_cell(cell.shapes, cell.path, cell.lift_loops, String[], String[], cell.where, cell.index_sets)
        ranges = merge(lifted_ranges, OrderedDict{String, Any}(zip(cell.own_loops, region)))
        return _lift_faq(
            _lift_at_cell(scalar_cell, filling), vcat(cell.lift_loops, cell.own_loops), ranges
        )
    end
    return out
end

function _mount_lift_equation!(eq, path, shapes, index_sets, axes, axis_size, mount_noun)
    lhs, rhs = eq["lhs"], eq["rhs"]
    target, kind = _mount_lift_target(lhs, rhs)
    where = "$mount_noun, equation for $(repr(lhs))"
    target === nothing && _mount_lift_fail(where, "requires a variable, an identity indexed definition, `D(x)`, or `ic(x)`")
    key = _mount_lift_resolve(shapes, path, target)
    key === nothing && _mount_lift_fail(where, "requires a component variable on the left-hand side")
    own_axes = shapes[key]
    used = _mount_lift_names!(Set{String}(), lhs)
    _mount_lift_names!(used, rhs)
    loops = _fresh_loops(used, length(axes) + length(own_axes))
    union!(used, loops)
    lift_loops, own_loops = loops[1:length(axes)], loops[(length(axes) + 1):end]
    lifted_ranges = OrderedDict{String, Any}(l => _lift_range(a) for (l, a) in zip(lift_loops, axes))
    lifted_rhs = if _lift_op(rhs) == "faq" && !isempty(_lift_outputs(rhs))
        rhs = _lift_uncaptured_faq(rhs, used)
        own_loops = _lift_outputs(rhs)
        length(own_loops) == length(own_axes) ||
            _mount_lift_fail(where, "right-hand-side FAQ output rank differs from the result rank")
        read_axes = String[something(_lift_from(rhs, l), a) for (l, a) in zip(own_loops, own_axes)]
        cell = _mount_lift_cell(shapes, path, lift_loops, own_loops, read_axes, where, index_sets, rhs)
        _lift_prepend_faq(cell, rhs, lifted_ranges)
    else
        allunique(own_axes) || _mount_lift_fail(where, "cannot gather a result shaped over the same axis twice")
        cell = _mount_lift_cell(shapes, path, lift_loops, own_loops, own_axes, where, index_sets)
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
