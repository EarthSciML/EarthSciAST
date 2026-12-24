# The structural pass and the validation entry points.

"""
    validate_structural(file::EsmFile) -> Vector{StructuralError}

Validate structural consistency of ESM file according to spec Section 3.2.
Checks equation-unknown balance, reference integrity, reaction consistency,
and event consistency.

Error paths use 0-based JSON-Pointer slash style (e.g.
`/models/M/equations/0`), matching the shared cross-language fixtures in
`tests/invalid/expected_errors.json` and the TS/Python bindings.
"""
validate_structural(file::EsmFile)::Vector{StructuralError} =
    _validate_structural(file, _ValidationContext(file))

# What the checks of one validation pass share, built once: the independent
# variable; the systems a coupling entry names (`coupled`); the document-wide
# declared names, coordinate names and callback-injected names reference
# integrity scopes with; every declaration by
# scoped name (`index`) and the document-wide scoped-reference units read off
# it (esm-spec §4.8.4); each top-level model's view (`_units_view`: its
# references kept, each carrying the names its body reads) and each top-level
# reaction system; and the units checker's result once it has run
# (`_unit_check!`).
struct _ValidationContext
    file::EsmFile
    indep::String
    coupled::Set{String}
    declared::Set{String}
    coordinates::Set{String}
    injected::Set{String}
    index::_ScopedIndex
    toplevel::Dict{String, Union{String, Nothing}}
    models::Dict{String, Model}
    reaction_systems::Dict{String, ReactionSystem}
    # `<kind>.<name>` => the top-level component's template table (absent when
    # it has no surviving reference), one per pass: every check reads the
    # component's references through it, so a body is prepared and an
    # instance's frame built once per pass, not once per check.
    tables::Dict{String, Any}
    checked::Base.RefValue{Any}
    # The serialized document (`serialize_esm_file`), made on first use
    # (`_serialized`) or handed over by `validate`, which has made it already.
    serialized::Base.RefValue{Any}
end

const _UnitsInputs = _ValidationContext

function _ValidationContext(file::EsmFile)
    tables = Dict{String, Any}()
    models = Dict{String, Model}()
    if file.models !== nothing
        for (name, model) in file.models
            tt = _tpl_component_table(file, "models", name)
            tt === nothing || (tables["models.$name"] = tt)
            models[name] = _units_view(file, name, model; tt)
        end
    end
    rss = file.reaction_systems === nothing ? Dict{String, ReactionSystem}() :
        Dict{String, ReactionSystem}(file.reaction_systems)
    for name in keys(rss)
        tt = _tpl_component_table(file, "reaction_systems", name)
        tt === nothing || (tables["reaction_systems.$name"] = tt)
    end
    index = _scoped_index(file)
    return _ValidationContext(
        file, _indep_var(file), _coupled_system_names(file), _document_declared_names(file),
        _coordinate_names(file), _callback_injected_names(file),
        index, _scoped_units(index), models, rss, tables, Ref{Any}(nothing), Ref{Any}(nothing)
    )
end

# The serialized document the checks that walk wire JSON read.
function _serialized(ctx::_ValidationContext)
    ctx.serialized[] === nothing && (ctx.serialized[] = serialize_esm_file(ctx.file))
    return ctx.serialized[]
end

# The top-level models in name order.
_sorted_models(file::EsmFile) =
    file.models === nothing ? Pair{String, Model}[] :
    [n => file.models[n] for n in sort!(collect(keys(file.models)))]

# ── The structural checks, each `check!(errors, ctx)` ───────────────────────

# Equation-unknown balance, per top-level model over its subtree (esm-spec
# §4.9.4 layer 1). A model a coupling entry names and an operator model are
# skipped: their equations only balance after composition, which flatten
# checks.
function _check_balance!(errors, ctx)
    sizes = _index_set_sizes(ctx.file.index_sets)
    for (name, model) in _sorted_models(ctx.file)
        # The initialization system's document-level over-determination
        # (esm-spec §11.4.3), per model, whatever the coupling.
        _foreach_component(model, _pointer("", "models", name); sorted = true) do m, p, _
            append!(errors, _validate_ic_overdetermination(m, p, sizes))
        end
        (name ∈ ctx.coupled || _is_operator_model(model)) && continue
        append!(errors, validate_model_balance(model, _pointer("", "models", name), name))
    end
    return errors
end

