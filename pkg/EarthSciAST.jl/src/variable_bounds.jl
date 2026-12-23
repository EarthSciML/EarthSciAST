# Variable bounds `lb` / `ub` (esm-spec §6.3.2): the version gate and the four
# validity rules. The rewrite flattening applies to a bound
# (esm-libraries-spec §4.7.5, "Bounds follow the renaming") is the bound site
# of the expression-site walk (expression_sites.jl).

# ============================================================================
# Version gate
# ============================================================================

"""
    reject_variable_bounds_pre_v21(raw_data)

Reject `lb` or `ub` on a model variable in a file declaring `esm` < 2.1.0, and a
bound in the expression form (a JSON object) in a file declaring `esm` < 2.7.0
(esm-spec §6.3.2, "Version gate"), with `variable_bounds_version_too_old` at the
pointer of the first such field. Runs on the raw JSON before schema validation,
so the author sees the version hint rather than an unknown-property error. Only
this file's inline models and subsystems are read: a `{ref}` subsystem is
another file, gated against its own version when it is mounted.
The rules are the `variable_bounds` and `variable_bound_expressions` rows of
[`_VERSION_GATES`](@ref).
"""
function reject_variable_bounds_pre_v21(raw_data)
    _check_version_gate(_VERSION_GATES.variable_bounds, raw_data)
    return _check_version_gate(_VERSION_GATES.variable_bound_expressions, raw_data)
end

# The pointer of the first `lb` / `ub` in a raw model or inline subsystem whose
# value `keep` accepts, in document order (a variable's `lb` before its `ub`, a
# model's own variables before its subsystems), or `nothing`.
function _first_raw_bound(model, at::String; keep = Returns(true))
    _is_object(model) || return nothing
    vars = _raw_get(model, "variables")
    if vars !== nothing && _is_object(vars)
        for (vname, v) in pairs(vars)
            _is_object(v) || continue
            for field in ("lb", "ub")
                _raw_haskey(v, field) && keep(_raw_get(v, field)) &&
                    return _pointer(at, "variables", vname, field)
            end
        end
    end
    subs = _raw_get(model, "subsystems")
    if subs !== nothing && _is_object(subs)
        for (sname, sub) in pairs(subs)
            p = _first_raw_bound(sub, _pointer(at, "subsystems", sname); keep = keep)
            p === nothing || return p
        end
    end
    return nothing
end

# ============================================================================
# Validation
# ============================================================================

"""
    validate_variable_bounds(file::EsmFile; toplevel=nothing, index=nothing) -> Vector{StructuralError}

The validity rules of esm-spec §6.3.2 over every variable of every model and
inline subsystem, at `/models/M[/subsystems/S…]/variables/v`:

1. a reference that does not resolve is `undefined_variable` at `…/lb` (`/ub`);
2. a referenced variable whose declared shape is neither scalar nor the bounded
   variable's is `variable_bound_shape_mismatch`;
3. a reference to the bounded variable itself, or to an observed whose
   definition reaches it through observed definitions, is
   `variable_bound_circular`;
4. two numeric bounds with `lb > ub` are `variable_bounds_inverted` at the
   variable.

A bound in the expression form (Q-151) is checked by rules 1-3 at every free
reference inside it, each finding at the bound's own pointer with `reference`
the offending reference. A reference resolves as a variable reference in the
declaring component's expressions does (§4.6, "References inside a component":
by its first segment, a local subsystem head never falling back to the top
level), through the same resolver and observed-definition
graph [`validate_coupling_cycles`](@ref) uses (`_scoped_observed_graph`), so the
two walks cannot disagree about what a name means or where a definition stops.
An unresolved reference is not checked against rules 2 and 3.
"""
function validate_variable_bounds(
        file::EsmFile; toplevel = nothing, index = nothing, resolution_only = false
    )::Vector{StructuralError}
    errors = StructuralError[]
    file.models === nothing && return errors
    _any_bound(file) || return errors
    index === nothing && (index = _scoped_index(file))
    g = resolution_only ? nothing : _scoped_observed_graph(file; toplevel, index)
    resolve = g === nothing ? _scoped_resolver(
            toplevel === nothing ? index.members : toplevel, index.components
        ) : g.resolve
    indep = _indep_var(file)
    for name in sort!(collect(keys(file.models)))
        _foreach_component(
            file.models[name], _pointer("", "models", name); scope = name, sorted = true
        ) do m, p, _, s
            _check_variable_bounds!(errors, index, g, resolve, m, s, p, indep)
        end
    end
    return errors
end

function _any_bound(file::EsmFile)
    has(m::Model) = any(v -> v.lb !== nothing || v.ub !== nothing, values(m.variables)) ||
        any(p -> has(p.second), model_subsystems(m))
    return any(has, values(file.models))
end

