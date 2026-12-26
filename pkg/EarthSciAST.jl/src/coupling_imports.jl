"""
Coupling-library files and `coupling_import` role binding (esm-spec §10.9–§10.11).

A *coupling-library file* is a document whose payload is a top-level
`coupling_roles` map plus a role-scoped `coupling` array. An assembly reuses it
with a `{ type: "coupling_import", ref, bind }` coupling entry: at flatten the
import expands into concrete `variable_map` / `couple` / `operator_compose` /
`event` edges by substituting the bound actual component for every role-named
top-level segment (the §10.10.2 occurrence surface).

Expansion runs *inside* flatten (esm-spec §10.10.3), after subsystem mounting
(which happens at load, §2.1b) and before the coupling-rule step, so every
`bind` target resolves against fully-mounted components. The `coupling_import`
source entry is preserved for round-trip; only the flattened system carries the
expanded edges.

All diagnostics are raised as [`ExpressionTemplateError`](@ref) carrying the
stable §10.11 codes.
"""

# Payload keys a coupling-library file MUST NOT declare (esm-spec §10.9).
const _COUPLING_LIBRARY_FORBIDDEN_KEYS = (
    "models", "reaction_systems", "data_sources", "domain",
    "index_sets", "metaparameters", "operators",
)

# Coupling-entry types a library edge MAY carry (esm-spec §10.9).
const _ROLE_BEARING_TYPES = ("variable_map", "couple", "operator_compose", "event")

"""
    _is_coupling_library_doc(raw) -> Bool

True when `raw` has the coupling-library-file FORM (top-level `coupling_roles`,
esm-spec §10.9). Presence of that key is the sole positive identifier of the
file kind; payload purity is checked separately.
"""
_is_coupling_library_doc(raw) = _is_object(raw) && _raw_haskey(raw, "coupling_roles")

# ---------------------------------------------------------------------------
# Reference rewriting — the §10.10.2 occurrence surface
# ---------------------------------------------------------------------------

function _head_segment(ref::AbstractString)::String
    i = findfirst('.', ref)
    return i === nothing ? String(ref) : String(ref[1:prevind(ref, i)])
end

"""
Replace the top-level segment of a scoped reference with its bound actual.
`"Fuel.w_0"` under `{Fuel => "FuelModelLookup"}` → `"FuelModelLookup.w_0"`; a
dotted bind value (`{Fuel => "Parent.Child"}`) → `"Parent.Child.w_0"`. A segment
not in `bind` is returned unchanged (e.g. bare `"t"`, literals).
"""
function _rewrite_scoped_ref(ref::AbstractString, bind::AbstractDict)::String
    actual = get(bind, _head_segment(ref), nothing)
    actual === nothing && return String(ref)
    i = findfirst('.', ref)
    tail = i === nothing ? "" : String(ref[i:end])
    return String(actual) * tail
end

# Apply `fn` to `ref` only when it is SCOPED (carries a dot). A bare name is not
# a role site (esm-spec §10.10.2): neither an Expression operand like `"t"`, nor
# a bare `translate` endpoint (`"O3"`), nor the `_var` placeholder.
_scoped_only(fn) = ref -> occursin('.', ref) ? fn(ref) : String(ref)

"""
Rewrite/visit every scoped reference inside a (native) Expression tree.

Deliberately NOT a `_walk_json`/`_map_json` traversal: this is an in-place
Only the raw expression children are walked, including a FAQ body and
operator binding values. Structural fields such as ranges are preserved.
"""
function _rewrite_expr!(expr, fn; skip = _ -> false)
    if expr isa AbstractString
        return fn(expr)
    elseif expr isa AbstractDict && !skip(expr)
        for field in _RAW_EXPRESSION_FIELDS
            haskey(expr, field) || continue
            child = expr[field]
            if field == "bindings"
                if child isa AbstractDict
                    for (name, operand) in _dict_entries(child)
                        child[name] = _rewrite_expr!(operand, fn; skip)
                    end
                end
            elseif child isa AbstractVector
                expr[field] = Any[_rewrite_expr!(value, fn; skip) for value in child]
            else
                expr[field] = _rewrite_expr!(child, fn; skip)
            end
        end
    end
    return expr
end

