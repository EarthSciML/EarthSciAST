# The intermediate equations of an operator model (esm-spec §6.4, "Intermediate
# equations"): an observed unknown of an operator model that depends on `_var`
# exists once per ODE state the model is composed onto, in the instance scope of
# that state (`Advection.Chemistry.O3.flux`).

# ----------------------------------------------------------------------------
# Which unknowns, and what their instances are called
# ----------------------------------------------------------------------------

# Every variable the expressions name, `join` key columns and envelope factors
# included, each spelling of the placeholder as `_var`.
function _names_read(exprs...)
    names = Set{String}()
    for expr in exprs
        foreach_subexpr_once(expr) do e
            e isa VarExpr && push!(names, is_placeholder(e.name) ? PLACEHOLDER_VAR : e.name)
        end
        _join_read_names!(names, expr)
    end
    return names
end

"""
    _placeholder_unknowns(st, b, others = (); fed = nothing) -> Vector{String}

The unknowns of the operator model `b`, and of its subsystems, that depend on
`_var` (esm-spec §6.4), in document order: an equation that defines one reads
`_var`, itself or in the bindings of a reference, or reads another such unknown.
An implicit constraint defines the algebraic unknowns it holds; an
initialization equation defines no unknown. `others` are unknowns of other operator
models composed onto the same system that depend on `_var`, and `fed` gives the
names that a `variable_map` not yet applied reads for a parameter.
"""
function _placeholder_unknowns(st, b::AbstractString, others = (); fed = nothing)
    seeds = Set{String}([PLACEHOLDER_VAR; others...])
    equations = Tuple{Union{String, Nothing}, Set{String}}[
        (lhs_dependent_variable(fe.eq.lhs), _names_read(fe.eq.lhs, fe.eq.rhs))
            for fe in st.equations if fe.owner == b && !_is_initialization_equation(fe.eq)
    ]
    if fed !== nothing
        for (_, names) in equations, name in intersect(names, keys(fed))
            union!(names, fed[name])
        end
    end
    any(((_, names),) -> !isdisjoint(names, seeds), equations) || return String[]
    unknowns = String[
        n for n in st.declared_unknowns
            if _component_root(n) == b && (haskey(st.states, n) || haskey(st.observeds, n))
    ]
    reads = Dict{String, Set{String}}(n => Set{String}() for n in unknowns)
    algebraic = setdiff(Set(unknowns), Set(first(eq) for eq in equations))
    for (dep, names) in equations
        for target in (dep === nothing ? intersect(names, algebraic) : (dep,))
            haskey(reads, target) && union!(reads[target], names)
        end
    end
    found = seeds
    _saturate!() do
        n0 = length(found)
        for (name, names) in reads
            isdisjoint(names, found) || push!(found, name)
        end
        return length(found) > n0
    end
    return filter(in(found), unknowns)
end

# The instance for the state `x` of the unknown `name` of the operator model
# `b`: the state's flattened name is a scope directly under the model's.
_instance_name(name::AbstractString, b::AbstractString, x::AbstractString) =
    string(b, ".", x, ".", _strip_component_root(name))

# The state whose instance of `name` is `instance`.
function _instance_state(name::AbstractString, instance::AbstractString)
    b, tail = _component_root(name), _strip_component_root(name)
    return String(chopsuffix(chopprefix(instance, b * "."), "." * tail))
end

# The operator models of `operator_compose` entries: every system but the first.
_operator_names(entries) = unique!(
    String[b for e in entries if e isa CouplingOperatorCompose for b in Iterators.drop(e.systems, 1)]
)

# ----------------------------------------------------------------------------
# The names a document may use (esm-spec §6.4, point 5)
# ----------------------------------------------------------------------------

