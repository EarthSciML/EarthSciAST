# Declarations: system kind, reserved names, array defaults, variable_map units.

"""
    _check_system_kind!(errors, model, path)

esm-spec §6.3.1: a binding uses the `system_kind` DERIVATION when the field is
absent, and reports `system_kind_mismatch` when a present field contradicts it.
Recurses into subsystems.
"""
_check_system_kind!(errors::Vector{StructuralError}, model::Model, path::String) =
    (_foreach_component((m, p, _) -> _check_system_kind_here!(errors, m, p), model, path); errors)

function _check_system_kind_here!(errors::Vector{StructuralError}, model::Model, path::String)
    declared = declared_system_kind(model)
    derived = system_kind(model)
    if declared !== nothing && declared != derived
        _report!(
            errors, ERROR_CODES.SYSTEM_KIND_MISMATCH,
            "$path/system_kind",
            "Model declares system_kind '$declared' but its equations and " *
                "parameters derive '$derived'",
            Dict{String, Any}("declared" => declared, "derived" => derived)
        )
    end
    return errors
end

"""
    _reserved_declaration_names(indep::AbstractString) -> Dict{String,String}

Every name a declaration map may NOT spell, mapped to the reason it is reserved
(esm-spec §4.9.1.1).

Two symbols, both GLOBALLY scoped: the document's independent variable and the
§6.4 operator placeholder. §4.9.1.1 is the normative home of this set; the
sibling `reserved_index_symbol` rule for a `faq` binder reads the same
set, so the two cannot drift apart. (That sibling rule is currently implemented
only in the Rust binding; this one is implemented in all five.)

Spatial coordinate names are deliberately absent: they resolve as coordinates
only in a coordinate position (§11.4), and
`tests/valid/units_dimensional_analysis.esm` declares `x` as an ordinary
position variable.
"""
_reserved_declaration_names(indep::AbstractString)::Dict{String, String} = Dict{String, String}(
    String(indep) => "independent_variable",
    _OPERATOR_PLACEHOLDER_VAR => "operator_placeholder"
)

"""
    _check_reserved_declaration_names!(errors, names, container_path, owner, kind; indep)

`reserved_variable_name` for every declared `name` spelled with a globally-scoped
name (esm-spec §4.9.1.1).

The declaration never wins: the independent variable and `_var` are implicitly
declared in every component's expression scope (§4.9.1) and are resolved BY NAME
ahead of the declaration maps, so the implicit symbol shadows the declaration
rather than the other way round, which is why this is a hard error and not a
lint: every reader of the name would get the implicit symbol.

`names` is walked in sorted order: `Model.variables` is ordered but a reaction
system's species and parameters are vectors, and sorted is the ordering every
binding can produce.
"""
function _check_reserved_declaration_names!(
        errors::Vector{StructuralError},
        names, container_path::AbstractString,
        owner::AbstractString, kind::AbstractString;
        indep::AbstractString = "t"
    )
    reserved = _reserved_declaration_names(indep)
    for name in sort!(collect(String.(names)))
        why = get(reserved, name, nothing)
        why === nothing && continue
        role = why == "independent_variable" ? "the document's independent variable" :
            "the operator-model placeholder"
        _report!(
            errors, ERROR_CODES.RESERVED_VARIABLE_NAME,
            "$container_path/$name",
            "$owner declares a $kind named '$name', which is $role",
            Dict{String, Any}("name" => name, "reserved_as" => why)
        )
    end
    return errors
end

"""
    _check_reserved_file_names!(errors, file)

[`_check_reserved_declaration_names!`](@ref) over all three declaration maps of
`file` — every model's `variables` (subsystems included) and every reaction
system's `species` and `parameters` — in sorted order. Shared by `validate` and
by the build, which refuses the same declarations (see `esm_problem`).
"""
function _check_reserved_file_names!(errors::Vector{StructuralError}, file::EsmFile)
    indep = _indep_var(file)
    if file.models !== nothing
        for model_name in sort!(collect(keys(file.models)))
            _check_reserved_model_names!(
                errors, file.models[model_name],
                _pointer("", "models", model_name),
                "Model '$model_name'"; indep = indep
            )
        end
    end
    if file.reaction_systems !== nothing
        for rs_name in sort!(collect(keys(file.reaction_systems)))
            rs = file.reaction_systems[rs_name]
            owner = "Reaction system '$rs_name'"
            _check_reserved_declaration_names!(
                errors, (s.name for s in rs.species),
                _pointer("", "reaction_systems", rs_name, "species"),
                owner, "species"; indep = indep
            )
            _check_reserved_declaration_names!(
                errors, (p.name for p in rs.parameters),
                _pointer("", "reaction_systems", rs_name, "parameters"),
                owner, "parameter"; indep = indep
            )
        end
    end
    return errors
