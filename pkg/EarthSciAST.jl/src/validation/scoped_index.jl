# The declarations a scoped name can resolve to (esm-spec §4.9.7), indexed once.

"""
    _Declaration(kind, decl, owner)

One declared member of a component: a model's variable (`kind = :variable`,
`decl::ModelVariable`), or a reaction system's species (`:species`,
`decl::Species`) or parameter (`:parameter`, `decl::Parameter`). The owner
identifies the declaring component if invalid keys collide in the index.
"""
struct _Declaration
    kind::Symbol
    decl::Union{ModelVariable, Species, Parameter}
    owner::Union{Model, ReactionSystem}
end

# Every declaration kind; the default policy of a lookup.
const _ALL_DECLARATION_KINDS = (:variable, :species, :parameter)

"""
    _ScopedIndex

Every member of every component below some roots, by scoped name
(`<root>.<sub>….<member>`), with the scoped names of the components themselves
(`components`) and whether every mount below the roots is resolved
(`complete`; an unresolved `SubsystemRef` contributes nothing). Built once per
pass by [`_scoped_index`](@ref); [`_resolve_declaration`](@ref) reads it.
"""
struct _ScopedIndex
    members::Dict{String, _Declaration}
    components::Set{String}
    complete::Bool
end

"""
    _scoped_index(file::EsmFile) -> _ScopedIndex
    _scoped_index(roots) -> _ScopedIndex

The index of every top-level model and reaction system of `file`, at any
depth; or of `roots`, `name => component` pairs (a component's own subsystems,
for the paths relative to it). A non-component root (an unresolved mount) is
skipped and marks the index incomplete.
"""
function _scoped_index(roots)
    members = Dict{String, _Declaration}()
    components = Set{String}()
    complete = Ref(true)
    for (name, root) in roots
        if !(root isa Union{Model, ReactionSystem})
            complete[] = false
            continue
        end
        _foreach_component(root, ""; scope = String(name)) do c, _, _, scope
            push!(components, scope)
            _add_declarations!(members, c, scope)
            all(s -> s isa Union{Model, ReactionSystem}, values(c.subsystems)) ||
                (complete[] = false)
        end
    end
    return _ScopedIndex(members, components, complete[])
end
function _scoped_index(file::EsmFile)
    roots = Pair{String, Any}[]
    file.models === nothing || append!(roots, pairs(file.models))
    file.reaction_systems === nothing || append!(roots, pairs(file.reaction_systems))
    ix = _scoped_index(roots)
    # An instance of an operator model's intermediate has the authored
    # declaration (esm-spec §6.4). Its scope is no component.
    for (instance, authored) in _possible_instances(file)
        d = get(ix.members, authored, nothing)
        d === nothing || get!(ix.members, instance, d)
    end
    return ix
end
_scoped_index(::Nothing) = _ScopedIndex(Dict{String, _Declaration}(), Set{String}(), true)

function _add_declarations!(members, m::Model, scope::String)
    for (name, v) in m.variables
        members["$scope.$name"] = _Declaration(:variable, v, m)
    end
    return members
end
function _add_declarations!(members, rs::ReactionSystem, scope::String)
    for s in rs.species
        members["$scope.$(s.name)"] = _Declaration(:species, s, rs)
    end
    for p in rs.parameters
        members["$scope.$(p.name)"] = _Declaration(:parameter, p, rs)
    end
    return members
end

"""
    _resolve_scoped(members, components, from, ref; absolute = true) -> Union{String, Nothing}

The scoped name `ref` resolves to when written in the component whose scoped
name is `from` (esm-spec §4.6, "References inside a component"; §4.9.7);
`nothing` when `members` (any dictionary keyed by scoped name) does not hold
it. The first segment decides the reading, and no other is tried: a bare
`ref` is `from`'s own member (`from.ref`); a dotted `ref` whose first segment
is a subsystem of `from` (`from.<head>` in `components`, the scoped names of
every component) is relative to `from`; any other dotted `ref` is the
top-level path `ref` itself, which `absolute = false` refuses. With
`from = ""` only the top-level path is tried.
"""
function _resolve_scoped(
        members::AbstractDict, components::AbstractSet, from::AbstractString,
        ref::AbstractString; absolute::Bool = true
    )
    dot = findfirst('.', ref)
    if !isempty(from) && (
            dot === nothing ||
                string(from, ".", SubString(ref, 1, prevind(ref, dot))) in components
        )
        inner = string(from, ".", ref)
        return haskey(members, inner) ? inner : nothing
    end
    return absolute && dot !== nothing && haskey(members, ref) ? String(ref) : nothing
end

"""
    _resolve_declaration(ix, from, ref; kinds = _ALL_DECLARATION_KINDS, absolute = true)
        -> Union{_Declaration, Nothing}

The declaration `ref` names from scope `from` ([`_resolve_scoped`](@ref)), when
its kind is one of `kinds`. Callers differ on what a dotted name may reach, and
say so with the two policy arguments: `kinds` (a data-fed record shape or a
bound reads a model variable or a reaction-system parameter, never a species;
an equation's left-hand side only a model variable) and `absolute` (whether a
dotted name whose head is not a subsystem of `from` may name a top-level path).
A member of another kind
still occupies its name: the lookup does not fall through to a further layer.
"""
function _resolve_declaration(
        ix::_ScopedIndex, from::AbstractString, ref::AbstractString;
        kinds = _ALL_DECLARATION_KINDS, absolute::Bool = true
    )
    key = _resolve_scoped(ix.members, ix.components, from, ref; absolute = absolute)
    key === nothing && return nothing
    d = ix.members[key]
    return d.kind in kinds ? d : nothing
end

"""
    _scoped_name(scope, name, heads = ()) -> String

The scoped name `name` spells in the component `scope` (esm-spec §4.6): a bare
name, or a dotted one whose first segment is in `heads` (the component's
`subsystems` keys), is below the component; any other dotted name is a
top-level path already. With no `scope` the name stays as written.
"""
_scoped_name(scope::AbstractString, name::AbstractString, heads = ())::String =
    !isempty(scope) && (!occursin('.', name) || _reads_local_subsystem(heads, name)) ?
    "$scope.$name" : String(name)

"""
    _component_scope(pointer) -> String

The scoped name of the component the JSON pointer `pointer` lies in
(`/models/A/subsystems/B/equations/0` is in `A.B`); empty for a pointer into
no model or reaction system.
"""
function _component_scope(pointer::AbstractString)::String
    tokens = split(pointer, '/')
    length(tokens) >= 3 && tokens[2] in ("models", "reaction_systems") || return ""
    path = String[_ptr_unescape(tokens[3])]
    i = 4
    while i < length(tokens) && tokens[i] == "subsystems"
        push!(path, _ptr_unescape(tokens[i + 1]))
        i += 2
    end
    return join(path, '.')
end

"""
    _qualified_name(pointer, name, heads = ()) -> String

How the message of a finding at `pointer` names a variable, parameter or
species its component refers to (CONFORMANCE_SPEC §7.2): by the qualified name
([`_scoped_name`](@ref) in [`_component_scope`](@ref)). A caller whose `name`
may be dotted passes the component's `subsystems` keys as `heads`.
"""
_qualified_name(pointer::AbstractString, name::AbstractString, heads = ())::String =
    _scoped_name(_component_scope(pointer), name, heads)