_check_references!(errors, ctx) =
    append!(errors, validate_reference_integrity(ctx.file; views = ctx.models, tables = ctx.tables, names = ctx, index = ctx.index))

# An inline test's assertion targets, override keys and assertion ranks
# (esm-spec §6.6.2, §6.6.3, §6.6.5).
_check_inline_test_names!(errors, ctx) = append!(errors, _validate_inline_tests(ctx.file))

# Reaction-system consistency and the mass-action rate-unit rule (esm-spec §7.4).
function _check_reactions!(errors, ctx)
    rss = ctx.file.reaction_systems
    rss === nothing && return errors
    for name in sort!(collect(keys(rss)))
        rs = rss[name]
        append!(errors, validate_reaction_consistency(rs, _pointer("", "reaction_systems", name); indep = ctx.indep))
        append!(errors, validate_reaction_rate_units(rs, _pointer("", "reaction_systems", name); toplevel = ctx.toplevel))
    end
    return errors
end

# A data-fed parameter's `unit_conversion` expression is scoped by the
# DOCUMENT-WIDE declared names (a conversion may scale a loaded field by a
# model's parameter; `tests/invalid/undefined_variable_in_unit_conversion.esm`),
# and its `update.source` must name a declared `data_sources` entry
# (esm-spec §8.5, `data_source_undefined`).
function _check_update_bindings!(errors, ctx)
    file = ctx.file
    scope = union(ctx.declared, keys(file.index_sets))
    available = file.data_sources === nothing ? String[] :
        sort!(String[String(k) for k in keys(file.data_sources)])
    for (name, model) in _sorted_models(file)
        _check_update_unit_conversions!(errors, file, model, _pointer("", "models", name), scope)
    end
    for (name, model) in _sorted_models(file)
        _check_update_sources!(errors, model, _pointer("", "models", name), available)
    end
    return errors
end

# Record axes and data-fed record shapes (esm-spec §8.5.1).
_check_records!(errors, ctx) =
    (_check_record_axes!(errors, ctx.file); _check_record_shapes!(errors, ctx.file, ctx.index))

# Declarations: a present `system_kind` agrees with the derivation (esm-spec
# §6.3.1); no declaration spells the independent variable or `_var`
# (§4.9.1.1); no component or declaration key contains `.` (§4.9.1.3) or is
# empty (§4.9.1.6), no key names both a model and a reaction system
# (§4.9.1.4), and the independent variable has no `.` (§4.9.1.5); inline
# array data sits only on a shaped variable, and matches its shape (§6.3).
function _check_declarations!(errors, ctx)
    for (name, model) in _sorted_models(ctx.file)
        _check_system_kind!(errors, model, _pointer("", "models", name))
    end
    _check_reserved_file_names!(errors, ctx.file)
    append!(errors, _component_key_errors(_serialized(ctx)))
    for (name, model) in _sorted_models(ctx.file)
        _check_array_defaults!(errors, ctx.file, model, _pointer("", "models", name))
    end
    return errors
end

# What an equation's left-hand side may name (esm-spec §6.3.1): never a
# parameter, and no index symbol a faq does not bind. The metaparameters and
# the independent variable (a time subscript) are legal subscripts.
function _check_equation_lhs!(errors, ctx)
    file = ctx.file
    meta = file.metaparameters === nothing ? Set{String}() :
        Set{String}(String(k) for k in keys(file.metaparameters))
    push!(meta, ctx.indep)
    templates = file.component_templates
    for (name, m) in _sorted_models(file)
        registry = templates === nothing ? nothing : get(templates, "models.$name", nothing)
        _foreach_component(m, _pointer("", "models", name); scope = name) do c, p, _, s
            _check_equation_lhs_names!(errors, ctx.index, c, p, s, name, meta, registry)
        end
    end
    return errors
end

# Event consistency. Unlike balance, this runs for a coupled model too, with the
# §6.4 `_var` placeholder credited.
function _check_events!(errors, ctx)
    for (name, model) in _sorted_models(ctx.file)
        append!(
            errors, validate_event_consistency(
                model, _pointer("", "models", name); is_coupled = name ∈ ctx.coupled
            )
        )
    end
    return errors
end

# The units checker (every unit check site of every component, judged once)
# and the two unit heuristics: physical constants and conversion factors.
function _check_units!(errors, ctx)
    append!(errors, _unit_check!(ctx).errors)
    for (name, model) in _sorted_models(ctx.file)
        append!(errors, validate_physical_constant_units(model, _pointer("", "models", name)))
        append!(errors, validate_conversion_factor_consistency(model, _pointer("", "models", name)))
    end
    return errors
