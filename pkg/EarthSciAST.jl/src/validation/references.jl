# Reference integrity: model, expression, coupling and system references.

"""
    validate_reference_integrity(file::EsmFile; views = nothing, tables = nothing, names = nothing, index = nothing) -> Vector{StructuralError}

Validate that all variable references can be resolved through the hierarchy.
`views` are the top-level models' validation views (`_units_view`: each
template reference kept, carrying the names its body reads), `tables` their
template tables, `names` the document-wide name sets (`_document_names`) and
`index` the declaration index, all from the validation pass's context when
the caller has one.
"""
function validate_reference_integrity(
        file::EsmFile; views = nothing, tables = nothing, names = nothing, index = nothing
    )::Vector{StructuralError}
    errors = StructuralError[]
    names === nothing && (names = _document_names(file))

    # Validate model variable references. A COUPLED model — operator-composed or
    # a coupling target — is checked against the DOCUMENT-WIDE declared names plus
    # the §6.4 `_var` placeholder (see `validate_model_references`): composition
    # merges the participating systems' scopes, so a cross-system bare reference
    # is legitimate, while a name declared NOWHERE in the document is still an
    # `undefined_variable`.
    if file.models !== nothing
        for (model_name, model) in file.models
            append!(
                errors, validate_model_references(
                    file, model, _pointer("", "models", model_name);
                    model_name = model_name,
                    is_coupled = (model_name ∈ names.coupled), views = views, tables = tables,
                    names = names
                )
            )
        end
    end

    # A model's dotted references (esm-spec §4.6).
    append!(errors, _local_scoped_ref_errors(file))

    if file.reaction_systems !== nothing
        for (rs_name, rs) in file.reaction_systems
            append!(errors, _reaction_system_references(file, rs_name, rs, names))
        end
    end

    # Validate coupling references
    if file.coupling_roles === nothing
        for (i, coupling_entry) in enumerate(file.coupling)
            if index === nothing && (
                    coupling_entry isa CouplingCouple ||
                        (coupling_entry isa CouplingOperatorCompose && coupling_entry.translate !== nothing)
                )
                index = _scoped_index(file)
            end
            append!(errors, validate_coupling_references(file, coupling_entry, _pointer("", "coupling", i); index))
        end
    else
        append!(errors, _check_coupling_library_roles(file))
    end

    # esm-spec §10.10.3: a mis-bound `coupling_import` is a bad edge, and the
    # scoped-reference check MUST see the expanded edges.
    append!(errors, _validate_imported_coupling_edges(file; index))

    return errors
end

# The references of a reaction system and its subsystems at every depth, each
# read in the component that carries it (esm-spec §4.6): the constraint
# equations, parameter update rules, events and inline tests are the same sites
# as a model's and report `undefined_variable` for a bare name nothing declares
# (`validate_reaction_consistency` reports one in a `rate`, as
# `undefined_parameter`); a dotted name that resolves nowhere, in any of them or
# in a `rate`, is `unresolved_scoped_ref`. A bare name is checked against the
# component's species and parameters plus the document's implicit names, widened
# to the document scope when the system is coupled, exactly as
# `validate_model_references` scopes a model.
function _reaction_system_references(file::EsmFile, rs_name::AbstractString, rs::ReactionSystem, names)
    errors = StructuralError[]
    is_coupled = rs_name ∈ names.coupled
    shared = is_coupled ? copy(names.declared) : Set{String}()
    is_coupled && push!(shared, _OPERATOR_PLACEHOLDER_VAR)
    union!(shared, keys(file.index_sets))
    push!(shared, _indep_var(file))
    union!(shared, names.coordinates)
    union!(shared, names.injected)
    index = _scoped_index(file)
    suffixes = nothing
    _foreach_component(rs, _pointer("", "reaction_systems", rs_name); scope = rs_name, sorted = true) do c, p, _, owner
        scope = union(shared, String[sp.name for sp in c.species], String[q.name for q in c.parameters])
        crossing = _crossing_binders(c.constraint_equations, _pointer(p, "constraint_equations"), nothing)
        foreach_expression(c, p; subsystems = false) do e, at, kind
            kind === :rate || kind in _REFERENCE_CHECKED_SITES || return nothing
            site_scope = scope
            if kind === :test_reference
                suffixes === nothing && (suffixes = _declared_parameter_suffixes(file))
                site_scope = union(scope, suffixes)
            end
            kind === :rate || append!(errors, validate_expression_references(file, e, at; scope = _side_scope(crossing, at, _RefScope(site_scope))))
            index.complete || return nothing
            for ref in sort!(collect(_dotted_free_reads(e)))
                (ref in site_scope || _resolve_declaration(index, owner, ref) !== nothing) && continue
                _report!(
                    errors, ERROR_CODES.UNRESOLVED_SCOPED_REF, at,
                    "Scoped reference '$ref' cannot be resolved", Dict{String, Any}("variable" => ref)
                )
            end
            return nothing
        end
    end
    return errors
end

# The runner builds scalar suffixes separately from the array-name scope.
function _declared_parameter_suffixes(file::EsmFile)
    replaced = Set{String}(
        entry.to for entry in file.coupling
            if entry isa CouplingVariableMap &&
            (entry.transform isa ASTExpr || entry.transform in ("param_to_var", "conversion_factor"))
    )
    params = String[
        name for (name, member) in _scoped_index(file).members
            if !(name in replaced) && (
                member.kind === :parameter ||
                (member.decl isa ModelVariable && member.decl.type === ParameterVariable)
            ) &&
            !_is_array_shape(member.decl.shape)
    ]
    return Set{String}(suffix for (suffix, names) in NameTable(params).by_suffix if length(names) == 1)
end

# The document-wide name sets reference integrity scopes with, computed once
# per pass (a validation pass's context carries the same fields).
_document_names(file::EsmFile) = (
    coupled = _coupled_system_names(file), declared = _document_declared_names(file),
    coordinates = _coordinate_names(file), injected = _callback_injected_names(file),
)

function _binding_roles_by_component(bind::AbstractDict)
    roles_by_component = Dict{String, Union{Vector{String}, String}}()
    for (role, component) in bind
        push!(get!(Vector{String}, roles_by_component, component), role)
    end
    return roles_by_component
end

# The component a `bind` points a role at for `ref`, and the role(s) that point
# there. A bind value may be a dotted subsystem path (`Parent.Child`, §10.10.1),
# so the LONGEST bound component that prefixes the reference wins; a reference
# no bind covers falls back to its own head segment.
function _bound_component_for(roles_by_component::AbstractDict, ref::AbstractString)
    component = ref
    while !isempty(component)
        haskey(roles_by_component, component) && break
        dot = findlast(==('.'), component)
        dot === nothing && break
        component = SubString(component, firstindex(component), prevind(component, dot))
    end
    roles = get(roles_by_component, component, "")
    if roles isa Vector{String}
        roles = join(sort!(roles), ", ")
        roles_by_component[component] = roles
    end
    return component, roles
end