"""
    _possible_instances(file::EsmFile) -> OrderedDict{String, String}

Every name an instance of an operator model's intermediate can have in the
flattened system of `file`, mapped to the authored name: for each such unknown,
one per ODE state of a component that an `operator_compose` entry names. Which
of them exist depends on what the entries merge, and flatten refuses a reference
to one that does not (`_check_instance_references`). A reference check before
flatten, `validate`'s included, resolves these names to the authored
declaration, wherever the entry stands in `coupling`.

An operator model that cannot be collected has none here; its own error is
reported where it is found.
"""
function _possible_instances(file::EsmFile)
    possible = OrderedDict{String, String}()
    (file.models === nothing || isempty(file.coupling)) && return possible
    candidates = String[name for (name, m) in file.models if _has_placeholder_intermediate(file, name, m)]
    isempty(candidates) && return possible
    entries = CouplingOperatorCompose[e for e in _known_coupling(file) if e isa CouplingOperatorCompose]
    operators, targets = _operator_targets(entries)
    # One without an intermediate on `_var` may have one on another model's.
    isdisjoint(operators, candidates) && return possible
    composed = Set{String}(Iterators.flatten(e.systems for e in entries))
    states = _ode_state_names(file, composed)
    collected = Dict{String, Any}()
    for b in operators
        haskey(file.models, b) || continue
        try
            collected[b] = _collect_only(file, (b,))
        catch e
            e isa InterruptException && rethrow()
        end
    end
    # A parameter that a `variable_map` feeds stands for what it reads.
    maps = CouplingVariableMap[
        e for e in _known_coupling(file) if e isa CouplingVariableMap && _component_root(e.to) in operators
    ]
    fed = Dict{String, Set{String}}(e.to => delete!(_coupling_entry_names(e), e.to) for e in maps)
    unknowns(b, others) = haskey(collected, b) ? _placeholder_unknowns(collected[b], b, others; fed) : String[]
    dependent = _dependent_unknowns(unknowns, operators, targets)
    for b in operators
        haskey(collected, b) || continue
        names = String[n for n in get(dependent, b, ()) if haskey(collected[b].observeds, n)]
        # An expression transform makes its parameter an observed.
        theirs = Set{String}(n for o in _operator_peers(targets, b) for n in get(dependent, o, ()))
        append!(
            names, (
                e.to for e in maps if e.transform isa ASTExpr && _component_root(e.to) == b &&
                    !isdisjoint(fed[e.to], theirs)
            )
        )
        for name in names, x in states
            possible[_instance_name(name, b, x)] = name
        end
    end
    return possible
end

# Whether an equation of `m`, or of a subsystem, for something other than `_var`
# may read it: a cheap test, before the components are collected.
function _has_placeholder_intermediate(file::EsmFile, name::String, m::Model)
    found = Ref(false)
    _foreach_component(m, ""; scope = name) do c, _, _, _
        for eq in c.equations
            dep = lhs_dependent_variable(eq.lhs)
            dep !== nothing && is_placeholder(dep) && continue
            found[] = found[] || PLACEHOLDER_VAR in _names_read(eq.lhs, eq.rhs)
        end
    end
    found[] && return true
    ct = file.component_templates
    block = ct === nothing ? nothing : get(ct, "models.$name", nothing)
    block === nothing && return false
    _walk_json(block) do _, value
        found[] = found[] || (value isa AbstractString && value == PLACEHOLDER_VAR)
        return !found[]
    end
    return found[]
end

# The coupling entries of `file`, each `coupling_import` it can read replaced by
# its edges. One it cannot read is reported by the check of the entry itself.
function _known_coupling(file::EsmFile)
    any(e -> e isa CouplingImport, file.coupling) || return file.coupling
    out = CouplingEntry[]
    for entry in file.coupling
        if !(entry isa CouplingImport)
            push!(out, entry)
        elseif file.coupling_import_base !== nothing
            edges = try
                expand_coupling_imports(reconstruct(file; coupling = CouplingEntry[entry]))
            catch e
                e isa InterruptException && rethrow()
                continue
            end
            append!(out, edges)
        end
    end
    return out
end

