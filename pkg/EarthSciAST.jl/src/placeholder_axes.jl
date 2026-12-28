# The axes of `_var` (esm-spec §6.4, "Axes of `_var`" and "Another operator
# model's intermediate"): what an operator model gives a state with more axes than
# it uses, and what it reads of another operator model of the same system.
#
# The equations are read for one state with its other axes added to every
# intermediate, by the rewrite that `lift_over` applies to a mounted component
# (mount_lift_over.jl). A reference to a definition stays one.

# The pointer of the first `placeholder` of the raw models `models`, which are at
# `at`, and of their inline subsystems, in document order; or `nothing`.
function _first_raw_placeholder(models, at::String)
    _is_object(models) || return nothing
    for (name, model) in pairs(models)
        _is_object(model) || continue
        here = _pointer(at, name)
        _raw_haskey(model, "placeholder") && return _pointer(here, "placeholder")
        found = _first_raw_placeholder(_raw_get(model, "subsystems"), _pointer(here, "subsystems"))
        found === nothing || return found
    end
    return nothing
end

# ----------------------------------------------------------------------------
# What the operator models of a document use and read
# ----------------------------------------------------------------------------

"""
    _OperatorModels

The operator models of a document's `operator_compose` entries.

- `targets`: the systems each is composed onto. Two that share one are *peers*.
- `dependent`: the unknowns of each that depend on `_var`; `repeated`: those that
  have one instance per state; `shapes` and `definitions`: theirs, as authored.
- `declared`: the declared shape of `_var`, by the path of a model or subsystem.
- `used`: the index sets each uses, and the axes it gives `_var` without a
  declaration ([`_placeholder_use`](@ref)), filled on first use.
- `scalars`: each scalar state met, with its operator model and the axes that one
  declares: its grid is known only after the pointwise lift.
"""
struct _OperatorModels
    names::Vector{String}
    targets::Dict{String, Set{String}}
    dependent::Dict{String, Vector{String}}
    repeated::Set{String}
    shapes::Dict{String, Union{Nothing, Vector{String}}}
    definitions::Dict{String, ASTExpr}
    declared::Dict{String, Vector{String}}
    used::Dict{String, Tuple{Set{String}, Int}}
    lifted_references::Dict{Vector{String}, _LiftRefs}
    scalars::Vector{Tuple{String, String, Vector{String}}}
end

function _OperatorModels(st)
    names, targets = _operator_targets(st.file.coupling)
    declared = Dict{String, Vector{String}}()
    for b in names
        model = st.file.models === nothing ? nothing : get(st.file.models, b, nothing)
        model isa Model && _declared_axes!(declared, model, b, nothing)
    end
    ops = _OperatorModels(
        names, targets, Dict{String, Vector{String}}(), Set{String}(),
        Dict{String, Union{Nothing, Vector{String}}}(), Dict{String, ASTExpr}(), declared,
        Dict{String, Tuple{Set{String}, Int}}(), Dict{Vector{String}, _LiftRefs}(),
        Tuple{String, String, Vector{String}}[]
    )
    return _find_dependent!(ops, st)
end

# The operator models of the entries, and the systems each is composed onto.
function _operator_targets(entries)
    targets = Dict{String, Set{String}}()
    for e in entries
        e isa CouplingOperatorCompose || continue
        for b in Iterators.drop(e.systems, 1)
            push!(get!(targets, b, Set{String}()), first(e.systems))
        end
    end
    return _operator_names(entries), targets
end

_operator_peers(targets, b) =
    sort!(String[o for (o, onto) in targets if o != b && haskey(targets, b) && !isdisjoint(onto, targets[b])])
_operator_peers(ops::_OperatorModels, b) = _operator_peers(ops.targets, b)

# The declared shape of `_var` in `model` and in each subsystem, by path. A
# subsystem that declares none has the one around it.
function _declared_axes!(out, model::Model, path, around)
    shape = model.placeholder === nothing ? around : model.placeholder.shape
    shape === nothing || (out[path] = shape)
    for (name, sub) in model.subsystems
        sub isa Model && _declared_axes!(out, sub, "$path.$name", shape)
    end
    return out
end