"""
Validate the edges each `coupling_import` expands to (esm-spec §10.10.3).

`validate_coupling_references` walks the SOURCE `coupling` vector, where an
import is still `{type, ref, bind}` and its edges do not exist; a mis-bind (a
structurally complete `bind` that points a role at a component lacking a variable
the library references) is caught here. Each import is expanded here on its own, against the base the loader recorded for
the document, and its edges go through the same qualified-reference check a
hand-authored edge does. A finding is re-pointed at the import entry and names the
library, the role and the bound component. An import that cannot be expanded at
all (a missing library, an unbound role, ...) is left to flatten, which owns those
§10.11 diagnostics.
"""
function _validate_imported_coupling_edges(file::EsmFile; index = nothing)::Vector{StructuralError}
    errors = StructuralError[]
    # Expanding reads the library from disk; without the base the loader recorded
    # for the document, the ref would resolve against the working directory, so a
    # document with no known location is left to flatten.
    base = file.coupling_import_base
    base === nothing && return errors
    src = _DocumentSource()
    for (i, entry) in enumerate(file.coupling)
        entry isa CouplingImport || continue
        local edges
        try
            edges = _expand_one(
                _read_coupling_library(src, _ref_base(base), entry.ref),
                entry.ref, entry.bind, file
            )
        catch e
            # A library that does not load or bind is flatten's diagnostic.
            e isa InterruptException && rethrow()
            continue
        end
        roles_by_component = nothing
        for edge in edges
            if edge isa CouplingOperatorCompose
                edge.translate === nothing && continue
                index === nothing && (index = _scoped_index(file))
                for (ref, cause) in _unresolved_translate_endpoints(file, edge; members = index.members)
                    roles_by_component === nothing && (roles_by_component = _binding_roles_by_component(entry.bind))
                    component, roles = _bound_component_for(roles_by_component, ref)
                    _report!(
                        errors, ERROR_CODES.UNRESOLVED_SCOPED_REF, _pointer("", "coupling", i),
                        "coupling_import '$(entry.ref)' binds role '$roles' to '$component', " *
                            "which does not provide translate endpoint '$ref': $cause",
                        Dict{String, Any}(
                            "reference" => ref, "coupling_type" => "operator_compose",
                            "location" => "translate", "coupling_import" => entry.ref,
                            "role" => roles, "bound_component" => component,
                        )
                    )
                end
                continue
            end
            edge isa CouplingVariableMap || continue
            for (side, ref) in (("from", edge.from), ("to", edge.to))
                occursin('.', ref) || continue
                cause = try
                    resolve_qualified_reference(file, ref)
                    nothing
                catch e
                    isa(e, QualifiedReferenceError) ? e.message : rethrow()
                end
                cause === nothing && continue
                roles_by_component === nothing && (roles_by_component = _binding_roles_by_component(entry.bind))
                component, roles = _bound_component_for(roles_by_component, ref)
                _report!(
                    errors, ERROR_CODES.UNRESOLVED_SCOPED_REF,
                    _pointer("", "coupling", i),
                    "coupling_import '$(entry.ref)' binds role '$roles' to '$component', " *
                        "which does not provide '$ref' referenced by the library: " *
                        "cannot resolve '$side' reference '$ref': $cause",
                    Dict{String, Any}(
                        "reference" => ref,
                        "coupling_type" => "variable_map",
                        "direction" => side,
                        "coupling_import" => entry.ref,
                        "role" => roles,
                        "bound_component" => component,
                    )
                )
            end
        end
    end
    return errors
end

# The solved-for name an equation defines: a bare `VarExpr` LHS (`x = …`) or the
# first argument of an operator LHS (`D(x, t) = …`, `ic(x) = …`). These are the
# model's unknowns and are in scope for its equations even when not separately
# listed under `variables` (an ODE state may appear only as `D(u)`). Dotted
# cross-system targets are left to the qualified-reference resolver. Returns
# `nothing` when no bare local name can be extracted.
function _equation_lhs_target(eq::Equation)::Union{String, Nothing}
    lhs = eq.lhs
    if isa(lhs, VarExpr)
        return occursin('.', lhs.name) ? nothing : lhs.name
    elseif isa(lhs, OpExpr) && !isempty(lhs.args) && isa(lhs.args[1], VarExpr)
        name = lhs.args[1].name
        return occursin('.', name) ? nothing : name
    end
    return nothing
end

"""
    _indep_var(file::EsmFile) -> String

The document's independent (time) variable — `domain.independent_variable`, or
`"t"` when the document does not say. Never hard-code `"t"`: a document may
rename it (`tau`, `depth`). Also takes a `Domain` (or `nothing`) and, in
flatten.jl, a `FlattenedSystem`.
"""
_indep_var(domain::Union{Domain, Nothing})::String =
    domain === nothing ? "t" : domain.independent_variable
_indep_var(file::EsmFile)::String = _indep_var(file.domain)

# The spatial coordinate names every document may reference WITHOUT declaring
# them. v0.8.0 removed `Domain.spatial`, so a coordinate has no declaration site
# at all: it is named directly in an expression (the `x` of an expression initial
# condition, `0.5*(1 + tanh((x - 0.3)/0.15))`) and as the `dim` of a
# spatial `D` (its `wrt`) or of an open-tier op. It belongs to the DOMAIN, not to any `variables`
# block, so reporting it `undefined_variable` rejects a valid file.
const _CONVENTIONAL_COORDINATE_NAMES = ("x", "y", "z", "lon", "lat", "lev")

"""
    _coordinate_names(file::EsmFile) -> Set{String}

The implicitly-declared coordinate namespace: the conventional axis names plus
every axis the DOCUMENT itself names — the `dim` of a spatial operator and the
`wrt` of a SPATIAL derivative (a `wrt` naming the independent variable is time,
credited separately). Mirrors Go `coordinateNames`.
"""
function _coordinate_names(file::EsmFile)::Set{String}
    coords = Set{String}(_CONVENTIONAL_COORDINATE_NAMES)
    indep = _indep_var(file)

    # Every expression site of the document: a spatial `D` or a `dim` may sit
    # in any of them, in a subsystem or a reaction system as well.
    foreach_expression(file) do site, _, _
        foreach_subexpr_once(site) do e
            e isa OpExpr || return nothing
            e.dim !== nothing && !isempty(e.dim) && push!(coords, e.dim)
            e.wrt !== nothing && !isempty(e.wrt) && e.wrt != indep && push!(coords, e.wrt)
            return nothing
        end
    end
    return coords
end

"""
    _coupled_system_names(file::EsmFile) -> Set{String}

Every system a coupling entry NAMES — as a `systems` member (including the ROOT
of a dotted subsystem path) or as the system half of a `from`/`to` scoped
reference.

A COUPLED system does not own all the names its equations mention. An
operator-style model spells its operand as the §6.4 placeholder `_var`; a
`variable_map` supplies a value the target never declares; and its `equations`
may drive a state that lives in the system it is composed with, so its own
equation/unknown count need not balance. Equation balance and reference integrity
are therefore SKIPPED for these systems — the settled cross-binding rule (Go
`coupledSystemNames`, TS `coupledSystems`). Event consistency still runs, with
`_var` credited, which is where a genuinely undeclared event target is caught.
"""
function _coupled_system_names(file::EsmFile)::Set{String}
    coupled = Set{String}()
    add!(name::AbstractString) = begin
        isempty(name) && return
        push!(coupled, String(name))
        # A dotted endpoint ("Atmosphere.Chemistry.O3") couples the ROOT system
        # too — that is the model whose checks must relax.
        i = findfirst('.', name)
        i === nothing || push!(coupled, String(name[1:prevind(name, i)]))
    end
    for entry in file.coupling
        if entry isa CouplingOperatorCompose || entry isa CouplingCouple
            for s in entry.systems
                add!(s)
            end
        elseif entry isa CouplingVariableMap
            add!(entry.from); add!(entry.to)
        end
    end
    return coupled
end