end

# Dependency cycles among top-level systems (§3.2) and variable bounds
# (esm-spec §6.3.2).
_check_coupling_cycles!(errors, ctx) =
    append!(errors, validate_coupling_cycles(ctx.file; toplevel = ctx.toplevel, index = ctx.index))
_check_bounds!(errors, ctx) =
    append!(errors, validate_variable_bounds(ctx.file; toplevel = ctx.toplevel, index = ctx.index))

# The faq checks (index sets, joins, relational nodes, bare array operands) and
# the broadcast checks (the `fn` contract, element-wise axis alignment,
# esm-spec §4.3.4), each at the containing expression field.
_check_faq!(errors, ctx) =
    append!(errors, validate_aggregate_semantics(ctx.file; views = ctx.models, tables = ctx.tables))
_check_broadcast!(errors, ctx) = append!(errors, validate_broadcast_semantics(ctx.file))

# Recurrence well-foundedness (esm-spec §4.3.1.1) and observed dependency
# cycles (§4.9.6). The two are independent: the self-edge exemption of the
# cycle check is gated on recurrence CANDIDACY, never on the recurrence
# verdict (CONFORMANCE_SPEC §5.19.5).
_check_recurrences!(errors, ctx) =
    append!(errors, validate_recurrence_semantics(ctx.file; views = ctx.models, tables = ctx.tables))
_check_observed_dependency_cycles!(errors, ctx) =
    append!(errors, validate_observed_cycles(ctx.file; views = ctx.models, tables = ctx.tables))

# A `variable_map` identity coupling between differently declared units
# (esm-spec §4.7.6), at `/coupling/<i>`.
_check_variable_maps!(errors, ctx) =
    append!(errors, validate_variable_map_units(ctx.file; index = ctx.index))

# An expression-node `id` two or more nodes carry (esm-spec §4.7), reported at
# EVERY node carrying it, so no traversal order decides which one is the
# duplicate. Read off the walk reference resolution collects ids with
# (`_foreach_document_node_id`).
function _check_duplicate_node_ids!(errors, ctx)
    paths = OrderedDict{String, Vector{String}}()
    _foreach_document_node_id(_serialized(ctx)) do nid, path, _
        push!(get!(paths, nid, String[]), "/" * path)
    end
    for (nid, at) in paths
        length(at) > 1 || continue
        for path in at
            _report!(
                errors, ERROR_CODES.DUPLICATE_NODE_ID, path,
                "Expression-node id '$nid' is not unique in the document (esm-spec §4.7)",
                Dict{String, Any}("id" => nid)
            )
        end
    end
    return errors
end

# A species with both an explicit derivative equation and a reaction
# contribution (§4.7.5 item E). It spans two top-level blocks, so it is
# reported at the document root, `""`.
function _check_conflicting_derivatives!(errors, ctx)
    for name in _find_conflicting_derivatives(ctx.file)
        _report!(
            errors, ERROR_CODES.CONFLICTING_DERIVATIVE, "",
            "Species '$name' has both an explicit derivative equation and a reaction contribution"
        )
    end
    return errors
end

# Every structural check `validate_structural` runs, in order.
const _STRUCTURAL_CHECKS = (
    _check_balance!, _check_references!, _check_inline_test_names!, _check_reactions!,
    _check_update_bindings!, _check_records!, _check_declarations!,
    _check_equation_lhs!, _check_events!, _check_units!, _check_coupling_cycles!,
    _check_bounds!, _check_faq!, _check_broadcast!, _check_recurrences!,
    _check_observed_dependency_cycles!, _check_variable_maps!, _check_conflicting_derivatives!,
    _check_duplicate_node_ids!,
)

function _validate_structural(file::EsmFile, ctx::_ValidationContext)::Vector{StructuralError}
    errors = StructuralError[]
    for check! in _STRUCTURAL_CHECKS
        check!(errors, ctx)
    end
    return errors
end