# The unknowns that depend on `_var`, by operator model. One of an operator model
# does too when it reads one of a peer. `unknowns(b, others, fed)` finds those of
# `b`, given its peers', and `fed` the names each parameter is replaced by.
function _dependent_unknowns(unknowns, names, targets)
    found = Dict{String, Vector{String}}()
    while true
        now = Dict{String, Vector{String}}()
        for b in names
            others = String[n for o in _operator_peers(targets, b) for n in get(found, o, String[])]
            mine = unknowns(b, others)
            isempty(mine) || (now[b] = mine)
        end
        now == found && return found
        found = now
    end
    return
end

function _find_dependent!(ops::_OperatorModels, st)
    found = _dependent_unknowns((b, others) -> _placeholder_unknowns(st, b, others), ops.names, ops.targets)
    merge!(empty!(ops.dependent), found)
    foreach(empty!, (ops.repeated, ops.shapes, ops.definitions))
    for names in values(found), name in names
        observed = haskey(st.observeds, name)
        observed && push!(ops.repeated, name)
        ops.shapes[name] = (observed ? st.observeds : st.states)[name].shape
    end
    for fe in st.equations
        fe.eq.lhs isa VarExpr && haskey(ops.shapes, fe.eq.lhs.name) &&
            (ops.definitions[fe.eq.lhs.name] = fe.eq.rhs)
    end
    return ops
end

# Whether `entry` feeds a parameter of an operator model from an intermediate of
# a peer: it is then read for each state, like a read by name.
function _joins_operators(ops::_OperatorModels, st, entry::CouplingVariableMap)
    b = _component_root(entry.to)
    (haskey(ops.targets, b) && haskey(st.params, entry.to)) || return false
    names = _coupling_entry_names(entry)
    return any(o -> !isdisjoint(get(ops.dependent, o, ()), names), _operator_peers(ops, b))
end

# Count the parameter `name`, which an expression transform made an observed,
# among the declared unknowns, at its place in the document.
function _declare_observed!(st, name)
    haskey(st.observeds, name) || return st
    b = _component_root(name)
    rank = Dict{String, Int}()
    _foreach_component(st.file.models[b], ""; scope = b) do c, _, _, scope
        foreach(n -> rank["$scope.$n"] = length(rank), keys(c.variables))
    end
    component = Dict{String, Int}(c => k for (k, c) in enumerate(st.components))
    place(n) = (component[_component_root(n)], get(rank, n, 0))
    at = findfirst(n -> place(n) > place(name), st.declared_unknowns)
    insert!(st.declared_unknowns, something(at, length(st.declared_unknowns) + 1), name)
    _declared_order!(st.observeds, st.declared_unknowns)
    return st
end

# An expression as JSON, `_var` in its one spelling; and its expansion.
_raw_placeholder_expression(e) = _to_ordered(serialize_expression(_substitute_placeholder(e, PLACEHOLDER_VAR, PLACEHOLDER_VAR)))
_expanded(raw, st, where) = isempty(st.template_registry) ? raw : _expand_all(raw, st.template_registry, where)

"""
    _placeholder_use(ops, st, b) -> (Set{String}, Int)

The index sets that the operator model `b` uses (the declared shape of `_var`,
those of its variables and those its loops run over), and the most axes its
equations give `_var` when it declares none: the subscripts of a gather of it, or
the axes of an array that is the right side of its derivative, or an operand
there. Read on the expansion, which is what a reference denotes.
"""
function _placeholder_use(ops::_OperatorModels, st, b)
    return get!(ops.used, b) do
        axes, rank = Set{String}(), 0
        note(name) = name isa AbstractString && haskey(st.index_sets, name) && push!(axes, name)
        for fe in st.equations
            fe.owner == b || continue
            lhs, rhs = (_expanded(_raw_placeholder_expression(e), st, b) for e in (fe.eq.lhs, fe.eq.rhs))
            for side in (lhs, rhs)
                _visit_json(side) do _, node
                    _is_object(node) || return true
                    op = _lift_op(node)
                    for loop in keys(_lift_ranges(node))
                        note(_lift_from(node, loop))
                    end
                    if op == "integral"
                        foreach(k -> note(_raw_get(node, k, nothing)), ("var", "lower", "upper"))
                    elseif op == "index" && first(node["args"]) == PLACEHOLDER_VAR
                        rank = max(rank, length(node["args"]) - 1)
                    end
                    return true
                end
            end
            _lift_op(lhs) == "D" && first(lhs["args"]) == PLACEHOLDER_VAR &&
                (rank = max(rank, _authored_array_rank(rhs)))
        end
        for table in (st.states, st.params, st.observeds), (name, v) in table
            _component_root(name) == b && v.shape !== nothing && union!(axes, v.shape)
        end
        declared = [shape for (path, shape) in ops.declared if path == b || startswith(path, "$b.")]
        foreach(shape -> union!(axes, shape), declared)
        return axes, isempty(declared) ? rank : 0
    end