# The scoped names of the ODE states (esm-spec §6.3.1) of the components of
# `file` that `roots` names, each differentiated by its own component or, by its
# scoped name, by another.
function _ode_state_names(file::EsmFile, roots)
    out = Set{String}(n for n in _species_names(file) if _component_root(n) in roots)
    for (name, model) in file.models
        name in roots || continue
        _foreach_component(model, ""; scope = name) do c, _, _, scope
            union!(out, ("$scope.$x" for x in ode_states(c)))
        end
    end
    union!(out, (n for n in _DottedTargets(file.models).differentiated if _component_root(n) in roots))
    return sort!(collect(out))
end

# The components of `file` that `roots` names, collected as flatten collects
# them, without a coupling.
function _collect_only(file::EsmFile, roots)
    only_roots(table) = table === nothing ? nothing :
        OrderedDict(name => c for (name, c) in table if name in roots)
    only = reconstruct(
        file; models = only_roots(file.models),
        reaction_systems = only_roots(file.reaction_systems), coupling = CouplingEntry[]
    )
    # Dynamic: every reference check can come here, and would otherwise keep a
    # backedge into flatten's collection (`_dynamic`).
    return _dynamic(_collected_state, only)::FlattenState
end

# ----------------------------------------------------------------------------
# Expansion (esm-libraries-spec §4.7.1 step 3)
# ----------------------------------------------------------------------------

"""
    _expand_placeholders!(st, ops, entry, species, expanded)

Expand `_var` in the equations of the operator models of an `operator_compose`
entry against the ODE states of its target ([`_placeholder_targets`](@ref)).

An equation that names `_var` is cloned once per state, where it stands and with
its contributions; so is every equation of an observed unknown that depends on
`_var`, which becomes one instance per state (esm-spec §6.4, "Intermediate
equations"). The instances take the authored declaration's place in the tables,
and are recorded in `st.placeholder_instances`. An instance has the axes of its
state that the operator model does not use too, and a read of another operator
model's intermediate is of the instance for the same state (`ops`,
[`_OperatorModels`](@ref)). Only the equations of this
entry's operator models are expanded: another `operator_compose` naming a
different operator has its own.
"""
function _expand_placeholders!(st, ops, entry::CouplingOperatorCompose, species, expanded)
    states = _placeholder_targets(st.equations, st.states, species, entry.systems[1])
    return isempty(states) ? st : _expand_onto_states!(st, ops, entry, states, expanded)
end

# `_expand_placeholders!` onto `states`. With none, the operator models'
# equations on `_var` and their intermediates are removed.
function _expand_onto_states!(st, ops, entry::CouplingOperatorCompose, states::Vector{String}, expanded)
    a = entry.systems[1]
    for b in _operator_names((entry,))
        isempty(states) && b in expanded && continue
        push!(expanded, b)
        # An earlier expansion replaced some.
        dependent = filter(n -> haskey(st.observeds, n) || haskey(st.states, n), get(ops.dependent, b, String[]))
        single = filter(n -> !haskey(st.observeds, n), dependent)
        if !isempty(dependent)
            isempty(states) || _refuse_taken_scope_name(st, b, a, first(dependent))
            isempty(single) || length(states) <= 1 || throw(
                PlaceholderUnknownNotRepeatedError(
                    "operator_compose($a + $b): $(join(single, ", ")) depends on `_var` and is not an " *
                        "observed unknown, so it has no instance for each of the $(length(states)) " *
                        "states of '$a' (esm-spec §6.4)."
                )
            )
        end
        made = OrderedDict{String, Vector{String}}(
            name => String[_instance_name(name, b, x) for x in states]
                for name in dependent if haskey(st.observeds, name)
        )
        # The other operator models' unknowns that `b` reads for the same state.
        others = Dict{String, String}(
            n => o for o in _operator_peers(ops, b) for n in get(ops.dependent, o, ()) if n in ops.repeated
        )
        composes = any(fe -> fe.owner == b && PLACEHOLDER_VAR in _names_read(fe.eq.lhs, fe.eq.rhs), st.equations)
        frames = [composes ? _state_frame(ops, st, a, b, x) : nothing for x in states]
        # For each state, what stands for each repeated unknown.
        renames = map(enumerate(states)) do (k, x)
            Dict{String, String}(
                [n => _instance_name(n, o, x) for (n, o) in others]..., (n => names[k] for (n, names) in made)...
            )
        end
        _expand_operator_equations!(st, b, states, renames, made, others, frames)
        if length(states) == 1
            for name in single
                st.states[name] = _lift_declaration(only(frames), st, name, st.states[name])
            end
        end
        isempty(made) && continue
        rewrite(k) = e -> _substitute_placeholder(e, PLACEHOLDER_VAR, states[k], renames[k])
        declare(k, name, v) = _lift_declaration(frames[k], st, name, v)
        st.states = _with_instances(st.states, made, rewrite, declare)
        st.observeds = _with_instances(st.observeds, made, rewrite, declare)
        st.guesses = _with_instances(st.guesses, made, rewrite)
        st.declared_unknowns = String[i for n in st.declared_unknowns for i in get(made, n, (n,))]
        merge!(st.placeholder_instances, made)
    end
    return st