"""
    validate(file::EsmFile) -> ValidationResult

Complete validation combining schema, structural, and unit validation.
Returns ValidationResult with all errors and warnings.
"""
function validate(file::EsmFile)::ValidationResult
    # Schema validation requires the full serialized document: the schema's
    # top-level `anyOf` requires either `models` or `reaction_systems`, so a
    # stub dict with just `esm` and `metadata.name` would always fail.
    #
    # Raw-passthrough fields (`coupling[*].connector`, `callback.config`,
    # `translate`, `domain.temporal`, the template declarations) hold native
    # values — documents are normalized once at the wire boundary — and
    # `validate_schema` itself funnels its input through `_to_native_json`, so
    # no extra carrier scrub is needed here.
    data = serialize_esm_file(file)

    schema_errors = validate_schema(data)
    units = _ValidationContext(file)
    units.serialized[] = data
    structural_errors = _validate_structural(file, units)
    # As in the TS binding (validate.ts): a provable unit mismatch is surfaced
    # both as a `unit_warnings` record and as a promoted `unit_inconsistency`
    # structural error.
    unit_warnings = UnitWarning[
        UnitWarning(
            e.path, ERROR_CODES.DIMENSIONAL_MISMATCH, e.message,
            string(get(e.details, "lhs_units", "")),
            string(get(e.details, "rhs_units", ""))
        )
            for e in structural_errors if e.error_type == ERROR_CODES.UNIT_INCONSISTENCY
    ]
    _push_dimensionless_literal_warnings!(unit_warnings, units)
    # An unspecified variable used directly as an equality or join key
    # (esm-spec §11.3.3 P8): advisory.
    warnings = ValidationWarning[
        ValidationWarning(ERROR_CODES.KEY_PRECISION_UNSPECIFIED, path, message)
            for (path, message) in _unspecified_keys(file)
    ]
    # A definition parameter its body never names (esm-spec §9.6.1): advisory.
    for (path, message) in _unread_operator_params(data)
        push!(warnings, ValidationWarning(ERROR_CODES.OPERATOR_PARAM_UNREAD, path, message))
    end

    return ValidationResult(
        schema_errors, structural_errors; unit_warnings = unit_warnings, warnings = warnings
    )
end

_pointer_token(name) = replace(String(name), "~" => "~0", "/" => "~1")

"""
    _unread_operator_params(data) -> Vector{Tuple{String, String}}

`(pointer, message)` for every parameter of a definition without `match` and
not `reference_only` whose name is no string anywhere in its `body` and no key
of its `where` (esm-spec §9.6.1, `operator_param_unread`), in the top-level
`operators` block and in each block of a component of `models` or
`reaction_systems` of the serialized document `data`, as loaded.
"""
function _unread_operator_params(data::AbstractDict)
    sites = Tuple{String, String}[]
    names!(acc, v::AbstractString) = push!(acc, String(v))
    names!(acc, v::AbstractVector) = foreach(x -> names!(acc, x), v)
    names!(acc, v::AbstractDict) = foreach(x -> names!(acc, x), values(v))
    names!(acc, _) = acc
    function block!(at, block)
        block isa AbstractDict || return nothing
        for (name, def) in block
            def isa AbstractDict || continue
            haskey(def, "match") && continue
            get(def, "reference_only", false) === true && continue
            read = Set{String}()
            names!(read, get(def, "body", nothing))
            where_ = get(def, "where", nothing)
            where_ isa AbstractDict && union!(read, String.(keys(where_)))
            params = get(def, "params", nothing)
            params isa AbstractVector || continue
            for (i, p) in enumerate(params)
                (p isa AbstractString && !(p in read)) || continue
                push!(
                    sites, (
                        "$(at)/$(_pointer_token(name))/params/$(i - 1)",
                        "operator definition '$(name)' never reads its parameter '$(p)': " *
                            "every binding of it is dead; drop the parameter (esm-spec §9.6.1)",
                    )
                )
            end
        end
        return nothing
    end
    block!("/operators", get(data, "operators", nothing))
    for kind in ("models", "reaction_systems")
        comps = get(data, kind, nothing)
        comps isa AbstractDict || continue
        for (cname, comp) in comps
            comp isa AbstractDict || continue
            block!("/$(kind)/$(_pointer_token(cname))/operators", get(comp, "operators", nothing))
        end
    end
    return sites
end