end

"""
    _check_reserved_model_names!(errors, model, path; indep)

[`_check_reserved_declaration_names!`](@ref) over a model's `variables`,
recursing into subsystems.
"""
function _check_reserved_model_names!(
        errors::Vector{StructuralError}, model::Model,
        path::String, owner::AbstractString; indep::AbstractString = "t"
    )
    _foreach_component(model, path) do m, p, k
        _check_reserved_model_names_here!(
            errors, m, p, k === nothing ? owner : "Model '$k'"; indep = indep
        )
    end
    return errors
end

function _check_reserved_model_names_here!(
        errors::Vector{StructuralError}, model::Model,
        path::String, owner::AbstractString;
        indep::AbstractString = "t"
    )
    _check_reserved_declaration_names!(
        errors, keys(model.variables), "$path/variables",
        owner, "variable"; indep = indep
    )
    return errors
end

"""
    _declaration_key_errors(doc) -> Vector{StructuralError}

The findings on every component or declaration key of the JSON document `doc`
that cannot be a segment of a scoped path: `empty_declaration_key` for the
empty key (esm-spec §4.9.1.6), `dotted_declaration_key` for one containing `.`
(§4.9.1.3; a scoped reference is split on `.` and walked segment by segment, so
it can never reach such a key). The walked keys are the top-level `models`,
`reaction_systems` and `coupling_roles` keys, and in every component, inline
subsystems at any depth included, its `subsystems`, `variables`, `species` and
`parameters` keys, each container in sorted key order.

It reads the wire form, so one walk serves `validate` (on the serialized
document) and the loader, which refuses the first finding before schema
validation (`_reject_component_key_errors`), so the document is refused with
the rule's code rather than only with the schema's `propertyNames` or
`minLength` finding.

Index sets, templates, data sources, enums and metaparameters are not checked:
an import prefix legitimately spells their names `prefix.name`.
"""
function _declaration_key_errors(doc)::Vector{StructuralError}
    errors = StructuralError[]
    sorted_keys(m) = sort!([String(k) for k in keys(m)])
    function report!(container, at, kind)
        _is_object(container) || return nothing
        for name in sorted_keys(container)
            if isempty(name)
                _report!(
                    errors, ERROR_CODES.EMPTY_DECLARATION_KEY, _pointer(at, name),
                    "$kind key is empty, which is not a usable scoped path segment",
                    Dict{String, Any}("name" => name)
                )
            elseif occursin('.', name)
                _report!(
                    errors, ERROR_CODES.DOTTED_DECLARATION_KEY, _pointer(at, name),
                    "$kind key '$name' contains '.', which a scoped reference cannot reach",
                    Dict{String, Any}("name" => name)
                )
            end
        end
        return nothing
    end
    function component!(c, at)
        _is_object(c) || return nothing
        for (field, kind) in (
                ("subsystems", "Subsystem"), ("variables", "Variable"),
                ("species", "Species"), ("parameters", "Parameter"),
            )
            report!(_raw_get(c, field, nothing), _pointer(at, field), kind)
        end
        subs = _raw_get(c, "subsystems", nothing)
        if _is_object(subs)
            for k in sorted_keys(subs)
                component!(_raw_get(subs, k, nothing), _pointer(at, "subsystems", k))
            end
        end
        return nothing
    end
    for (field, kind) in (("models", "Model"), ("reaction_systems", "Reaction system"))
        comps = _raw_get(doc, field, nothing)
        _is_object(comps) || continue
        report!(comps, "/$field", kind)
        for k in sorted_keys(comps)
            component!(_raw_get(comps, k, nothing), _pointer("", field, k))
        end
    end
    report!(_raw_get(doc, "coupling_roles", nothing), "/coupling_roles", "Coupling role")
    return errors
end