"""
Apply `structfn` to every structural system/scoped reference of a coupling entry
and `exprfn` to every scoped reference inside its Expression fields (esm-spec
§10.10.2). Mutates the (native) `entry` dict in place (callers pass a clone).

A `translate` key or value and an event affect's `lhs` may be bare (`"O3"`,
`_var`); only a SCOPED one is a role site, so `structfn` sees those fields only
when they carry a dot.
"""
function _rewrite_entry!(entry::AbstractDict, structfn, exprfn)
    scopedfn = _scoped_only(structfn)
    t = get(entry, "type", nothing)
    if t == "variable_map"
        if haskey(entry, "from") && entry["from"] isa AbstractString
            entry["from"] = structfn(entry["from"])
        end
        if haskey(entry, "to") && entry["to"] isa AbstractString
            entry["to"] = structfn(entry["to"])
        end
        if haskey(entry, "transform") && entry["transform"] isa AbstractDict
            entry["transform"] = _rewrite_expr!(entry["transform"], exprfn)
        end

    elseif t == "couple"
        if haskey(entry, "systems") && entry["systems"] isa AbstractVector
            entry["systems"] = Any[structfn(s) for s in entry["systems"]]
        end
        conn = get(entry, "connector", nothing)
        if conn isa AbstractDict && haskey(conn, "equations") && conn["equations"] isa AbstractVector
            for eq in conn["equations"]
                eq isa AbstractDict || continue
                if haskey(eq, "from") && eq["from"] isa AbstractString
                    eq["from"] = structfn(eq["from"])
                end
                if haskey(eq, "to") && eq["to"] isa AbstractString
                    eq["to"] = structfn(eq["to"])
                end
                if haskey(eq, "expression")
                    eq["expression"] = _rewrite_expr!(eq["expression"], exprfn)
                end
            end
        end

    elseif t == "operator_compose"
        if haskey(entry, "systems") && entry["systems"] isa AbstractVector
            entry["systems"] = Any[structfn(s) for s in entry["systems"]]
        end
        tr = get(entry, "translate", nothing)
        if tr isa AbstractDict
            next = Dict{String, Any}()
            for (k, v) in pairs(tr)
                nk = scopedfn(string(k))
                if v isa AbstractString
                    next[nk] = scopedfn(v)
                elseif v isa AbstractDict
                    vv = _to_ordered(v)
                    if haskey(vv, "var") && vv["var"] isa AbstractString
                        vv["var"] = scopedfn(vv["var"])
                    end
                    next[nk] = vv
                else
                    next[nk] = v
                end
            end
            entry["translate"] = next
        end

    elseif t == "event"
        if haskey(entry, "conditions") && entry["conditions"] isa AbstractVector
            entry["conditions"] = Any[_rewrite_expr!(c, exprfn) for c in entry["conditions"]]
        end
        rewrite_affect = function (a)
            a isa AbstractDict || return a
            if haskey(a, "lhs") && a["lhs"] isa AbstractString
                a["lhs"] = scopedfn(a["lhs"])
            end
            if haskey(a, "rhs")
                a["rhs"] = _rewrite_expr!(a["rhs"], exprfn)
            end
            return a
        end
        if haskey(entry, "affects") && entry["affects"] isa AbstractVector
            entry["affects"] = Any[rewrite_affect(a) for a in entry["affects"]]
        end
        if haskey(entry, "affect_neg") && entry["affect_neg"] isa AbstractVector
            entry["affect_neg"] = Any[rewrite_affect(a) for a in entry["affect_neg"]]
        end
        trig = get(entry, "trigger", nothing)
        if trig isa AbstractDict && get(trig, "type", nothing) == "condition" &&
                haskey(trig, "expression")
            trig["expression"] = _rewrite_expr!(trig["expression"], exprfn)
        end
        # An event carries neither a `functional_affect` handler descriptor nor
        # a `discrete_parameters` list — both live on the parameter they write
        # (esm-spec §5.4, §5.5).
    end
    return entry
end

"""
Collect the top-level role segments a library edge references, at the sites
[`_rewrite_entry!`](@ref) visits (esm-spec §10.10.2). `systems[]` elements and
`variable_map`/connector `from`/`to` always name a role; a `translate` endpoint,
an event affect `lhs` and an Expression operand name one only when scoped (a
bare `"O3"`, `_var` or `"t"` is not a role site and so is no use of a role).
"""
function _collect_role_segments(edge)::Set{String}
    seen = Set{String}()
    clone = _to_ordered(edge)  # fresh deep copy; never mutates the source
    structfn = function (ref)
        push!(seen, _head_segment(ref))
        return ref
    end
    _rewrite_entry!(clone, structfn, _scoped_only(structfn))
    return seen