"""
    _unspecified_keys(file::EsmFile) -> Vector{Tuple{String, String}}

`(pointer, message)` for every unspecified variable used directly as an operand
of `==` / `!=` or as a `join.on` key (esm-spec §11.3.3 P8). Empty unless the
document's own precision is unspecified. An indexed read is its array; a loop
or binder symbol is not a variable.
"""
function _unspecified_keys(file::EsmFile)
    sites = Tuple{String, String}[]
    precision_source(file) == "unspecified" || return sites
    unspecified = Dict{String, Bool}()
    exprs = Tuple{String, String, Any}[]
    function equations!(scope, pointer, block, eqs)
        for (i, eq) in enumerate(eqs)
            push!(exprs, (scope, "$(pointer)/$(block)/$(i - 1)/lhs", eq.lhs))
            push!(exprs, (scope, "$(pointer)/$(block)/$(i - 1)/rhs", in_left_hand_frame(eq.lhs, eq.rhs)))
        end
        return nothing
    end
    function model!(scope, pointer, m::Model)
        for (name, var) in m.variables
            unspecified["$(scope).$(name)"] = var.element_type === nothing
        end
        equations!(scope, pointer, "equations", m.equations)
        equations!(scope, pointer, "initialization_equations", m.initialization_equations)
        for (key, sub) in m.subsystems
            sub isa Model && model!("$(scope).$(key)", "$(pointer)/subsystems/$(key)", sub)
        end
        return nothing
    end
    function reaction_system!(scope, pointer, rs::ReactionSystem)
        for entry in Iterators.flatten((rs.species, rs.parameters))
            unspecified["$(scope).$(entry.name)"] = true
        end
        for (i, r) in enumerate(rs.reactions)
            push!(exprs, (scope, "$(pointer)/reactions/$(i - 1)/rate", r.rate))
        end
        equations!(scope, pointer, "constraint_equations", rs.constraint_equations)
        for (key, sub) in rs.subsystems
            reaction_system!("$(scope).$(key)", "$(pointer)/subsystems/$(key)", sub)
        end
        return nothing
    end
    for (name, m) in something(file.models, Dict{String, Model}())
        m isa Model && model!(name, "/models/$(_pointer_token(name))", m)
    end
    for (name, rs) in something(file.reaction_systems, Dict{String, ReactionSystem}())
        rs isa ReactionSystem &&
            reaction_system!(name, "/reaction_systems/$(_pointer_token(name))", rs)
    end
    for (scope, pointer, expr) in exprs
        _visit_keys(expr, String[]) do key, op
            for variable in ("$(scope).$(key)", key)
                haskey(unspecified, variable) || continue
                unspecified[variable] && push!(
                    sites,
                    (pointer, "$(variable) has unspecified precision in $(op) at $(pointer)")
                )
                return
            end
        end
    end
    return sites
end

_visit_keys(found, ::ASTExpr, ::Vector{String}) = nothing
function _visit_keys(found, e::OpExpr, bound::Vector{String})
    outer = length(bound)
    e.ranges === nothing || append!(bound, keys(e.ranges))
    for i in something(e.output_idx, Any[])
        i isa AbstractString && push!(bound, String(i))
    end
    e.int_var === nothing || push!(bound, e.int_var)
    if e.op == "==" || e.op == "!="
        for arg in e.args
            while arg isa OpExpr && arg.op == "index" && !isempty(arg.args)
                arg = arg.args[1]
            end
            arg isa VarExpr && !(arg.name in bound) && found(arg.name, e.op)
        end
    end
    for clause in something(e.join, Any[])
        clause isa _OverlapJoinSpec && continue
        for (left, right) in clause
            found(String(left), "join.on")
            found(String(right), "join.on")
        end
    end
    foreach_child(child -> _visit_keys(found, child, bound), e)
    resize!(bound, outer)
    return nothing
end

# Bare numeric literals read as dimensionless (esm-spec §4.8.6): a WARNING at
# this stage, so it is never a structural error and never touches `is_valid`. A
# failure of the pass itself says nothing about the file: it is downgraded to an
# `analysis` unit warning, never an error and never a throw out of `validate`.
# `findings` is the pass, an argument so a test can make it fail.
function _push_dimensionless_literal_warnings!(
        unit_warnings::Vector{UnitWarning}, units,
        findings = _dimensionless_literal_findings
    )
    found = try
        findings(units)
    catch e
        e isa InterruptException && rethrow()
        push!(
            unit_warnings, UnitWarning(
                "", ERROR_CODES.ANALYSIS,
                "Dimensionless-literal check failed: $(sprint(showerror, e))"
            )
        )
        return unit_warnings
    end
    for (path, message) in found
        code = occursin(_DEFINITION_UNIT_WARNING, message) ?
            ERROR_CODES.DEFINITION_UNIT_MISMATCH : UNIT_FINDING_DIMENSIONLESS_LITERAL
        push!(unit_warnings, UnitWarning(path, code, message))
    end
    return unit_warnings