end

# The equations of `b` for each of `states`: those that define an instance
# (`made`), or read `_var` or an unknown of `others`, in the frame of the state.
function _expand_operator_equations!(st, b, states, renames, made, others, frames)
    pool = st.equations
    out = _FlatEq[]
    for fe in pool
        dep = lhs_dependent_variable(fe.eq.lhs)
        repeated = fe.owner == b && (
            haskey(made, something(dep, "")) ||
                any(n -> n == PLACEHOLDER_VAR || haskey(others, n), _names_read(fe.eq.lhs, fe.eq.rhs))
        )
        if !repeated
            push!(out, fe)
            continue
        end
        for (k, x) in enumerate(states)
            lhs, contribs = frames[k] === nothing ? (fe.eq.lhs, fe.contribs) : _lift_for_state(frames[k], st, fe)
            rewrite(e) = _substitute_placeholder(e, PLACEHOLDER_VAR, x, renames[k])
            cs = Contribution[Contribution(rewrite(c.expr), c.origins) for c in contribs]
            push!(out, _with_contribs(fe, cs; lhs = rewrite(lhs)))
        end
    end
    return append!(empty!(pool), out)
end

# `table` (unknowns or guesses, by name) with each repeated unknown replaced,
# where it stands, by its instances; `rewrite(k)` writes the `k`-th one's sites,
# and `declare(k, name, value)` gives its declaration.
function _with_instances(table::OrderedDict{String, V}, made, rewrite, declare = (_, _, v) -> v) where {V}
    out = OrderedDict{String, V}()
    for (name, value) in table
        if haskey(made, name)
            for (k, instance) in enumerate(made[name])
                out[instance] = _rewrite_entry(rewrite(k), declare(k, name, value))
            end
        else
            out[name] = value
        end
    end
    return out
end
_rewrite_entry(f, v::ModelVariable) = _map_variable_sites(f, v)
_rewrite_entry(f, e::ASTExpr) = f(e)
_rewrite_entry(_, guess) = guess

"""
    _rename_instance_scopes!(st, ops, merged)

Rename the instance scope of each state that `merged` (the renames an
`operator_compose` entry made) renames, so that it always carries the state's
surviving name (esm-spec §6.4, point 2). The old names join `st.merged_renames`.

Two states merged into one have one scope. Their instances of an unknown are
then the same definition, and the first stands for both.
"""
function _rename_instance_scopes!(st, ops, merged::AbstractDict)
    moved = OrderedDict{String, String}()
    isempty(merged) && return st
    # Another operator model may already read an instance that is not made yet.
    awaited = Dict{String, String}(
        _instance_name(n, _component_root(n), x) => _instance_name(n, _component_root(n), y)
            for n in ops.repeated if !haskey(st.placeholder_instances, n) for (x, y) in merged
    )
    if !isempty(awaited)
        _rename_in_pool!(st.equations, awaited)
        renamed(e) = _rename_variables(e, awaited)
        st.states = _map_variable_sites(renamed, st.states)
        st.observeds = _map_variable_sites(renamed, st.observeds)
    end
    dropped = Set{String}()
    for (name, names) in st.placeholder_instances
        b = _component_root(name)
        for instance in names
            x = get(merged, _instance_state(name, instance), nothing)
            x === nothing && continue
            _refuse_taken_scope_name(st, b, _component_root(x), name)
            moved[instance] = _instance_name(name, b, x)
        end
        taken = Set{String}(n for n in names if !haskey(moved, n))
        for instance in names
            haskey(moved, instance) || continue
            moved[instance] in taken && push!(dropped, instance)
            push!(taken, moved[instance])
        end
        st.placeholder_instances[name] = unique(get(moved, n, n) for n in names)
    end
    isempty(dropped) ||
        filter!(fe -> !(something(lhs_dependent_variable(fe.eq.lhs), "") in dropped), st.equations)
    return _rename_instances!(st, moved)