end

function _authored_array_rank(e)::Int
    op = _lift_op(e)
    op == "faq" && return length(_lift_output_slots(e))
    op == "makearray" && return maximum(length, _as_type(Vector{Any}, e["regions"]); init = 0)
    (op == "broadcast" || !isempty(op) && _is_scalar_op(op)) || return 0
    return maximum(_authored_array_rank, _as_type(Vector{Any}, _raw_get(e, "args", Any[])); init = 0)
end

# The axes of a state of shape `shape` that `b` does not use: none when `b` gives
# `_var` more axes than the others.
function _added_axes(ops::_OperatorModels, st, b, shape)
    used, rank = _placeholder_use(ops, st, b)
    added = String[axis for axis in shape if !(axis in used)]
    return rank > length(shape) - length(added) ? String[] : added
end

# The declared shape of `_var` in the model or subsystem at `path`.
function _declared_at(ops::_OperatorModels, path)
    while true
        haskey(ops.declared, path) && return ops.declared[path]
        parts = rsplit(path, '.'; limit = 2)
        length(parts) == 2 || return nothing
        path = first(parts)
    end
    return
end

# ----------------------------------------------------------------------------
# An operator model read for one state
# ----------------------------------------------------------------------------

# How the equations of an operator model are read for a state of shape `state`:
# `added` are its added axes, `shapes` and `placement` those of every name the
# equations read, less and with the added ones.
struct _StateFrame
    ops::_OperatorModels
    state::Vector{String}
    added::Vector{String}
    shapes::Dict{String, Vector{String}}
    stored::Dict{String, Vector{String}}
    placement::_LiftPlacement
    index_sets::Dict{String, Any}
    fixed_parameters::Set{String}
    where::String
end

# The placement of `axes` (`_LiftPlacement`), the axes `own` and those `added`.
function _axis_placement(axes, own, added)
    left = Union{Nothing, String}[own...]
    return map(axes) do axis
        k = findfirst(==(axis), added)
        k === nothing || return -k
        j = findfirst(==(axis), left)::Int
        left[j] = nothing
        return j
    end
end