end

"""
    validate_path(path::AbstractString) -> ValidationResult

Validate the document at `path`, INCLUDING the failures that happen while
loading it; [`validate`](@ref) itself takes a TYPED document in every binding
(API_SPEC.md §8 item 13). A load failure is a verdict, not an exception, as in
[`validate_text`](@ref), which renders it the same way. `load_path` still
throws, for callers that want the exception.
"""
validate_path(path::AbstractString)::ValidationResult =
    _validate_loaded(() -> load_path(path))

"""
    validate_text(text::AbstractString; base_path=pwd()) -> ValidationResult

Validate an ESM document held as JSON **text**, INCLUDING the failures that
happen while loading it. The text twin of [`validate_path`](@ref); the same
function exists in every binding (Go `ValidateText`, Python `validate_text`,
Rust `validate_text`, TypeScript `validateText`).

A load failure becomes a **verdict** in the returned `ValidationResult` rather
than an exception, as in Python and Go:

- a `SchemaValidationError` carries its structured `SchemaError`s straight
  through into `schema_errors`;
- an ordinary `ParseError` (no `code`) is malformed JSON: one `SchemaError` at
  the document root under the `parse` keyword;
- a load diagnostic carrying a code (an unresolvable `{ref}`, the §11.4.1
  `ic_in_reaction_system` case, a version gate) becomes a `StructuralError`
  through [`load_failure_structural_error`](@ref).

Anything else propagates.

`base_path` anchors relative §9.7.2 template imports and §4.7 `{ref}`s, since
text carries no location of its own. `load_string` does not resolve subsystem
`\$ref` MOUNTS; a document carrying those wants `validate_path`.

# Examples
```julia
result = validate_text(read("model.esm", String); base_path=dirname("model.esm"))
result.is_valid
```
"""
validate_text(text::AbstractString; base_path::AbstractString = pwd())::ValidationResult =
    _validate_loaded(() -> load_string(text; base_path = base_path))

# `validate(load())`, with a load failure rendered as the verdict
# `validate_text` documents.
function _validate_loaded(load)::ValidationResult
    file = try
        load()
    catch e
        if e isa SchemaValidationError
            return ValidationResult(e.errors, StructuralError[])
        elseif e isa ParseError && isempty(e.code)
            return ValidationResult([SchemaError("", e.message, "parse")], StructuralError[])
        end
        err = load_failure_structural_error(e)
        err === nothing && rethrow()
        return ValidationResult(SchemaError[], StructuralError[err])
    end
    return validate(file)
end

"""
    load_failure_structural_error(e) -> Union{StructuralError,Nothing}

Render a load-time rejection as the `StructuralError` the conformance contract
expects, or `nothing` for a failure that carries no code. A load can refuse a
document before the typed `validate()` pass runs, which would otherwise leave
`structural_errors` empty although the document is invalid.

Every load diagnostic (`ParseError`, `ExpressionTemplateError`,
`SubsystemRefError`, `EnumLoweringError`) with a non-empty `code` is rendered with its `code`,
`message`, `path` and `details`. A `SubsystemRefError` from the
`subsystems.<k>` form is reported at its mount site,
`/models/<parent>/subsystems/<sub>`, with `ref`, `subsystem` and `parent_model`
in its details. A `ParseError` without a code (malformed JSON, a coercion
failure) gives `nothing`, and so does a `SchemaValidationError`, whose
findings are schema errors, not structural ones.

[`validate_path`](@ref), [`validate_text`](@ref) and the conformance producer
route load failures through here.
"""
function load_failure_structural_error(e)::Union{StructuralError, Nothing}
    e isa _LoadDiagnostic || return nothing
    e isa SchemaValidationError && return nothing
    isempty(e.code) && return nothing
    if e isa SubsystemRefError
        return StructuralError(
            isempty(e.parent_model) ? e.path :
                _pointer("", "models", e.parent_model, "subsystems", e.subsystem),
            e.message,
            e.code,
            merge(
                Dict{String, Any}(
                    "ref" => e.ref,
                    "subsystem" => e.subsystem,
                    "parent_model" => e.parent_model
                ),
                e.details
            )
        )
    end
    return StructuralError(e.path, e.message, e.code, e.details)
end