end

# Rename instances, or the authored names that stand for one, in the equations
# and the unknowns' tables, and record the renames in `st.merged_renames`, by
# which `_apply_coupling!` rewrites every other site.
function _rename_instances!(st, renames::AbstractDict{String, String})
    isempty(renames) && return st
    _rename_in_pool!(st.equations, renames)
    renamed(table) = OrderedDict{String, ModelVariable}(get(renames, n, n) => v for (n, v) in table)
    st.states = renamed(st.states)
    st.observeds = renamed(st.observeds)
    st.declared_unknowns = unique(get(renames, n, n) for n in st.declared_unknowns)
    _compose_renames!(st.merged_renames, renames)
    return st
end

# The authored name names the instance when there is exactly one (point 5).
_name_single_instances!(st) = _rename_instances!(
    st, OrderedDict{String, String}(
        name => only(names) for (name, names) in st.placeholder_instances if length(names) == 1
    )
)

# ----------------------------------------------------------------------------
# Refusals
# ----------------------------------------------------------------------------

# esm-spec §6.4, point 3: the scopes `b.head.…` when `head` is a subsystem of `b`.
function _refuse_taken_scope_name(st, b, head, intermediate)
    models = st.file.models
    operator = models !== nothing && haskey(models, b) ? models[b] : st.file.reaction_systems[b]
    haskey(operator.subsystems, head) || return
    throw(
        PlaceholderScopeNameTakenError(
            "'$b.$head' is a subsystem, and also the start of the scope '$b.<state>' that holds the " *
                "instances of '$intermediate', which depends on `_var` (esm-spec §6.4). Rename the " *
                "subsystem."
        )
    )
end

"""
    _unmatched_intermediates(st, ops) -> Set{String}

The authored names of every operator model's intermediates. Neither they nor
their instances are matched by an `operator_compose` entry (esm-spec §6.4, point
6), so a `translate` endpoint that names an unknown that depends on `_var` could
have no effect, and is refused.
"""
function _unmatched_intermediates(st, ops)
    entries = filter(e -> e isa CouplingOperatorCompose, st.file.coupling)
    dependent = Set{String}(Iterators.flatten(values(ops.dependent)))
    isempty(dependent) && return dependent
    for entry in entries
        length(entry.systems) >= 2 || continue
        a, b = entry.systems[1], entry.systems[2]
        for (b_name, (a_name, _)) in _inverse_translate(entry.translate, a, b), endpoint in (a_name, b_name)
            endpoint in dependent && throw(
                FlattenRefusal(
                    ERROR_CODES.UNRESOLVED_SCOPED_REF,
                    "[$(ERROR_CODES.UNRESOLVED_SCOPED_REF)] operator_compose($a + $b): the translate " *
                        "endpoint '$endpoint' names an unknown that depends on `_var`, which takes no " *
                        "part in the matching (esm-spec §6.4)."
                )
            )
        end
    end
    return filter!(n -> haskey(st.observeds, n), dependent)
end