"""
    _document_declared_names(file::EsmFile) -> Set{String}

Every name declared ANYWHERE in the document: each top-level model's `variables`,
each reaction system's `species` / `parameters`, and each data loader's
`variables`. This is the scope a data loader's `unit_conversion` expression
resolves against (a loader has no equations of its own, so its conversion may
scale a loaded field by a model's declared parameter). Mirrors TS
`documentDeclaredNames`.
"""
function _document_declared_names(file::EsmFile)::Set{String}
    names = Set{String}()
    if file.models !== nothing
        # `file.models` is `Dict{String,Model}` — no non-Model guard needed.
        for (_, model) in file.models
            union!(names, keys(model.variables))
        end
    end
    if file.reaction_systems !== nothing
        for (_, rs) in file.reaction_systems
            for sp in rs.species
                push!(names, sp.name)
            end
            for p in rs.parameters
                push!(names, p.name)
            end
        end
    end
    # A data source declares no variables of its own — the consuming
    # PARAMETER does, and it is already collected from its model above
    # (esm-spec §8).
    return names
end

"""
    _callback_injected_names(file::EsmFile) -> Set{String}

Every name a `callback` coupling entry INJECTS into the system it targets, read
off `coupling[i].config.callback_variables[j].name` (the config is raw JSON, so
this reads it defensively).

These are declaration sites (esm-spec §4.9.5, checker row (k)) and must be in
scope, or reference integrity reports a name the document really does declare.
The set is DOCUMENT-scoped rather than per-target: `config` is untyped, so the
target cannot be resolved reliably, and being slightly over-permissive here is
the right trade — a missed typo is a lesser harm than rejecting a valid file.
"""
function _callback_injected_names(file::EsmFile)::Set{String}
    names = Set{String}()
    for entry in file.coupling
        entry isa CouplingCallback || continue
        cfg = entry.config
        cfg === nothing && continue
        cvs = get(cfg, "callback_variables", nothing)
        cvs isa AbstractVector || continue
        for cv in cvs
            cv isa AbstractDict || continue
            nm = get(cv, "name", nothing)
            nm isa AbstractString && push!(names, String(nm))
        end
    end
    return names
end

# The expression sites (`EXPRESSION_SITE_KINDS`) of a model or reaction system
# whose names the reference-integrity check resolves against the component's
# scope. Not here: a reaction `rate` (`validate_reaction_consistency` reports
# `undefined_parameter` there), a data update's `from.unit_conversion`
# (`_check_update_unit_conversions!`) and a variable's `lb` / `ub`. An inline
# test's `from_file` reference (esm-spec §6.6.5 convention 3) is data, not an
# expression, and is not a site.
const _REFERENCE_CHECKED_SITES = (
    :equation_lhs, :equation_rhs, :initialization_lhs, :initialization_rhs,
    :constraint_lhs, :constraint_rhs, :guess, :update_when, :update_expression,
    :event_condition, :event_trigger, :affect, :affect_neg, :test_reference, :test_expression,
)

"""
    validate_model_references(file::EsmFile, model::Model, path::String) -> Vector{StructuralError}

Validate the variable references at every expression site of `model` and of
its model subsystems (an event's affect targets are names, not sites).
"""
function validate_model_references(
        file::EsmFile, model::Model, path::String;
        model_name::AbstractString = "",
        is_coupled::Bool = false, views = nothing, tables = nothing, names = nothing
    )::Vector{StructuralError}
    errors = StructuralError[]
    names === nothing && (names = _document_names(file))
    # The view's references carry the names their bodies read, at every site
    # of the model and of its subsystems. A subsystem of a coupled model is
    # composed along with its parent, so it is checked with the parent's scope
    # rule.
    view = isempty(model_name) ? model : _units_view(file, model_name, model, views)
    templates = isempty(model_name) ? nothing : _tpl_component_table(file, "models", model_name, tables)
    _foreach_component(view, path) do m, p, _
        _check_component_references!(errors, file, m, p, is_coupled, names; templates)
    end
    return errors
end

# The references at every expression site of one component (not its
# subsystems), `model` a validation view whose references carry the names
# their bodies read; `templates` the model's template table.
function _check_component_references!(
        errors, file::EsmFile, model::Model, path, is_coupled::Bool, names;
        templates = nothing
    )
    # Names in scope for this model's equations: its declared variables (state,
    # parameter, observed), the document-scoped `index_sets` registry (a
    # legitimate non-variable identifier namespace an aggregate may name — RFC
    # semiring-faq-unified-ir §5.2), and each equation's LHS target (a
    # solved-for unknown, e.g. an ODE state referenced as `D(u)` that is not
    # separately listed under `variables`). Bound loop indices are added per-node
    # during the descent (see `validate_expression_references`).
    #
    # A COUPLED model instead resolves against the DOCUMENT-WIDE declared names
    # plus the §6.4 `_var` placeholder: `operator_compose`/`couple` merge the
    # participating systems' scopes, so a cross-system bare reference is
    # legitimate, while a name declared nowhere is still an `undefined_variable`.
    # Mirrors Python's `global_symbols` and TS `documentDeclaredNames`.
    # The model's own variables are in scope either way: a subsystem's are not
    # among the document-wide (top-level) names.
    scope = Set{String}(keys(model.variables))
    is_coupled && push!(scope, _OPERATOR_PLACEHOLDER_VAR)
    union!(scope, keys(file.index_sets))
    for eq in model.equations
        target = _equation_lhs_target(eq)
        target === nothing || push!(scope, target)
    end

    # (a) The DOMAIN's names. Neither the independent variable nor a spatial
    # coordinate is an entry of any `variables` block, yet both are perfectly
    # legal references — a forcing spells `sin(t)`, an event trigger `t > 300`,
    # an expression initial condition `tanh((x - 0.3)/0.15)`. Credit them from
    # the document, so a document that renames the independent variable to `tau`
    # gets `tau` and not `t`.
    push!(scope, _indep_var(file))
    union!(scope, names.coordinates)

    # A model's variable table is NOT the complete set of declaration sites, and
    # checking every expression-bearing field makes that bite: a name declared
    # somewhere ELSE would be reported as `undefined_variable`. So the check
    # runs against the UNION of declaration sites.
    #
    # `coupling[i].config.callback_variables[j].name` is the one the corpus
    # caught: a callback INJECTS those names into the system it targets
    # (tests/coupling/callback_examples.esm declares
    # `external_temperature_forcing` exactly this way and nowhere else).
    union!(scope, names.injected)

    # Check every expression site (`_REFERENCE_CHECKED_SITES`) against `scope`.
    # A surviving `apply_expression_template` reference denotes its expansion
    # (esm-spec §9.6.4 rule 2), so what it reads is what its body reads: the
    # names the body reads from the caller (carried as bindings by the view)
    # and each binding the body uses in an expression position. One bound to a
    # scalar field (`K_manifold => "planar"` filling a `manifold`) or to a
    # range's `from` is a literal, not a read (`_tpl_reads_binding`).
    shared = is_coupled ? _RefScope(names.declared) : nothing
    local_scope = _RefScope(scope, shared, String[])
    reference_scope = nothing
    registry = templates === nothing ? nothing : templates.reg
    crossing = _crossing_binders(model.equations, _pointer(path, "equations"), registry)
    foreach_expression(model, path; subsystems = false) do e, at, kind
        kind in _REFERENCE_CHECKED_SITES || return nothing
        if kind === :test_reference
            reference_scope === nothing &&
                (reference_scope = _RefScope(_declared_parameter_suffixes(file), local_scope, String[]))
            append!(errors, validate_expression_references(file, e, at; scope = reference_scope, templates))
        else
            append!(errors, validate_expression_references(file, e, at; scope = _side_scope(crossing, at, local_scope), templates))
        end
        return nothing
    end
    return errors
end

# Op names and variable names are distinct namespaces (esm-spec §4.1): an op is
# named only by an `OpExpr`'s `op`, and a bare `VarExpr` is ALWAYS a variable
# reference — `gamma` is checked like any other name, never excused because the
# core op `gamma` exists.