"""
    _dotted_independent_variable_errors(independent) -> Vector{StructuralError}

`dotted_independent_variable` at `/domain/independent_variable` when the
document's independent variable `independent` (`nothing` when absent) contains
`.` (esm-spec §4.9.1.5): every flat name of a declared variable contains a `.`,
so a dotted independent variable could spell one of them, and the flattened
system could no longer tell time from that variable.
"""
function _dotted_independent_variable_errors(independent)::Vector{StructuralError}
    errors = StructuralError[]
    (independent isa AbstractString && occursin('.', independent)) || return errors
    return _report!(
        errors, ERROR_CODES.DOTTED_INDEPENDENT_VARIABLE, "/domain/independent_variable",
        "Independent variable '$independent' contains '.', which a flat variable name can spell",
        Dict{String, Any}("name" => String(independent))
    )
end

"""
    _duplicate_component_key_errors(models, reaction_systems) -> Vector{StructuralError}

`duplicate_component_key` for every key, in sorted order, present in both the
top-level `models` map and the top-level `reaction_systems` map (esm-spec
§4.9.1.4), reported at the reaction system's pointer. The first segment of a
scoped reference is looked up in either map, so the two share one namespace.
Either argument may be `nothing` (no such map); the keys may be strings or
symbols, so one helper serves the wire form and the typed `EsmFile`.
"""
function _duplicate_component_key_errors(models, reaction_systems)::Vector{StructuralError}
    errors = StructuralError[]
    (_is_object(models) && _is_object(reaction_systems)) || return errors
    model_keys = Set{String}(String(k) for k in keys(models))
    for name in sort!([String(k) for k in keys(reaction_systems)])
        name in model_keys || continue
        _report!(
            errors, ERROR_CODES.DUPLICATE_COMPONENT_KEY, _pointer("", "reaction_systems", name),
            "Reaction system key '$name' is also a model key; top-level models and " *
                "reaction systems share one namespace",
            Dict{String, Any}("name" => name)
        )
    end
    return errors
end

"""
    _component_key_errors(doc) -> Vector{StructuralError}

The findings on the names of the JSON document `doc` that leave a scoped
reference or a flat name unable to tell what it names: every
`empty_declaration_key` and `dotted_declaration_key`
([`_declaration_key_errors`](@ref), esm-spec §4.9.1.6, §4.9.1.3), then every
`duplicate_component_key` ([`_duplicate_component_key_errors`](@ref),
§4.9.1.4), then a `dotted_independent_variable`
([`_dotted_independent_variable_errors`](@ref), §4.9.1.5). `validate` reports
them all; the loader refuses the first (`_reject_component_key_errors`).
"""
_component_key_errors(doc)::Vector{StructuralError} = vcat(
    _declaration_key_errors(doc),
    _duplicate_component_key_errors(
        _raw_get(doc, "models", nothing), _raw_get(doc, "reaction_systems", nothing)
    ),
    _dotted_independent_variable_errors(
        _raw_get(_raw_get(doc, "domain", nothing), "independent_variable", nothing)
    ),
)

"""
    _check_array_defaults!(errors, file, model, path, owner)

The two checks on a `default` that is inline ARRAY data (esm-spec §6.3), for
every variable of `model` and of its subsystems, in sorted order as every
binding can produce: on a variable that declares no `shape` (omitted or empty)
it is `array_default_without_shape`, since inline array data is a shaped
variable's value and with no shape there is nothing for it to fill; on a shaped
variable whose every axis has a load-time extent ([`_load_time_extents`](@ref))
data that does not match the shape is `inline_array_shape_mismatch`. A shape
with an axis sized only at build is left to the build, which refuses the same
mismatch with the same code.
"""
function _check_array_defaults!(
        errors::Vector{StructuralError}, file::EsmFile, model::Model, path::String,
        owner::AbstractString
    )
    _foreach_component(model, path; sorted = true) do m, p, k
        _check_array_defaults_here!(errors, file, m, p, k === nothing ? owner : "Model '$k'")
    end
    return errors
end

function _check_array_defaults_here!(
        errors::Vector{StructuralError}, file::EsmFile, model::Model,
        path::String, owner::AbstractString
    )
    for name in sort!(collect(keys(model.variables)))
        var = model.variables[name]
        is_inline_array(var.default) || continue
        at = _pointer(path, "variables", name, "default")
        if var.shape === nothing || isempty(var.shape)
            _report!(
                errors, ERROR_CODES.ARRAY_DEFAULT_WITHOUT_SHAPE, at,
                "$owner variable '$name' has inline array data as its default but declares " *
                    "no shape; inline array data is a shaped variable's value (esm-spec §6.3)",
                Dict{String, Any}(
                    "variable" => name,
                    "variable_type" => _variable_type_word(var.type)
                )
            )
        else
            _report_inline_shape_mismatch!(
                errors, file, at, "Variable '$name'", name, var.shape, var.default, "§6.3"
            )
        end
    end
    return errors