# The references a bound makes, each checked by rules 1-3: a reference form's
# name, or every free reference of an expression form in sorted order (the
# independent variable `indep` is a reference to no variable); none for a
# number.
_bound_references(::Any, ::String) = ()
_bound_references(b::String, ::String) = (b,)
_bound_references(b::ASTExpr, indep::String) =
    sort!(String[r for r in free_variables(b) if r != indep])

# The bounds of one component's own variables (not its subsystems').
function _check_variable_bounds!(
        errors::Vector{StructuralError}, index::_ScopedIndex, g, resolve,
        model::Model, scoped_path::String, pointer::String, indep::String
    )
    for vname in sort!(collect(keys(model.variables)))
        var = model.variables[vname]
        vpointer = _pointer(pointer, "variables", vname)
        for (field, bound) in (("lb", var.lb), ("ub", var.ub)), ref in _bound_references(bound, indep)
            _check_bound_reference!(
                errors, index, g, resolve, model, vname, scoped_path, field, ref, _pointer(vpointer, field)
            )
        end
        if g !== nothing && var.lb isa Real && var.ub isa Real && var.lb > var.ub
            _report!(
                errors, ERROR_CODES.VARIABLE_BOUNDS_INVERTED,
                vpointer,
                "'$scoped_path.$vname' has lb $(var.lb) greater than ub $(var.ub)",
                Dict{String, Any}("variable" => vname, "lb" => var.lb, "ub" => var.ub)
            )
        end
    end
    return errors
end

function _check_bound_reference!(
        errors::Vector{StructuralError}, index::_ScopedIndex, g, resolve, model::Model,
        vname::String, scoped_path::String, field::String, ref::String, pointer::String
    )
    self = "$scoped_path.$vname"
    # Rule 1: the reference resolves as an expression's free variable would.
    target = resolve(scoped_path, ref)
    if target === nothing
        _report!(
            errors, ERROR_CODES.UNDEFINED_VARIABLE,
            pointer,
            "Variable \"$(_scoped_name(scoped_path, ref, keys(model.subsystems)))\" " *
                "referenced as the $field of '$self' but not declared",
            Dict{String, Any}("variable" => ref, "bound" => field)
        )
        return
    end
    g === nothing && return
    details = Dict{String, Any}("variable" => vname, "bound" => field, "reference" => ref)

    # Rule 2: declared shapes, compared by index-set name. A reaction-system
    # species declares no shape and reads as scalar.
    var = model.variables[vname]
    own_shape = var.shape === nothing ? String[] : collect(String, var.shape)
    ref_shape = something(_declared_shape_of(index, target), String[])
    if !isempty(ref_shape) && ref_shape != own_shape
        show_shape(s) = isempty(s) ? "(scalar)" : "[" * join(s, ", ") * "]"
        _report!(
            errors, ERROR_CODES.VARIABLE_BOUND_SHAPE_MISMATCH,
            pointer,
            "The $field of '$self' references '$target', shaped $(show_shape(ref_shape)); " *
                "a bound must be scalar or the bounded variable's shape $(show_shape(own_shape))",
            details
        )
    end

    # Rule 3: the variable itself, or an observed whose definition reaches it.
    chain = target == self ? String[self] : _observed_chain_to(g, target, self)
    chain === nothing && return
    message = length(chain) == 1 ?
        "The $field of '$self' refers to '$self' itself" :
        "The $field of '$self' refers to '$target', whose definition depends on " *
        "'$self' ($(join(chain, " -> ")))"
    _report!(
        errors, ERROR_CODES.VARIABLE_BOUND_CIRCULAR,
        pointer,
        message,
        details
    )
    return
end

# The chain of scoped names from the observed `from` to `goal` through observed
# definitions (`[from, …, goal]`), or `nothing` when none reaches it. A name
# with no definition in `g.defs` — a state, a parameter, an algebraic unknown,
# a species — ends its branch: its value is not computed from anything else.
# Breadth-first, so the reported chain is a shortest one; successors are
# visited in sorted order so it is the same chain on every run.
function _observed_chain_to(g, from::String, goal::String)
    haskey(g.defs, from) || return nothing
    parent = Dict{String, String}(from => from)
    queue = String[from]
    while !isempty(queue)
        v = popfirst!(queue)
        haskey(g.defs, v) || continue
        succ = Set{String}()
        for ref in _observed_dependency_names(g.defs[v])
            w = g.resolve(g.scope[v], ref)
            w === nothing || push!(succ, w)
        end
        for w in sort!(collect(succ))
            haskey(parent, w) && continue
            parent[w] = v
            if w == goal
                chain = String[w]
                while chain[1] != from
                    pushfirst!(chain, parent[chain[1]])
                end
                return chain
            end
            push!(queue, w)
        end
    end
    return nothing
end