# Every bare name inside a SUBSCRIPT expression, a template binding that the
# expansion reads only in one: `index(u, i+1)` is index space, so `i` is a loop
# index and the arithmetic around it is the stencil offset.
function _collect_index_names!(syms::Vector{String}, e::ASTExpr)
    if e isa VarExpr
        occursin('.', e.name) || push!(syms, e.name)
    elseif e isa OpExpr
        for a in e.args
            _collect_index_names!(syms, a)
        end
    end
    return syms
end

# The bare names in the subscripts of an `index` node.
_bare_subscripts(e::OpExpr) = String[
    a.name for a in @view(e.args[2:end]) if a isa VarExpr && !occursin('.', a.name)
]

# The bare `index` subscripts in `e` that no loop symbol around them, within
# `e`, binds. Computed once per distinct node.
function _free_subscripts(e::OpExpr, memo = IdDict{OpExpr, Set{String}}())::Set{String}
    return get!(memo, e) do
        out = Set{String}(e.op == "index" ? _bare_subscripts(e) : String[])
        foreach_child(c -> c isa OpExpr && union!(out, _free_subscripts(c, memo)), e)
        setdiff!(out, _bound_symbols(e))
    end
end

# Index symbols the reference checker credits into scope for THIS node's
# children. DELIBERATELY WIDER than expression.jl's `_bound_symbols` (the
# `free_variables` binder-subtraction set): validation answers "could this
# name legally appear here?", so it additionally credits bare subscripts
# (`index(u, i)`), a `makearray`'s grid indices and `bindings` KEYS (template formal parameters —
# the `binds_scope` flag in OPEXPR_FIELD_TABLE). `_bound_symbols` answers the
# narrower "does this node bind this symbol?" for dependency analysis, where
# widening would hide real free variables. Both must stay.
"""
    _bound_index_symbols(op::OpExpr) -> Vector{String}

The index / iteration symbols an operator node BINDS for its own child
expressions — loop positions and invented keys, NOT declared variables. They
are in scope for the node's descended children (an aggregate body, a filter
predicate, a grouping key, integral bounds) so a bound loop index such as the
`i` in `index(u, i)` is not mis-reported as undefined.

Mirrors Rust `bound_index_symbols` (structural.rs) and Go `boundIndexSymbols`
(validate.go). Binder sources: `output_idx` (aggregate surviving indices),
`ranges` keys (contraction loop variables), `int_var` (integral integration
variable, wire `var`), the bare positional element indices of an
`index(array, i, j, …)` node, a `makearray`'s grid indices, and `bindings` keys
(`apply_expression_template` formal parameters).

A stencil lowered into a `makearray` writes its grid indices only as subscripts,
so the `i` of `index(u, i)` in one value is the `i` of `index(u, i + 1)` in
another. A name is bound because of WHERE it appears, never because it is short.
"""
function _bound_index_symbols(op::OpExpr)::Vector{String}
    syms = String[]
    if op.output_idx !== nothing
        for x in op.output_idx
            x isa AbstractString && push!(syms, String(x))
        end
    end
    if op.ranges !== nothing
        for k in keys(op.ranges)
            push!(syms, String(k))
        end
    end
    op.int_var !== nothing && push!(syms, op.int_var)

    # NOTE: an `integral`'s `lower`/`upper` are NOT exempted. It is tempting to
    # call them coordinate-space bounds and wave them through — that would make
    # tests/valid/integral_operator_pide.esm pass, whose `lower` is an undeclared
    # `xmin` — but tests/invalid/undefined_variable_in_integral_bound.esm pins the
    # opposite: an undefined name in an integral bound IS `undefined_variable`.
    # The corpus decides, and it says the bounds are ordinary expressions. The
    # `xmin` in that "valid" fixture is therefore a fixture defect, not a checker
    # one, and is reported upstream rather than papered over here.
    if op.op == "index"
        append!(syms, _bare_subscripts(op))
    elseif op.op == "makearray"
        append!(syms, _free_subscripts(op))
    end
    if op.bindings !== nothing
        for k in keys(op.bindings)
            push!(syms, String(k))
        end
    end
    return syms
end

# Whether template `name` reads its binding `k` only in a subscript.
function _binding_is_subscript(templates, name, k)
    return try
        _tpl_binding_sentinel(k) in _tpl_index_reads(templates, name)
    catch err
        err isa ExpressionTemplateError || rethrow()
        false
    end
end

# The free loop symbols of a `makearray` with no `output_idx` (esm-spec §4.3.2):
# every bare name in a subscript of an `index` inside its `values`, a subscript
# binding of a template reference included. Such a name is the loop wherever the
# values read it, so `i * index(u, i)` reads no undeclared variable.
function _collect_makearray_loops!(syms::Vector{String}, ma::OpExpr, templates)
    ma.output_idx === nothing || isempty(ma.output_idx) || return syms
    foreach_subexpr_once(ma) do e
        e isa OpExpr || return
        if e.op == "index"
            for i in 2:length(e.args)
                _collect_index_names!(syms, e.args[i])
            end
        elseif templates !== nothing && _tpl_is_call(e) && e.bindings !== nothing
            for (k, b) in e.bindings
                _binding_is_subscript(templates, e.name, k) && _collect_index_names!(syms, b)
            end
        end
    end
    return syms
end

# The in-scope names at one node of the reference walk: the caller's set plus
# the symbols each enclosing node binds, as a chain (no copy of the set per
# binding node).
struct _RefScope
    base::Set{String}
    parent::Union{Nothing, _RefScope}
    bound::Vector{String}
end
_RefScope(base::Set{String}) = _RefScope(base, nothing, String[])

# `scope` for one side of an equation: with the symbols the other side binds for
# it (`_crossing_binders`), if any.
function _side_scope(crossing, at::String, scope::_RefScope)
    bound = get(crossing, at, nothing)
    return bound === nothing ? scope : _RefScope(scope.base, scope, bound)
end

# The symbols in scope on each side of `equations` (at the pointer `path`)
# before its own nodes bind any, by the side's pointer. A node binds its symbols
# inside itself only (esm-spec §4.3.1). Two sets cross the equals sign: what the
# left-hand side binds around the variable it defines or differentiates
# (`faq{i}(y[i])`, `index(y, i)`, under a `D` or not), and the right-hand
# `output_idx` of a bare-index definition.
function _crossing_binders(equations, path::String, registry)
    out = Dict{String, Vector{String}}()
    for (k, eq) in enumerate(equations)
        for (side, bound) in (("lhs", _rhs_output_idx(eq, registry)), ("rhs", _lhs_target_symbols(eq.lhs)))
            isempty(bound) || (out[_pointer(path, k, side)] = bound)
        end
    end
    return out
end

function _lhs_target_symbols(lhs)::Vector{String}
    syms = String[]
    target = lhs
    while target isa OpExpr && (_is_faq_op(target.op) || target.op in ("D", "index"))
        target.op == "D" || append!(syms, _bound_index_symbols(target))
        target.op == "index" && break
        target = _is_faq_op(target.op) ? target.expr_body : get(target.args, 1, nothing)
    end
    return syms
end

function _in_ref_scope(name::String, sc::_RefScope)
    s = sc
    while s !== nothing
        (name in s.base || name in s.bound) && return true
        s = s.parent
    end
    return false
end