end

"""
    _load_time_extent(file, name) -> Union{Int, Nothing}

The extent index set `name` has at load (esm-spec §6.3): an `interval`'s
folded `size`, or a `categorical` set's member count. `nothing` for a set whose
extent only the build knows — `derived`, `ragged`, undeclared, or an interval
a data source's `extent` sizes (§8.9.4).

The loader records which intervals a data source's `extent` sizes before it
folds their sizes (`EsmFile.extent_sized_index_sets`).
"""
function _load_time_extent(file::EsmFile, name)
    is = get(file.index_sets, String(name), nothing)
    is === nothing && return nothing
    if is.kind == "interval"
        (is.size === nothing || String(name) in file.extent_sized_index_sets) && return nothing
        return is.size
    elseif is.kind == "categorical"
        return is.members === nothing ? nothing : length(is.members)
    end
    return nothing
end

"""
    _load_time_extents(file, shape) -> Union{Vector{Int}, Nothing}

Each axis of `shape` at its [`_load_time_extent`](@ref), or `nothing` when
some axis has none.
"""
function _load_time_extents(file::EsmFile, shape)
    exts = Int[]
    for s in shape
        e = _load_time_extent(file, s)
        e === nothing && return nothing
        push!(exts, e)
    end
    return exts
end

# `inline_array_shape_mismatch` at `path` for the inline array data `value` on
# the variable `variable` declared over `shape`, when every axis has a
# load-time extent and the data does not match it (`_inline_shape_fault`).
# `subject` opens the message (`Variable 'k'`, `Override 'k'`); `section` is
# the spec section it cites.
function _report_inline_shape_mismatch!(
        errors, file::EsmFile, path, subject, variable, shape, value, section
    )
    exts = _load_time_extents(file, shape)
    exts === nothing && return errors
    fault = _inline_shape_fault(value, shape, exts)
    fault === nothing && return errors
    return _report!(
        errors, ERROR_CODES.INLINE_ARRAY_SHAPE_MISMATCH, path,
        "$subject: inline array data $fault (esm-spec $section)",
        Dict{String, Any}("variable" => variable, "shape" => collect(String, shape), "extents" => exts)
    )
end

"""
    validate_variable_map_units(file::EsmFile) -> Vector{StructuralError}

The flatten-time [`_check_variable_map_units`](@ref) rule as a `validate()`
structural check (esm-spec §4.7.6); both read `_variable_map_unit_conflict`
(coupling_apply.jl). A `variable_map`
coupling entry with `transform == "identity"` whose `from` and `to` variables
carry DECLARED units that are both present, non-empty, and DIFFERENT is a
domain-unit mismatch — the identity map asserts the two variables are the same
quantity, and `K` is not `degC`. Matching or absent units are legal; the
`param_to_var` and `conversion_factor` transforms are exempt (they are never
`== "identity"`), and an expression transform is an `ASTExpr`, not the string.

Reported as `domain_unit_mismatch` at the coupling ENTRY pointer `/coupling/i`
(the corpus pin), not at `/coupling/i/from` — the defect is the pairing, carried
by the whole entry.
"""
function validate_variable_map_units(
        file::EsmFile; index::_ScopedIndex = _scoped_index(file)
    )::Vector{StructuralError}
    errors = StructuralError[]
    for (i, entry) in enumerate(file.coupling)
        conflict = _variable_map_unit_conflict(index, entry)
        conflict === nothing && continue
        src_units, tgt_units = conflict
        _report!(
            errors, ERROR_CODES.DOMAIN_UNIT_MISMATCH,
            _pointer("", "coupling", i),
            "variable_map identity coupling from '$(entry.from)' ($src_units) to " *
                "'$(entry.to)' ($tgt_units) connects variables with different declared units",
            Dict{String, Any}(
                "from" => entry.from, "to" => entry.to,
                "from_units" => src_units, "to_units" => tgt_units
            )
        )
    end
    return errors
end