end

# ---------------------------------------------------------------------------
# Ref loading (synchronous, mirrors the §9.7 template resolver)
# ---------------------------------------------------------------------------

# Record `base_path` as the directory `file`'s relative `coupling_import` refs
# resolve against ([`EsmFile`](@ref)'s `coupling_import_base`); a document with
# no `coupling_import` comes back unchanged.
function _record_coupling_import_base(file::EsmFile, base_path::AbstractString)::EsmFile
    any(e -> e isa CouplingImport, file.coupling) || return file
    return reconstruct(file; coupling_import_base = String(base_path))
end

"""
    _read_coupling_library(src, base, ref) -> post-wire document

Read the coupling library a `coupling_import` `ref` names (esm-spec §10.10),
resolved against the importing document's `base`, through the reader `src`.
Any failure is `coupling_import_unresolved`.

Remote (http/https) refs are refused here, the one place the coupling
mechanism states it: URL refs are an optional binding capability (esm-spec
§4.7), and this binding does not offer it for coupling imports. Download the
file and import it by local path.
"""
function _read_coupling_library(src::_DocumentSource, base::_RefBase, ref::AbstractString)
    # `${VAR}` expands BEFORE the URL classification, so a variable holding a
    # URL is recognised as the remote ref it expands to.
    t = _resolve_ref(src, base, ref)
    _is_remote(t) && throw(
        ExpressionTemplateError(
            ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
            "remote coupling_import ref '$(t.ref)' cannot be loaded synchronously; " *
                "download the file and import it by local path"
        )
    )
    return try
        _read_document(src, t)
    catch e
        e isa _RefUnreadable || rethrow()
        msg = if e.reason === :invalid_json
            "coupling-library ref '$(t.key)' did not parse: $(_unreadable_cause(e))"
        elseif e.reason === :not_found
            "coupling-library file not found or unreadable: $(t.key) (from ref '$(t.ref)')"
        else
            "coupling-library file not found or unreadable: $(t.key) (from ref " *
                "'$(t.ref)'): $(_unreadable_cause(e))"
        end
        throw(ExpressionTemplateError(ERROR_CODES.COUPLING_IMPORT_UNRESOLVED, msg))
    end
end

# ---------------------------------------------------------------------------
# Component resolution (esm-spec §10.10.1)
# ---------------------------------------------------------------------------

_node_subsystems(node::Model) = node.subsystems
_node_subsystems(node::ReactionSystem) = node.subsystems
_node_subsystems(::Any) = nothing

"""
    _resolves_to_component(file::EsmFile, value::AbstractString) -> Bool

Resolve a `bind` value as a component path (esm-spec §10.10.1) — a system node,
walking `models`/`reaction_systems` then nested `subsystems`, never terminating
on a variable. A data source is a registry entry, not a component,
so it can never be bound to a role.
"""
function _resolves_to_component(file::EsmFile, value::AbstractString)::Bool
    segs = split(value, '.')
    isempty(segs) && return false
    top = String(segs[1])
    node = nothing
    if file.models !== nothing && haskey(file.models, top)
        node = file.models[top]
    elseif file.reaction_systems !== nothing && haskey(file.reaction_systems, top)
        node = file.reaction_systems[top]
    end
    node === nothing && return false
    for i in 2:length(segs)
        subs = _node_subsystems(node)
        subs === nothing && return false
        key = String(segs[i])
        haskey(subs, key) || return false
        node = subs[key]
        node === nothing && return false
    end
    return true
end

# ---------------------------------------------------------------------------
# Library validation + expansion
# ---------------------------------------------------------------------------

# Enforce top-level payload purity both at load and at a coupling_import.
function _reject_impure_coupling_library(lib, ref::AbstractString = "<root>")
    _is_coupling_library_doc(lib) || return
    for k in _COUPLING_LIBRARY_FORBIDDEN_KEYS
        if _raw_haskey(lib, k)
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                    "coupling-library '$(ref)' declares `$(k)` — a coupling library is " *
                        "nothing but roles + wiring (esm-spec §10.9)"
                )
            )
        end
    end
    return
end