"""
    validate_expression_references(file::EsmFile, expr::ASTExpr, path::String;
                                   scope::Union{Set{String},Nothing}=nothing) -> Vector{StructuralError}

Validate references in an expression tree.

Two independent checks run over the FULL expression child set — `args` plus the
sidecar fields (integral `lower`/`upper` bounds, a faq body
`expr`, a `filter` predicate, `makearray` `values`, an aggregate grouping `key`, and `apply_expression_template` `bindings` values),
matching Rust `for_each_child` / Go `validateExprNodeChildren`:

1. `operator_apply` operator names are always flagged (the format has no
   top-level `operators` block, esm-spec §9, so they never resolve).

2. When `scope` is supplied, each bare (non-dotted) `VarExpr` that is not in
   scope is reported as `undefined_variable`. In scope = a name in `scope`
   (the enclosing model/system's declared variables/parameters, its equation
   LHS targets, and the document `index_sets` names), the time variable `t`, a
   derivative form (`d(…)`), or an index symbol BOUND
   by an enclosing node (see [`_bound_index_symbols`]). Dotted `A.b` references
   are left to the qualified-reference resolver and never flagged here. When
   `scope === nothing` (event / coupling call sites) the bare-variable check is
   skipped, but the full child set is still descended so an `operator_apply`
   hidden outside `args` is not missed.
"""
function validate_expression_references(
        file::EsmFile, expr::ASTExpr, path::String;
        scope::Union{Set{String}, _RefScope, Nothing} = nothing, templates = nothing
    )::Vector{StructuralError}
    errors = StructuralError[]
    # `path` is the expression-bearing FIELD's pointer (`equations[i]/rhs`, an
    # observed `expression`, a `guesses` entry, an event trigger/condition, …).
    # A reference-integrity finding attaches at that FIELD (§7.1.2: "the node
    # that carries the defect"), NOT at the deepest leaf the walk descends into —
    # the corpus pins `undefined_variable` at `/models/M/equations/0/rhs`, never
    # at `/rhs/args/1`. The constant field root is threaded as `anchor`; no
    # diagnostic is leaf-local, so no leaf path is built (the descent still
    # visits every node so nothing goes unchecked).
    _check_expression_references!(
        errors, file, expr, path, path,
        scope isa Set{String} ? _RefScope(scope) : scope, templates
    )
    return errors
end

function _check_expression_references!(
        errors::Vector{StructuralError}, file::EsmFile,
        expr::ASTExpr, path::String, anchor::String,
        scope::Union{_RefScope, Nothing}, templates = nothing
    )
    if isa(expr, VarExpr)
        _check_bare_variable!(errors, expr.name, anchor, scope)
    elseif templates !== nothing && _tpl_is_call(expr)
        # A template reference read against its template table: its reads are
        # the bindings its expansion reads (`_tpl_reads_binding`); a binding
        # key names the callee's parameter and binds nothing of the caller's,
        # but a declared parameter's binding is substituted into the body, so
        # the body's own binders are in scope there (`_tpl_scope_binders`).
        for a in expr.args
            _check_expression_references!(errors, file, a, path, anchor, scope, templates)
        end
        b = expr.bindings
        if b !== nothing
            for k in sort!(collect(keys(b)))
                _tpl_reads_binding(templates, expr, k) || continue
                sc = scope
                if sc !== nothing && !startswith(k, _TPL_FREE) && !startswith(k, _TPL_OUT)
                    binders = try
                        _tpl_scope_binders(templates, expr.name)
                    catch err
                        err isa ExpressionTemplateError || rethrow()
                        Set{String}()
                    end
                    isempty(binders) || (sc = _RefScope(sc.base, sc, collect(binders)))
                end
                # A binding the expansion reads only in a subscript: its names
                # are index space there (`_bound_index_symbols`).
                if sc !== nothing && _binding_is_subscript(templates, expr.name, k)
                    sc = _RefScope(sc.base, sc, _collect_index_names!(String[], b[k]))
                end
                _check_expression_references!(errors, file, b[k], path, anchor, sc, templates)
            end
        end
    elseif isa(expr, OpExpr)
        # Extend the in-scope set with any index symbols this node binds, so a
        # bound loop index in a descended child is not flagged as undefined.
        child_scope = scope
        if scope !== nothing
            bound = _bound_index_symbols(expr)
            expr.op == "makearray" && _collect_makearray_loops!(bound, expr, templates)
            isempty(bound) || (child_scope = _RefScope(scope.base, scope, bound))
        end

        # `operator_apply`: the referenced operator can never resolve (v0.3.0
        # §9 closure). Flag it, and don't also treat the operator-name arg as a
        # bare undefined variable.
        skip_operator_arg = false
        if expr.op == "operator_apply" && !isempty(expr.args) && isa(expr.args[1], VarExpr)
            _report!(
                errors, ERROR_CODES.UNDEFINED_OPERATOR,
                anchor,
                "Operator '$(expr.args[1].name)' referenced but not defined"
            )
            skip_operator_arg = true
        end

        # Descend the full expression-bearing child set via the SHARED generated
        # walker (`foreach_child_with_path`, expression.jl — the same
        # OPEXPR_FIELD_TABLE-derived set `child_exprs` yields, with wire-key
        # path segments; mirrors Rust `for_each_child`). The `anchor` (field
        # root) is threaded UNCHANGED so any finding raised deeper still
        # attaches at the expression FIELD, not the leaf. The `operator_apply`
        # operator-name arg is skipped by its path (`args/0`), matching the
        # hand-written descent this replaces. Findings carry no leaf path, so
        # the descent builds none (`_foreach_child_field`: the same children in
        # the same order).
        _foreach_child_field(expr) do child, field, i
            (skip_operator_arg && field === :args && i == 1) && return
            _check_expression_references!(errors, file, child, path, anchor, child_scope, templates)
        end
    end
    # NumExpr / IntExpr are literals — no references to validate.
    return errors
end

# Flag a bare `VarExpr` name that is not in scope as `undefined_variable`.
# No-op when `scope === nothing` (scoped resolution not requested), for a dotted
# (qualified) reference (handled by the qualified-reference resolver), for a
# derivative form. An op name is not excused (esm-spec §4.1).
#
# The independent variable is not special-cased: it is credited into `scope`
# from the document (`_indep_var`, which a document may rename), together with
# the coordinate namespace; both belong to the DOMAIN, not to any `variables`
# block.
function _check_bare_variable!(
        errors::Vector{StructuralError}, name::String,
        path::String, scope::Union{Set{String}, _RefScope, Nothing}
    )
    scope === nothing && return errors
    occursin('.', name) && return errors
    startswith(name, "d(") && return errors
    if !(scope isa _RefScope ? _in_ref_scope(name, scope) : name in scope)
        _report!(
            errors, ERROR_CODES.UNDEFINED_VARIABLE,
            path,
            "Variable '$(_qualified_name(path, name))' referenced in equation is not declared",
            Dict{String, Any}("variable" => name)
        )
    end
    return errors
end