"""
    _check_instance_references(st, applied)

Refuse a reference that gives the authored name of an intermediate with several
instances, or a name in an instance scope that is no instance (esm-spec §6.4,
point 5), wherever it stands: an equation, a bound, a guess, an update rule, an
event or a coupling entry. An event or an update rule of the operator model
itself that gives the authored name is refused as not repeated (point 7).
`applied` is the positions of the coupling entries already read for each state.
"""
function _check_instance_references(st, applied)
    isempty(st.placeholder_instances) && return
    several = filter(((_, names),) -> length(names) > 1, st.placeholder_instances)
    absent = Set{String}(name for (name, names) in st.placeholder_instances if isempty(names))
    known = union(Set{String}(Iterators.flatten(values(st.placeholder_instances))), keys(st.merged_renames))
    operators = Set{String}(_component_root(name) for name in keys(st.placeholder_instances))
    # A path from an operator model on to the name of a component, which is no
    # subsystem of the model (`_refuse_taken_scope_name`), is an instance scope.
    in_scope(name) = _component_root(name) in operators && count('.', name) > 1 &&
        _component_root(_strip_component_root(name)) in st.components && !_subsystem_member(st.file, name)
    function check(names, reader)
        for (name, instances) in several
            name in names && throw(PlaceholderInstanceAmbiguousError(name, instances, reader))
        end
        for name in sort!(filter(n -> !(n in known) && (n in absent || in_scope(n)), collect(names)))
            throw(
                FlattenRefusal(
                    ERROR_CODES.UNRESOLVED_SCOPED_REF,
                    "[$(ERROR_CODES.UNRESOLVED_SCOPED_REF)] $reader reads '$name', but no instance of an " *
                        "operator model's intermediates has this name (esm-spec §6.4)."
                )
            )
        end
        return
    end
    # `names`, read or set by `reader` of the component `root`.
    function check_repeated(names, root, reader)
        for (name, instances) in several
            (name in names && _component_root(name) == root) || continue
            throw(
                PlaceholderUnknownNotRepeatedError(
                    "$reader of '$root' reads or sets '$name', which has one instance per matched " *
                        "state, and the operator model's events and update handlers are not repeated " *
                        "(esm-spec §6.4). Name one instance: $(join(instances, ", "))."
                )
            )
        end
        return check(names, reader)
    end

    for fe in st.equations
        dep = lhs_dependent_variable(fe.eq.lhs)
        check(
            _names_read(fe.eq.lhs, fe.eq.rhs),
            dep === nothing ? "a constraint of '$(fe.owner)'" : "the equation for '$dep'"
        )
    end
    for table in (st.states, st.observeds, st.params), (name, v) in table
        bounds = Set{String}()
        for b in (v.lb, v.ub)
            b isa String && push!(bounds, b)
            b isa ASTExpr && union!(bounds, _names_read(b))
        end
        check(bounds, "a bound of '$name'")
        v.update === nothing && continue
        reads = Set{String}()
        _map_variable_sites(
            e -> (union!(reads, _names_read(e)); e), _reconstruct_fields(v; lb = nothing, ub = nothing)
        )
        scope = String(first(rsplit(name, '.'; limit = 2)))
        for rule in v.update
            # A handler's names stay as authored, in the scope of its component.
            (rule.handler === nothing || rule.handler.read_vars === nothing) && continue
            foreach(n -> push!(reads, n, "$scope.$n"), rule.handler.read_vars)
        end
        check_repeated(reads, _component_root(name), "the update of '$name'")
    end
    for (name, value) in st.guesses
        check(value isa ASTExpr ? push!(_names_read(value), name) : Set([name]), "the guess for '$name'")
    end
    # The operator models' own events first, collected alone to tell them apart.
    for root in unique(_component_root(name) for name in keys(several))
        own = _collect_only(st.file, (root,))
        for ev in Iterators.flatten((own.continuous_events, own.discrete_events))
            check_repeated(_event_names(ev), root, "an event")
        end
    end
    for ev in Iterators.flatten((st.continuous_events, st.discrete_events))
        check(_event_names(ev), "an event")
    end
    for (i, entry) in enumerate(st.file.coupling)
        i in applied || check(_coupling_entry_names(entry), "coupling[$(i - 1)]")
    end
    return