"""
    _validate_library(lib, ref) -> (roles, edges)

Validate a resolved coupling-library document (esm-spec §10.9): the
`coupling_roles` form marker, payload purity, non-empty roles + edges, edge
types role-substitutable, every edge reference a declared role, and every role
used. Returns the declared role names (declaration order) and the raw edge
list. Raises the esm-spec §10.11 diagnostics.
"""
function _validate_library(lib, ref::AbstractString)
    if !_is_coupling_library_doc(lib)
        throw(
            ExpressionTemplateError(
                ERROR_CODES.COUPLING_IMPORT_NOT_LIBRARY,
                "coupling_import ref '$(ref)' lacks top-level `coupling_roles` — " *
                    "not a coupling-library file (esm-spec §10.9)"
            )
        )
    end

    _reject_impure_coupling_library(lib, ref)

    rolesobj = _raw_get(lib, "coupling_roles")
    roles = _is_object(rolesobj) ? _key_names(rolesobj) : String[]
    if isempty(roles)
        throw(
            ExpressionTemplateError(
                ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                "coupling-library '$(ref)' declares no roles " *
                    "(esm-spec §10.9: `coupling_roles` is required, non-empty)"
            )
        )
    end
    edges_raw = _raw_get(lib, "coupling")
    edges = _is_array(edges_raw) ? collect(edges_raw) : Any[]
    if isempty(edges)
        throw(
            ExpressionTemplateError(
                ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                "coupling-library '$(ref)' has an empty `coupling` array " *
                    "(esm-spec §10.9: required, non-empty)"
            )
        )
    end

    # Edge-type + role-scope checks over the declared roles.
    role_set = Set{String}(roles)
    used_roles = Set{String}()
    for edge in edges
        _is_object(edge) || continue
        etype = _raw_get(edge, "type")
        if etype == "coupling_import"
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_LIBRARY_NESTED_IMPORT,
                    "coupling-library '$(ref)' contains a nested coupling_import " *
                        "(v1 forbids layering, esm-spec §10.9)"
                )
            )
        end
        if etype == "callback" || _raw_haskey(edge, "operator_imports")
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                    "coupling-library '$(ref)' edge of type '$(etype)' is not " *
                        "role-substitutable (no callback entries or edge-level " *
                        "expression_template_imports, esm-spec §10.9)"
                )
            )
        end
        if !(etype isa AbstractString) || !(String(etype) in _ROLE_BEARING_TYPES)
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                    "coupling-library '$(ref)' contains an unsupported edge type " *
                        "'$(etype)' (esm-spec §10.9)"
                )
            )
        end
        for seg in _collect_role_segments(edge)
            if !(seg in role_set)
                throw(
                    ExpressionTemplateError(
                        ERROR_CODES.COUPLING_EDGE_UNKNOWN_ROLE,
                        "coupling-library '$(ref)': edge references '$(seg)', which is " *
                            "not a declared role (esm-spec §10.9)"
                    )
                )
            end
            push!(used_roles, seg)
        end
    end
    for role in roles
        if !(role in used_roles)
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_ROLE_UNUSED,
                    "coupling-library '$(ref)': role '$(role)' is declared but " *
                        "referenced by no edge (esm-spec §10.9)"
                )
            )
        end
    end
    return roles, edges
end

"""
    _validate_bind(bind, roles, ref, file)

Check one import's `bind` map against the library's declared `roles`
(esm-spec §10.10.1): every bind key names a role, the binding is total, and
every bound value resolves to a component of `file`.
"""
function _validate_bind(
        bind::AbstractDict, roles::Vector{String},
        ref::AbstractString, file::EsmFile
    )
    role_set = Set{String}(roles)
    for key in keys(bind)
        if !(key in role_set)
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_IMPORT_UNKNOWN_ROLE,
                    "coupling_import ref '$(ref)': bind key '$(key)' is not a declared " *
                        "role (esm-spec §10.10.1)"
                )
            )
        end
    end
    for role in roles
        if !haskey(bind, role)
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_IMPORT_ROLE_UNBOUND,
                    "coupling_import ref '$(ref)': role '$(role)' has no bind entry " *
                        "(binding is total, esm-spec §10.10.1)"
                )
            )
        end
        if !_resolves_to_component(file, bind[role])
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.COUPLING_IMPORT_BIND_NOT_A_COMPONENT,
                    "coupling_import ref '$(ref)': bind '$(role)' -> '$(bind[role])' " *
                        "does not resolve to a component (esm-spec §10.10.1)"
                )
            )
        end
    end
    return
end