"""
    _local_scoped_ref_errors(file::EsmFile) -> Vector{StructuralError}

`unresolved_scoped_ref` for every dotted reference in an expression a model or
subsystem carries whose first segment is a key of that component's own
`subsystems` map, and whose rest that subsystem does not declare (esm-spec
§4.6, "References inside a component"). Such a reference is relative to the
component and never falls back to the top-level path it also spells. The
expressions are the component's equations (reported at the equation side,
`/models/A/equations/0/rhs`, with `equation_index`) and every other site
`_LOCAL_SCOPE_SITES` lists (reported at the site's pointer): its variables'
`update` expressions, its initialization equations, guesses and events (Q-150).
A bound is not among them: [`validate_variable_bounds`](@ref) reads it by the
same rule and reports it as `undefined_variable` (§6.3.2 rule 1). Each name is
reported once per site in sorted order. A path through a mount still held as an
unresolved [`SubsystemRef`](@ref) cannot be judged and is skipped. Any other
dotted reference walks from the top level, and is checked in equations and
updates.
"""
function _local_scoped_ref_errors(file::EsmFile)::Vector{StructuralError}
    errors = StructuralError[]
    index = _scoped_index(file)
    resolve = (scope, ref) -> !index.complete || haskey(file.index_sets, ref) ||
        _resolve_declaration(index, scope, ref) !== nothing
    for (name, model) in _sorted_models(file)
        _foreach_component(model, _pointer("", "models", name); scope = name, sorted = true) do c, p, _, scope
            for (i, eq) in enumerate(c.equations), (side, e) in (("lhs", eq.lhs), ("rhs", eq.rhs))
                _report_local_scoped_refs!(
                    errors, c, scope, e, _pointer(p, "equations", i, side),
                    Dict{String, Any}("equation_index" => i - 1), resolve
                )
            end
            foreach_expression(c, p; subsystems = false) do e, at, kind
                kind in _LOCAL_SCOPE_SITES || return nothing
                qualified = kind in (:update_when, :update_expression, :update_unit_conversion) ? resolve : nothing
                _report_local_scoped_refs!(errors, c, scope, e, at, Dict{String, Any}(), qualified)
                return nothing
            end
        end
    end
    return errors
end

# The sites besides a component's equations whose dotted references
# `_local_scoped_ref_errors` checks (esm-spec §4.6, Q-150).
const _LOCAL_SCOPE_SITES = (
    :initialization_lhs, :initialization_rhs, :guess,
    :update_when, :update_expression, :update_unit_conversion,
    :event_condition, :event_trigger, :affect, :affect_neg,
)

# Report every dotted reference in `e` whose head is a subsystem of `c` that
# does not declare the rest, at `pointer`, `details` extended by the reference.
function _report_local_scoped_refs!(errors, c::Model, scope, e::ASTExpr, pointer, details, resolve)
    for ref in sort!(collect(_dotted_free_reads(e)))
        segs = split(ref, '.')
        if !haskey(c.subsystems, segs[1])
            resolve === nothing && continue
            resolve(scope, ref) && continue
            _report!(
                errors, ERROR_CODES.UNRESOLVED_SCOPED_REF, pointer,
                "Scoped reference '$ref' cannot be resolved",
                merge(Dict{String, Any}("variable" => ref), details)
            )
            continue
        end
        _local_member_declared(c, segs) === false || continue
        head, rest = segs[1], join(segs[2:end], '.')
        _report!(
            errors, ERROR_CODES.UNRESOLVED_SCOPED_REF, pointer,
            "Scoped reference '$ref' cannot be resolved: '$head' is a subsystem " *
                "of '$scope', which declares no '$rest'",
            merge(Dict{String, Any}("variable" => ref), details)
        )
    end
    return errors
end

# Each scope stores only the names added at that level. The walk maintains
# one active set for membership tests and uses (size, fingerprint) to find
# candidate scopes with the same names, regardless of binder order.
struct _DottedRefScope
    parent::Union{Nothing, _DottedRefScope}
    bound::Vector{String}
    fingerprint::UInt
    id::Int
    seen::Base.IdSet{OpExpr}
end

function _dotted_scope_matches(scope::_DottedRefScope, active::Set{String})
    # The caller already matched cardinalities, so a subset check suffices
    # to resolve fingerprint collisions.
    while scope !== nothing
        all(in(active), scope.bound) || return false
        scope = scope.parent
    end
    return true
end

function _dotted_free_reads(expr::ASTExpr, scope_matches = _dotted_scope_matches)::Set{String}
    reads = Set{String}()
    active = Set{String}()
    scope = _DottedRefScope(nothing, String[], UInt(0), 0, Base.IdSet{OpExpr}())
    pending = Union{ASTExpr, _DottedRefScope}[expr]
    scopes_by_key = Dict{Tuple{Int, UInt}, Vector{_DottedRefScope}}()
    transitions = Dict{Tuple{Int, Vector{String}}, _DottedRefScope}()
    while !isempty(pending)
        node = pop!(pending)
        if node isa _DottedRefScope
            # The children have finished. Restore the enclosing scope.
            setdiff!(active, node.bound)
            scope = node.parent::_DottedRefScope
        elseif node isa VarExpr
            occursin('.', node.name) && !(node.name in active) && push!(reads, node.name)
        elseif node isa OpExpr
            node in scope.seen && continue
            push!(scope.seen, node)
            # As in free_variables, a node's own binders apply to its
            # children, while its wrt is read in the enclosing scope.
            wrt = node.wrt
            if wrt !== nothing && occursin('.', wrt) && !(wrt in active)
                push!(reads, wrt)
            end
            bound = filter!(_bound_symbols(node)) do name
                occursin('.', name) && !(name in active) || return false
                push!(active, name)
                return true
            end
            if !isempty(bound)
                # A canonical parent and the newly bound names determine the
                # child scope exactly, so a known transition needs no rescan.
                key = (scope.id, sort!(bound))
                child = get(transitions, key, nothing)
                if child === nothing
                    fingerprint = mapreduce(hash, xor, bound; init = scope.fingerprint)
                    candidates = get!(Vector{_DottedRefScope}, scopes_by_key, (length(active), fingerprint))
                    matching = findfirst(candidate -> scope_matches(candidate, active), candidates)
                    if matching === nothing
                        child = _DottedRefScope(scope, bound, fingerprint, length(transitions) + 1, Base.IdSet{OpExpr}())
                        push!(candidates, child)
                    else
                        child = candidates[matching]
                    end
                    transitions[key] = child
                end
                # Pop back to the actual parent, even when the canonical
                # child's first visit used a different binder order.
                scope = _DottedRefScope(scope, bound, child.fingerprint, child.id, child.seen)
                push!(pending, scope)
            end
            foreach_child(node) do child
                push!(pending, child)
            end
        end
    end
    return reads
end

"""
    _undefined_reference_errors(file::EsmFile) -> Vector{StructuralError}

Every reference, at any depth, in an equation (a component's `equations`, a
reaction system's `constraint_equations`), a reaction's `rate`, an
`update` rule's `when` / `expression` / `from.unit_conversion`, or a bound
(`lb` / `ub`, either form) that resolves nowhere (esm-spec §4.6, §6.3.2). A bare
name is read in the component that carries it, a dotted name by its first
segment. The code is `undefined_variable`, or in a reaction system
`undefined_parameter` for a bare name in a rate and `unresolved_scoped_ref` for a
dotted one (a model's are [`_local_scoped_ref_errors`](@ref)). Namespacing would emit such a name dangling, so flatten refuses it.
These are exactly the findings `validate` reports at those sites, by the same
walks and scopes: [`validate_model_references`](@ref) (a coupled component's
scope widened to the document's names, as there),
[`validate_reaction_consistency`](@ref), `_reaction_system_references`, `_check_update_unit_conversions!` and
[`validate_variable_bounds`](@ref).
"""
function _undefined_reference_errors(file::EsmFile)::Vector{StructuralError}
    found = StructuralError[]
    names = _document_names(file)
    conversion_scope = union(names.declared, keys(file.index_sets))
    for (name, model) in _sorted_models(file)
        p = _pointer("", "models", name)
        append!(
            found, validate_model_references(
                file, model, p; model_name = name, is_coupled = name in names.coupled, names
            )
        )
        _check_update_unit_conversions!(found, file, model, p, conversion_scope)
    end
    if file.reaction_systems !== nothing
        for rs_name in sort!(collect(keys(file.reaction_systems)))
            rs = file.reaction_systems[rs_name]
            append!(
                found, validate_reaction_consistency(
                    rs, _pointer("", "reaction_systems", rs_name); indep = _indep_var(file)
                )
            )
            append!(found, _reaction_system_references(file, rs_name, rs, names))
        end
    end
    append!(found, validate_variable_bounds(file; resolution_only = true))
    return filter(
        e -> e.error_type in _UNDEFINED_REFERENCE_CODES && occursin(_UNDEFINED_REFUSED_SITE, e.path),
        found
    )