"""
    _state_frame(ops, st, a, b, x) -> Union{_StateFrame, Nothing}

How the equations of the operator model `b` are read for the state `x` of `a`;
`nothing` when they are read as authored. Refuses a state without an index set
that `b` declares for `_var`.
"""
function _state_frame(ops::_OperatorModels, st, a, b, x)
    shape = String[something(st.states[x].shape, String[])...]
    axes, reordered = String[], false
    for (path, declared) in ops.declared
        (path == b || startswith(path, "$b.")) || continue
        union!(axes, declared)
        reordered |= declared != shape
    end
    if isempty(shape)
        isempty(axes) || push!(ops.scalars, (b, x, axes))
        return nothing
    end
    _check_placeholder_axes(b, x, axes, shape)
    added = _added_axes(ops, st, b, shape)
    isempty(added) && !reordered && return nothing

    where = "operator_compose($a + $b), the state '$x' of shape [$(join(shape, ", "))]"
    # The axes of every name the equations read, `nothing` while not known. An
    # axis that a dependent unknown gains comes after its own.
    owner = Dict{String, String}(n => o for o in [b; _operator_peers(ops, b)] for n in get(ops.dependent, o, ()))
    gained = Dict{String, Vector{String}}()
    full = Dict{String, Union{Nothing, Vector{String}}}(PLACEHOLDER_VAR => shape)
    undeclared = Dict{String, Any}()
    definitions = Dict{String, ASTExpr}(
        fe.eq.lhs.name => fe.eq.rhs for fe in st.equations if fe.eq.lhs isa VarExpr
    )
    pending = String[]
    for fe in st.equations
        fe.owner == b && append!(pending, _names_read(fe.eq.lhs, fe.eq.rhs))
    end
    while !isempty(pending)
        name = pop!(pending)
        haskey(full, name) && continue
        own, definition = nothing, nothing
        if haskey(owner, name)
            gained[name] = _added_axes(ops, st, owner[name], shape)
            own, definition = ops.shapes[name], get(ops.definitions, name, nothing)
        else
            v = get(st.observeds, name, nothing)
            if v !== nothing
                own, definition = v.shape, get(definitions, name, nothing)
            else
                v = get(st.states, name, get(st.params, name, nothing))
                v === nothing && continue
                own = v.shape
            end
        end
        if own === nothing && definition !== nothing
            full[name] = nothing
            undeclared[name] = _expanded(_raw_placeholder_expression(definition), st, where)
            append!(pending, _names_read(definition))
        else
            full[name] = vcat(something(own, String[]), get(gained, name, String[]))
        end
    end
    _saturate!() do
        changed = false
        for (name, raw) in undeclared
            spanned = String[]
            (full[name] === nothing && _mount_lift_span!(spanned, raw, "", full)) || continue
            full[name], changed = spanned, true
        end
        return changed
    end
    for name in keys(undeclared)
        spanned = something(full[name], String[])   # a cycle spans nothing
        more = get(gained, name, String[])
        full[name] = vcat(filter(!in(more), spanned), more)
    end

    shapes, stored = Dict{String, Vector{String}}(), Dict{String, Vector{String}}()
    placement = _LiftPlacement(Dict{String, Vector{Int}}(), Set{String}(), nothing)
    for (name, all_axes) in full
        own = shapes[name] = filter(!in(added), all_axes)
        haskey(gained, name) && (stored[name] = all_axes)
        length(own) < length(all_axes) || continue
        placement.axes[name] = _axis_placement(all_axes, own, added)
        # An array of another component that has an added axis is read at the cell.
        name == PLACEHOLDER_VAR || haskey(gained, name) || push!(placement.foreign, name)
    end
    return _StateFrame(
        ops, shape, added, shapes, stored, placement,
        Dict{String, Any}(n => _to_ordered(serialize_index_set(s)) for (n, s) in st.index_sets),
        Set{String}(n for (n, v) in st.params if v.update === nothing), where
    )
end

function _check_placeholder_axes(b, x, axes, shape)
    for axis in axes
        axis in shape || throw(PlaceholderAxisMissingError(b, x, shape, axis))
    end
    return
end

"""
    _check_lifted_axes(ops, st)

Refuse a scalar state that is lifted onto a grid without an index set that its
operator model declares for `_var` (esm-spec §6.4, "Axes of `_var`").
"""
function _check_lifted_axes(ops::_OperatorModels, st)
    for (b, x, axes) in ops.scalars
        name = get(st.merged_renames, x, x)
        v = get(st.states, name, nothing)
        (v === nothing || v.shape === nothing || isempty(v.shape)) && continue
        _check_placeholder_axes(b, name, axes, v.shape)
    end
    return
end

# The name `x` of the left side `faq(D(index(x, i…)); i…)`, or `nothing`.
function _derivative_at_cell(lhs)
    _lift_op(lhs) == "faq" || return nothing
    body = _raw_get(lhs, "expr", nothing)
    _lift_op(body) == "D" || return nothing
    read = only(body["args"])
    (_lift_op(read) == "index" && read["args"][2:end] == _lift_output_slots(lhs)) || return nothing
    return first(read["args"])
end

# The references of the operator models lifted over `added`: a definition lifted
# for one state serves every other with the same axes.
function _lifted_references(ops::_OperatorModels, st, added, where)
    isempty(st.template_registry) && return nothing
    refs = get!(ops.lifted_references, added) do
        _LiftRefs(
            Dict{String, Any}(), OrderedDict{String, Any}(), Dict{Any, Any}(), length(added), where, added,
            Set{String}()
        )
    end
    merge!(refs.registry, st.template_registry)
    return refs
end