# Expand a validated library's edges: substitute bound actuals for role names,
# one simultaneous rewrite per edge (esm-spec §10.10.2). A definition an edge's
# transform references is one of the component that owns the bound `to` (§10.4).
function _expand_edges(edges, bind::AbstractDict, file::EsmFile)::Vector{CouplingEntry}
    rw = ref_ -> _rewrite_scoped_ref(ref_, bind)
    expanded = CouplingEntry[]
    for edge in edges
        clone = _to_ordered(edge)   # fresh native copy: the rewrite mutates it
        _rewrite_entry!(clone, rw, _scoped_only(rw))
        for (_, _, tr, owner) in _variable_map_transforms(OrderedDict{String, Any}("coupling" => Any[clone]))
            definitions, scope = _owned_definitions(file, owner), "$owner coupling transform"
            _check_surviving_refs(tr, definitions, scope)
            beside = _names_declared_beside(file, string(clone["to"]))
            _check_called_bodies(_CalledBodies(definitions, owner), tr, beside, scope)
        end
        push!(expanded, coerce_coupling_entry(clone))
    end
    return expanded
end

# The registry of the top-level component `name` of the typed `file`.
function _owned_definitions(file::EsmFile, name::AbstractString)
    blocks = something(file.component_templates, OrderedDict{String, Any}())
    section = file.models !== nothing && haskey(file.models, name) ? "models" : "reaction_systems"
    return get(OrderedDict{String, Any}, blocks, "$section.$name")
end

# The names declared by the component of the typed `file`, or the subsystem of
# one, that owns the scoped reference `to`.
function _names_declared_beside(file::EsmFile, to::String)
    owner, path... = split(to, '.')[1:(end - 1)]
    models = something(file.models, OrderedDict{String, Any}())
    top = haskey(models, owner) ? models[owner] : get(something(file.reaction_systems, OrderedDict{String, Any}()), owner, nothing)
    component = top === nothing ? nothing : _subsystem_at(top, path)
    component isa Model && return Set{String}(keys(component.variables))
    component isa ReactionSystem || return Set{String}()
    return Set{String}(x.name for x in Iterators.flatten((component.species, component.parameters)))
end

"""
    _expand_one(lib, ref, bind, file) -> Vector{CouplingEntry}

Validate a resolved coupling-library document and expand one `coupling_import`
entry into its concrete edges, bound to `bind`. Raises the esm-spec §10.11
diagnostics. Three phases: [`_validate_library`](@ref) (§10.9),
[`_validate_bind`](@ref) (§10.10.1), [`_expand_edges`](@ref) (§10.10.2).
"""
function _expand_one(lib, ref::AbstractString, bind::AbstractDict, file::EsmFile)::Vector{CouplingEntry}
    roles, edges = _validate_library(lib, ref)
    _validate_bind(bind, roles, ref, file)
    return _expand_edges(edges, bind, file)
end

"""
    expand_coupling_imports(file::EsmFile; base_path=".", load_ref=nothing)
        -> Vector{CouplingEntry}

Expand every `CouplingImport` entry in `file.coupling` into concrete edges,
splicing them in the position of the import entry (esm-spec §10.10.3). Returns
the effective coupling vector; a file with no `coupling_import` entries returns
`file.coupling` unchanged (same object, so no reload) and needs no options.

The import `ref`s resolve against `file.coupling_import_base`, the directory
the loader recorded for the document, and otherwise against `base_path`.
`load_ref` is an optional reader of raw library documents
`(ref, base_path) -> raw JSON doc` (tests supply an in-memory one); what it
returns passes the same op-spelling boundary as a file read. By default the
libraries are read from local files ([`_read_coupling_library`](@ref)).
"""
function expand_coupling_imports(
        file::EsmFile; base_path::AbstractString = ".",
        load_ref = nothing
    )::Vector{CouplingEntry}
    coupling = file.coupling
    any(e -> e isa CouplingImport, coupling) || return coupling
    src = _DocumentSource()
    out = CouplingEntry[]
    for entry in coupling
        if !(entry isa CouplingImport)
            push!(out, entry)
            continue
        end
        base = something(file.coupling_import_base, String(base_path))
        lib = if load_ref === nothing
            _read_coupling_library(src, _ref_base(base), entry.ref)
        else
            raw = _rebrand(
                ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
                "coupling_import ref '$(entry.ref)' failed to load"
            ) do
                load_ref(entry.ref, base)
            end
            _library_wire_form(raw)
        end
        for expanded_edge in _expand_one(lib, entry.ref, entry.bind, file)
            push!(out, expanded_edge)
        end
    end
    return out
end