end

const _UNDEFINED_REFERENCE_CODES =
    (ERROR_CODES.UNDEFINED_VARIABLE, ERROR_CODES.UNDEFINED_PARAMETER, ERROR_CODES.UNRESOLVED_SCOPED_REF)

# The pointers of the sites `_undefined_reference_errors` refuses at: an
# equation side, a reaction rate, an update rule's field, a bound.
const _UNDEFINED_REFUSED_SITE =
    r"/reactions/\d+/rate$|/(equations|constraint_equations)/\d+/(lhs|rhs)$|/update(/\d+)?/(when|expression|from/unit_conversion)$|/(lb|ub)$"

# A caller's array or provider key may bind a bare name for a build.
function _caller_supplies_reference(e::StructuralError, supplied_names)
    e.error_type in (ERROR_CODES.UNDEFINED_VARIABLE, ERROR_CODES.UNDEFINED_PARAMETER) || return false
    # Bounds require a declaration so that their shape can be checked.
    haskey(e.details, "bound") && return false
    name = get(e.details, "variable", nothing)
    return name isa String && !occursin('.', name) && name in supplied_names
end

# Whether the subsystem path `segs[1:end-1]` below `c` declares the member
# `segs[end]`; `nothing` when the walk meets an unresolved mount.
function _local_member_declared(c::Model, segs)
    for seg in segs[1:(end - 1)]
        next = get(c.subsystems, seg, nothing)
        next === nothing && return false
        next isa Model || return nothing
        c = next
    end
    return haskey(c.variables, segs[end])
end

# Try to resolve `ref` as a qualified reference; on failure push a
# StructuralError at `path` whose message is "<desc> '<ref>': <cause>".
# Non-QualifiedReferenceError exceptions are rethrown.
function _check_resolvable!(
        errors::Vector{StructuralError}, file::EsmFile,
        ref::String, path::String, desc::String,
        error_type::String; members = nothing
    )
    try
        _resolve_qualified_reference(file, ref, members)
    catch e
        if isa(e, QualifiedReferenceError)
            _report!(
                errors, error_type,
                path,
                "$desc '$ref': $(e.message)",
                Dict{String, Any}("reference" => ref)
            )
        else
            rethrow()
        end
    end
    return errors
end

# The names of a cross-system expression — a `variable_map` expression transform
# (esm-spec §10.4) or a `couple` connector expression (§10.3), at `path`: a
# dotted name must resolve (`unresolved_scoped_ref`), and a bare name other than
# a loop symbol the expression binds or the independent variable is
# `undefined_variable` (`_unscoped_names`, the rule flatten refuses with). `what`
# names the expression in the messages.
function _check_cross_system_expression!(
        errors::Vector{StructuralError}, file::EsmFile, expr::ASTExpr,
        path::String, what::AbstractString
    )
    append!(errors, validate_expression_references(file, expr, path))
    independent = _indep_var(file)
    for name in sort!(collect(free_variables(expr)))
        occursin('.', name) || continue
        try
            resolve_qualified_reference(file, name)
        catch e
            e isa QualifiedReferenceError || rethrow()
            _report!(
                errors, ERROR_CODES.UNRESOLVED_SCOPED_REF, path,
                "Variable \"$name\" referenced in $what does not resolve",
                Dict{String, Any}("variable" => name)
            )
        end
    end
    for name in _unscoped_names(expr, independent)
        _report!(
            errors, ERROR_CODES.UNDEFINED_VARIABLE, path,
            "Variable '$name' in $what is not fully scoped (`System.var`), not a " *
                "loop symbol the expression binds, and not the independent variable " *
                "'$independent' (esm-spec §10.3, §10.4)",
            Dict{String, Any}("variable" => name)
        )
    end
    return errors
end

# Every `couple` connector equation's `expression`, defaulting to `from`.
# The connector is raw JSON
# (`Dict{String,Any}` straight off the parser), so this reads it defensively
# rather than through the typed AST.
function _check_connector_expressions(
        file::EsmFile, entry::CouplingCouple,
        path::String, members
    )::Vector{StructuralError}
    errors = StructuralError[]
    eqs = get(entry.connector, "equations", nothing)
    eqs isa AbstractVector || return errors

    for (i, eq) in enumerate(eqs)
        eq isa AbstractDict || continue
        raw = get(eq, "expression", nothing)
        if raw === nothing
            from = get(eq, "from", nothing)
            from isa AbstractString || continue
            _check_resolvable!(
                errors, file, String(from), _pointer(path, "connector", "equations", i, "from"),
                "Cannot resolve connector source", ERROR_CODES.UNRESOLVED_SCOPED_REF; members
            )
            continue
        end
        expr = try
            raw isa ASTExpr ? raw : expression_from_json(raw)
        catch e
            e isa InterruptException && rethrow()
            continue    # a malformed expression is the schema's business
        end
        _check_cross_system_expression!(
            errors, file, expr,
            _pointer(path, "connector", "equations", i, "expression"),
            "connector equation expression"
        )
    end
    return errors
end

"""
    _check_coupling_role_references(file, coupling_entry, path) -> Vector{StructuralError}

Resolve a coupling library's role-scoped refs against its declared
`coupling_roles`. esm-spec §10.9 suspends ordinary §4.6 system resolution for a
library validated on its own and requires the top-level segment at every
§10.10.2 occurrence site to name a declared role instead. The site walk is shared
with the import-time check in `coupling_imports.jl`, so the two cannot drift.
"""
function _check_coupling_role_references(
        file::EsmFile, coupling_entry::CouplingEntry, path::String; used = nothing
    )::Vector{StructuralError}
    errors = StructuralError[]
    roles = file.coupling_roles === nothing ? Dict{String, Any}() : file.coupling_roles
    segments = _collect_role_segments(serialize_coupling_entry(coupling_entry))
    used === nothing || union!(used, segments)
    for role in sort!(collect(Iterators.filter(s -> !haskey(roles, s), segments)))
        _report!(
            errors, ERROR_CODES.COUPLING_EDGE_UNKNOWN_ROLE,
            path,
            "edge references '$role', which is not a declared role " *
                "(esm-spec §10.9: a coupling library's refs name a role in `coupling_roles`)",
            Dict{String, Any}("role" => role, "expected_in" => "coupling_roles")
        )
    end
    return errors
end

function _check_coupling_library_roles(file::EsmFile)::Vector{StructuralError}
    errors = StructuralError[]
    used = Set{String}()
    for (i, entry) in enumerate(file.coupling)
        path = _pointer("", "coupling", i)
        append!(errors, _check_coupling_role_references(file, entry, path; used))
    end
    isempty(errors) || return errors
    for role in sort!(collect(keys(file.coupling_roles)))
        role in used && continue
        _report!(
            errors, ERROR_CODES.COUPLING_ROLE_UNUSED, _pointer("", "coupling_roles", role),
            "role '$role' is declared but referenced by no edge (esm-spec §10.9)",
            Dict{String, Any}("role" => role)
        )
    end
    return errors
end