"""
    _lift_for_state(frame, st, fe) -> (lhs, contributions)

The equation `fe` read for the state of `frame`, with the names as authored.
"""
function _lift_for_state(f::_StateFrame, st, fe)
    declared = _declared_at(f.ops, _definition_source(fe, fe.owner))
    isempty(f.added) && (declared === nothing || declared == f.state) && return fe.eq.lhs, fe.contribs
    shapes, placement = f.shapes, f.placement
    if declared !== nothing
        # Keep axes used outside the declaration, after the declared gather axes.
        rank = length(declared)
        declared = vcat(declared, filter(!in(declared), shapes[PLACEHOLDER_VAR]))
        shapes = merge(shapes, Dict(PLACEHOLDER_VAR => declared))
        axes = merge(placement.axes, Dict(PLACEHOLDER_VAR => _axis_placement(f.state, declared, f.added)))
        placement = _LiftPlacement(axes, placement.foreign, rank)
    end
    refs = _lifted_references(f.ops, st, f.added, f.where)
    lhs = fe.eq.lhs
    contribs = Contribution[]
    for c in fe.contribs
        lhs, rhs = _lift_sides(f, st, fe.eq.lhs, c.expr, shapes, placement, refs)
        push!(contribs, Contribution(rhs, c.origins))
    end
    return lhs, contribs
end

function _lift_sides(f::_StateFrame, st, lhs::ASTExpr, rhs::ASTExpr, shapes, placement, refs)
    left, right = _raw_placeholder_expression(lhs), _raw_placeholder_expression(rhs)
    whole = _lift_op(left) == "D"
    cell = _derivative_at_cell(left)
    # Whatever the document calls time.
    derivative(x) = OrderedDict{String, Any}("op" => "D", "args" => Any[x], "wrt" => "t")
    eq = OrderedDict{String, Any}("lhs" => whole ? derivative(only(left["args"])) : left, "rhs" => right)
    if cell !== nothing
        eq["lhs"] = derivative(cell)
        if _lift_op(right) != "faq" || isempty(_lift_output_slots(right))
            eq["rhs"] = merge(left, OrderedDict{String, Any}("expr" => right))
        elseif [get(_lift_ranges(right), l, nothing) for l in _lift_outputs(right)] !=
                [get(_lift_ranges(left), l, nothing) for l in _lift_outputs(left)]
            _placeholder_lift_refused(
                "$(f.where): the right side of a derivative written per cell needs the loops of the left side"
            )
        end
    end
    size(axis) = st.index_sets[axis].size
    try
        task_local_storage(_LIFT_REFS_KEY, refs) do
            _mount_lift_equation!(
                eq, _expanded(eq["rhs"], st, f.where), "", shapes, f.index_sets, f.added, size, f.where;
                refs, stored_variables = f.fixed_parameters, placement
            )
        end
    catch e
        (e isa SubsystemRefError && e.code == ERROR_CODES.LIFT_OVER_UNSUPPORTED) || rethrow()
        _placeholder_lift_refused(sprint(showerror, e))
    end
    if refs !== nothing && !isempty(refs.added)
        _lift_prune_twins!(OrderedDict{String, Any}("equations" => Any[eq]), refs)
        merge!(st.template_registry, refs.added)
    end
    if cell !== nothing
        wrt = _raw_get(left["expr"], "wrt", nothing)
        wrt === nothing || (eq["lhs"]["expr"]["wrt"] = wrt)
    end
    # A whole derivative stays one, as authored.
    return whole ? lhs : expression_from_json(eq["lhs"]), expression_from_json(eq["rhs"])
end

_placeholder_lift_refused(why) = throw(
    FlattenRefusal(ERROR_CODES.LIFT_OVER_UNSUPPORTED, "[$(ERROR_CODES.LIFT_OVER_UNSUPPORTED)] $why")
)

# The declaration `v` of the authored unknown `name` with the added axes, an
# array default with a copy for every cell of them.
function _lift_declaration(f::_StateFrame, st, name, v::ModelVariable)
    (isempty(f.added) || !haskey(f.stored, name)) && return v
    default = v.default
    if default isa AbstractArray
        sizes = [st.index_sets[axis].size for axis in f.added]
        all(n -> n isa Integer && !(n isa Bool), sizes) || _placeholder_lift_refused(
            "$(f.where): cannot replicate the array default of '$name' over [$(join(f.added, ", "))] " *
                "without folded integer sizes"
        )
        default = repeat(default; outer = (ntuple(Returns(1), ndims(default))..., sizes...))
    end
    return _reconstruct_fields(v; shape = f.stored[name], default = default)
end
_lift_declaration(::Nothing, _, _, v) = v