end

# Whether the path of `name` goes from a component into a subsystem of it.
function _subsystem_member(file::EsmFile, name::AbstractString)
    root, key = split(name, '.'; limit = 3)
    component, _ = find_top_level_system(file, String(root))
    return component !== nothing && haskey(component.subsystems, String(key))
end

# The names an event reads or sets.
function _event_names(ev::EventType)
    names = Set{String}()
    _map_event_exprs(e -> (union!(names, _names_read(e)); e), ev)
    _rename_affect_targets(n -> (push!(names, n); n), ev)
    return names
end

# The names a `couple` or `variable_map` entry reads or sets.
_coupling_entry_names(::CouplingEntry) = Set{String}()
function _coupling_entry_names(entry::CouplingVariableMap)
    names = Set{String}([entry.from, entry.to])
    return entry.transform isa ASTExpr ? union!(names, _names_read(entry.transform)) : names
end
function _coupling_entry_names(entry::CouplingCouple)
    names = Set{String}()
    raw = get(entry.connector, "equations", nothing)
    raw isa AbstractVector || return names
    for item in raw
        if item isa Equation
            union!(names, _names_read(item.lhs, item.rhs))
        elseif item isa AbstractDict
            for key in ("from", "to", "expression", "lhs", "rhs")
                v = _raw_get(item, key, nothing)
                v isa AbstractString && push!(names, String(v))
                v isa ASTExpr && union!(names, _names_read(v))
            end
        end
    end
    return names
end

# ----------------------------------------------------------------------------
# Reading an instance in a test (esm-spec §6.4, point 5)
# ----------------------------------------------------------------------------

"""
    _instance_scope(file, path) -> Union{Model, Nothing}

The unknowns of the instance scope at `path` (`Advection.Chemistry.O3`, or a
scope of a subsystem below it), each with its authored declaration, as a model
without equations; `nothing` when `path` is no such scope.
"""
function _instance_scope(file::EsmFile, path::AbstractString)
    variables = OrderedDict{String, ModelVariable}()
    for (instance, authored) in _possible_instances(file)
        scope, name = rsplit(instance, '.'; limit = 2)
        scope == path || continue
        owner, _ = rsplit(authored, '.'; limit = 2)
        variables[name] = _component_at(file, owner).variables[name]
    end
    return isempty(variables) ? nothing : Model(variables, Equation[])
end

"""
    _asserted_instance(file, problem, owner, name) -> (owner, name)

The scope and name an assertion on `name` of the component at `owner` reads in
`problem`, built from `file`: those of the instance when it is an intermediate
of an operator model with one instance, or an instance of a state that was
merged away; otherwise `(owner, name)`. With several instances the authored name
is refused.
"""
function _asserted_instance(file::EsmFile, problem, owner::AbstractString, name::AbstractString)
    problem === nothing && return (owner, name)
    cell = _parse_cell_key(name)
    asserted = string(owner, ".", cell === nothing ? name : first(cell))
    possible = _possible_instances(file)
    found = get(problem.merged_renames, asserted, asserted)
    haskey(possible, found) && return (String(first(rsplit(found, '.'; limit = 2))), name)
    flat = only(values(problem.run_file.models)).variables
    instances = String[i for (i, authored) in possible if authored == asserted && haskey(flat, i)]
    isempty(instances) || throw(PlaceholderInstanceAmbiguousError(asserted, instances, "an assertion"))
    return (owner, name)
end

# The declared shape of what an assertion reads. An instance may have more axes
# than its authored declaration (esm-spec §6.4): those of the flattened system.
function _asserted_shape(file::EsmFile, problem, owner::AbstractString, name::AbstractString)
    shape = _variable_shape(file, owner, name)
    problem === nothing && return shape
    v = get(only(values(problem.run_file.models)).variables, "$owner.$name", nothing)
    return v === nothing || v.shape === nothing || length(v.shape) <= length(shape) ||
        !haskey(_possible_instances(file), "$owner.$name") ? shape : String[v.shape...]
end