"""
    validate_coupling_references(file::EsmFile, coupling_entry::CouplingEntry, path::String) -> Vector{StructuralError}

Validate coupling references based on the specific coupling type.
Checks that systems, operators, and variable references can be resolved.
"""
function validate_coupling_references(
        file::EsmFile, coupling_entry::CouplingEntry, path::String; index = nothing
    )::Vector{StructuralError}
    errors = StructuralError[]

    # In a coupling-library file (esm-spec §10.9) an edge's system-naming
    # segments name declared ROLES, not systems, and the library holds no models
    # by definition — resolving them against the file's systems would reject
    # every well-formed library. `coupling_roles` is the sole positive
    # identifier of the kind.
    if file.coupling_roles !== nothing
        return _check_coupling_role_references(file, coupling_entry, path)
    end

    if isa(coupling_entry, CouplingOperatorCompose)
        # Validate that all referenced systems exist. The defect is carried by
        # the `systems` field (§7.1.2); the corpus pins `/coupling/i/systems`,
        # not the individual `/systems/j` element (TS emits the same).
        for system_name in coupling_entry.systems
            if !system_exists_in_file(file, system_name)
                _report!(
                    errors, ERROR_CODES.UNDEFINED_SYSTEM,
                    "$path/systems",
                    "System '$system_name' referenced in operator_compose coupling not found",
                    Dict{String, Any}("system" => system_name)
                )
            end
        end
        # esm-spec §10.2: every qualified `translate` endpoint names a variable.
        members = index === nothing ? nothing : index.members
        for (ref, cause) in _unresolved_translate_endpoints(file, coupling_entry; members)
            _report!(
                errors, ERROR_CODES.UNRESOLVED_SCOPED_REF, path,
                "operator_compose translate endpoint '$ref' names no variable: $cause",
                Dict{String, Any}(
                    "reference" => ref, "coupling_type" => "operator_compose",
                    "location" => "translate",
                )
            )
        end

    elseif isa(coupling_entry, CouplingCouple)
        # Validate that all referenced systems exist
        for system_name in coupling_entry.systems
            if !system_exists_in_file(file, system_name)
                _report!(
                    errors, ERROR_CODES.UNDEFINED_SYSTEM,
                    "$path/systems",
                    "System '$system_name' referenced in couple coupling not found",
                    Dict{String, Any}("system" => system_name)
                )
            end
        end

        # A connector equation may carry an `expression` over FULLY-QUALIFIED
        # cross-system names. It was never looked at — and the fixture that pins
        # it (tests/invalid/unresolved_scoped_ref_in_connector_expression.esm) was
        # only ever "rejected" by a bogus SchemaError from the JSON3-typed
        # connector (see `validate`). Fixing that error unmasked this hole, which
        # is exactly why an invalid fixture must be rejected for the RIGHT reason.
        members = index === nothing ? nothing : index.members
        append!(errors, _check_connector_expressions(file, coupling_entry, path, members))

    elseif isa(coupling_entry, CouplingVariableMap)
        # Validate 'from' reference
        if !validate_reference_syntax(coupling_entry.from)
            _report!(
                errors, ERROR_CODES.INVALID_REFERENCE_SYNTAX,
                "$path/from",
                "Invalid reference syntax: '$(coupling_entry.from)'"
            )
        else
            # A `variable_map` endpoint is a SCOPED reference (`System.var`); an
            # unresolvable one is `unresolved_scoped_ref` (§7.1), not the generic
            # `unresolved_reference` spelling.
            _check_resolvable!(
                errors, file, coupling_entry.from, "$path/from",
                "Cannot resolve 'from' reference", ERROR_CODES.UNRESOLVED_SCOPED_REF
            )
        end

        # Validate 'to' reference
        if !validate_reference_syntax(coupling_entry.to)
            _report!(
                errors, ERROR_CODES.INVALID_REFERENCE_SYNTAX,
                "$path/to",
                "Invalid reference syntax: '$(coupling_entry.to)'"
            )
        else
            _check_resolvable!(
                errors, file, coupling_entry.to, "$path/to",
                "Cannot resolve 'to' reference", ERROR_CODES.UNRESOLVED_SCOPED_REF
            )
        end

        # `transform` may be an EXPRESSION rather than one of the named string
        # transforms. Its names are cross-system references (esm-spec §10.4),
        # checked by the rule a connector expression follows too.
        if isa(coupling_entry.transform, ASTExpr)
            _check_cross_system_expression!(
                errors, file, coupling_entry.transform, "$path/transform",
                "a variable_map transform"
            )
        end

    elseif isa(coupling_entry, CouplingOperatorApply)
        # The format has no top-level `operators` block (esm-spec §9 closure),
        # so the referenced operator can never resolve — flag it.
        _report!(
            errors, ERROR_CODES.UNDEFINED_OPERATOR,
            "$path/operator",
            "Operator '$(coupling_entry.operator)' referenced in operator_apply coupling not found"
        )

    elseif isa(coupling_entry, CouplingCallback)
        # Basic validation - callback_id should be a non-empty string
        if isempty(coupling_entry.callback_id)
            _report!(
                errors, ERROR_CODES.EMPTY_CALLBACK_ID,
                "$path/callback_id",
                "Callback ID cannot be empty"
            )
        end

    elseif isa(coupling_entry, CouplingEvent)
        # Validate affect equations
        for (i, affect) in enumerate(coupling_entry.affects)
            _check_resolvable!(
                errors, file, affect.lhs, _pointer(path, "affects", i, "lhs"),
                "Cannot resolve affect target", ERROR_CODES.UNRESOLVED_AFFECT_TARGET
            )
            append!(errors, validate_expression_references(file, affect.rhs, _pointer(path, "affects", i, "rhs")))
        end

        # Validate negative affect equations if present
        if coupling_entry.affect_neg !== nothing
            for (i, affect) in enumerate(coupling_entry.affect_neg)
                _check_resolvable!(
                    errors, file, affect.lhs, _pointer(path, "affect_neg", i, "lhs"),
                    "Cannot resolve negative affect target", ERROR_CODES.UNRESOLVED_AFFECT_TARGET
                )
                append!(errors, validate_expression_references(file, affect.rhs, _pointer(path, "affect_neg", i, "rhs")))
            end
        end

        # Validate condition expressions if present (for continuous events)
        if coupling_entry.conditions !== nothing
            for (i, condition) in enumerate(coupling_entry.conditions)
                append!(errors, validate_expression_references(file, condition, _pointer(path, "conditions", i)))
            end
        end

        # Validate trigger expression if present (for discrete events)
        if coupling_entry.trigger !== nothing && isa(coupling_entry.trigger, ConditionTrigger)
            append!(errors, validate_expression_references(file, coupling_entry.trigger.expression, "$path/trigger/expression"))
        end
    end

    return errors
end

"""
    system_exists_in_file(file::EsmFile, system_name::String) -> Bool

Check if a system (model, reaction_system, data_loader, or operator) exists in
the ESM file. Delegates to [`find_top_level_system`](@ref) (types.jl) so the
top-level lookup (models, reaction systems, data loaders) lives in exactly one
place.

A coupling endpoint may name a SUBSYSTEM by its dotted path
(`AtmosphericChemistry.Aerosols`, `EmissionSources.Biogenic.Forest`), which is
the whole point of scoped references (§4.6). Only ever consulting the top-level
tables reported those as `undefined_system` and rejected the valid
tests/valid/scoped_refs_coupling.esm, so the dotted tail is now walked down the
subsystem tree.
"""
function system_exists_in_file(file::EsmFile, system_name::String)::Bool
    system, _ = find_top_level_system(file, system_name)
    system === nothing || return true

    # Dotted path: resolve the head against the top level, then walk the tail
    # through `subsystems`.
    segments = split(system_name, '.')
    length(segments) > 1 || return false
    root, _ = find_top_level_system(file, String(segments[1]))
    root isa Model || return false
    return _subsystem_at(root, segments[2:end]) !== nothing
end
