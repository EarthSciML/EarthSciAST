# Selection (API_SPEC §5.8, "Selection"): one operator of a program, as a pure
# rewrite of its flattened system — the summands a term-provenance selection
# keeps, writing only the operator's variables. `select` (rhs_program.jl) builds
# the result.

_origin_str(o::TermOrigin) = o.component !== nothing ? "{component: $(o.component)}" :
    "{coupling: $(o.coupling)}"

# The state a flattened equation's left-hand side differentiates, or `nothing`
# for an equation that is not a `D` equation.
function _d_target(lhs::ASTExpr)
    body = lhs
    if body isa OpExpr && _is_faq_op((body::OpExpr).op) && (body::OpExpr).expr_body !== nothing
        body = (body::OpExpr).expr_body
    end
    (body isa OpExpr && (body::OpExpr).op == "D" && length((body::OpExpr).args) == 1) ||
        return nothing
    a = (body::OpExpr).args[1]
    a isa VarExpr && return (a::VarExpr).name
    (
        a isa OpExpr && (a::OpExpr).op == "index" && !isempty((a::OpExpr).args) &&
            (a::OpExpr).args[1] isa VarExpr
    ) && return ((a::OpExpr).args[1]::VarExpr).name
    return nothing
end

_normalize_terms(terms::Symbol) = terms === :all ? :all :
    throw(ArgumentError("select: `terms` is `:all` or a vector of TermOrigin, got :$terms"))
function _normalize_terms(terms)
    out = TermOrigin[]
    for t in terms
        t isa TermOrigin || throw(
            ArgumentError(
                "select: `terms` is `:all` or a vector of TermOrigin, got an element $(repr(t))"
            )
        )
        push!(out, t)
    end
    return out
end

# The names a definition of `e` depends on: the variables it reads, the names
# its `join` clauses hold as strings (`_join_read_names!`), and the index sets
# its ranges draw from (`_index_set_dependencies`).
function _selection_reads!(names::Set{String}, sets::Set{String}, e, tt)
    _join_read_names!(_referenced_var_names(e, names), e)
    return _selection_ranges!(sets, e, tt)
end

function _selection_ranges!(sets::Set{String}, e::ASTExpr, tt)
    function visit(x, _ = nothing)
        (x isa OpExpr && x.ranges !== nothing) || return
        for r in values(x.ranges)
            r isa IndexSetRef && push!(sets, r.from)
        end
        return
    end
    if tt === nothing
        foreach_subexpr_once(visit, e)
    else
        _tpl_foreach_node(visit, tt, e)
    end
    return nothing
end

# What a range over each index set of `flat` depends on, which the set names
# rather than any expression: a ragged set's `offsets` and `values`, and the
# definition in `defs` holding a derived set's `from_faq` producer node. Keep
# the full scope's bare bindings where a tie would let pruning change them.
function _index_set_dependencies(flat::FlattenedSystem, defs)
    holds_id(e, id) = begin
        found = false
        foreach_subexpr_once(e) do x
            x isa OpExpr && (x::OpExpr).id == id && (found = true)
        end
        found
    end
    out = Dict{String, Vector{String}}()
    index_sets = flat.index_sets
    factor_scope = if any(s -> s.kind == "ragged", values(flat.index_sets))
        variables = merge(flat.state_variables, flat.parameters, flat.observed_variables)
        _ragged_factor_scope(flat.index_sets, variables)
    else
        _EMPTY_FACTOR_SCOPE
    end
    for (name, s) in flat.index_sets
        deps = String[]
        if s.kind == "ragged"
            factors = (s.offsets, s.values)
            bare = map(n -> n !== nothing && get(factor_scope, n, nothing) == n, factors)
            if bare != s._bare_factors
                index_sets === flat.index_sets && (index_sets = copy(index_sets))
                index_sets[name] = reconstruct(s; _bare_factors = bare)
            end
            for n in factors
                n === nothing || push!(deps, get(factor_scope, n, n))
            end
        elseif s.kind == "derived" && s.from_faq !== nothing
            append!(deps, (d for (d, rhss) in defs if any(r -> holds_id(r, s.from_faq), rhss)))
        end
        isempty(deps) || (out[name] = deps)
    end
    return out, index_sets
end

# The selected flattened system (rules 1–3 of "Selection") and the state names
# its kept rules read, directly or through observeds.
#
# `writable` is the set `writes` draws from: every state of `flat` for the
# Problem's whole model, a program's own written variables for a selection of
# a selection (whose other states are read-only `aux`).
function _select_flat(
        flat::FlattenedSystem, writes, terms,
        writable = Set{String}(keys(flat.state_variables))
    )
    states = flat.state_variables
    W = Set{String}()
    if writes === :all
        union!(W, writable)
    else
        for w in writes
            ws = String(w)
            ws in writable || throw(
                SimulateError(
                    "select: `writes` names '$ws', which is not a variable this program " *
                        "writes; it writes $(join(sort!(collect(writable)), ", "))",
                    ERROR_CODES.UNDEFINED_VARIABLE
                )
            )
            push!(W, ws)
        end
    end
    keep(c::Contribution) = terms === :all ||
        any(o -> o in terms, c.origins)
    eqs = Equation[]
    contribs = Vector{Contribution}[]
    for (eq, cs) in zip(flat.equations, flat.equation_contributions)
        tgt = _d_target(eq.lhs)
        if tgt === nothing
            push!(eqs, eq)
            push!(contribs, cs)
            continue
        end
        kept = Contribution[c for c in cs if keep(c)]
        if !(tgt in W)
            isempty(kept) || throw(
                _range_error(
                    ERROR_CODES.RANGE_SELECTION_WRITES_INCOMPLETE,
                    "select: '$tgt' has kept contributions authored by " *
                        join(unique!([_origin_str(o) for c in kept for o in c.origins]), ", ") *
                        " but is not in `writes`; add '$tgt' to `writes` or drop those terms"
                )
            )
            continue
        end
        lifted = _is_lifted(eq, flat.lifted_shapes)
        if isempty(kept)
            # An operator that does not touch a variable it writes: rhs 0.
            zero = Contribution[Contribution(NumExpr(0.0), TermOrigin[])]
            push!(eqs, _equation_from(eq, zero, lifted))
            push!(contribs, zero)
        elseif length(kept) == length(cs)
            push!(eqs, eq)
            push!(contribs, cs)
        else
            push!(eqs, _equation_from(eq, kept, lifted))
            push!(contribs, kept)
        end
    end
    # ---- the states and observeds the kept rules reach ----
    # Read through every surviving template reference without expanding it
    # (esm-spec §9.6.4 rule 2): each reference carries, as implicit bindings,
    # the names its body reads from its caller (`_tpl_augment`).
    xeqs = _tpl_augmented_equations(eqs, flat.template_registry)
    # Range parameters are structural. Only the specialized body names the
    # index set the call will use.
    tt = !isempty(flat.template_registry) &&
        any(s -> s.kind in ("ragged", "derived"), values(flat.index_sets)) ?
        _TplTable(flat.template_registry) : nothing
    defs = Dict{String, Vector{ASTExpr}}()
    roots = Set{String}()
    ranges = Set{String}()
    for eq in xeqs
        if _d_target(eq.lhs) !== nothing
            _selection_reads!(roots, ranges, eq.rhs, tt)
            _selection_ranges!(ranges, eq.lhs, tt)
        elseif eq.lhs isa VarExpr
            push!(get!(() -> ASTExpr[], defs, (eq.lhs::VarExpr).name), eq.rhs)
        else
            _selection_reads!(roots, ranges, eq.lhs, tt)
            _selection_reads!(roots, ranges, eq.rhs, tt)
        end
    end
    set_deps, index_sets = _index_set_dependencies(flat, defs)
    reached = Set{String}()
    reached_sets = Set{String}()
    function reach!(todo, todo_sets)
        while !isempty(todo) || !isempty(todo_sets)
            while !isempty(todo_sets)
                s = pop!(todo_sets)
                s in reached_sets && continue
                push!(reached_sets, s)
                union!(todo, get(set_deps, s, ()))
                iset = get(flat.index_sets, s, nothing)
                (iset !== nothing && iset.of !== nothing) && union!(todo_sets, iset.of)
            end
            isempty(todo) && break
            n = pop!(todo)
            n in reached && continue
            push!(reached, n)
            for d in get(defs, n, ())
                _selection_reads!(todo, todo_sets, d, tt)
            end
        end
        return reached
    end
    reach!(roots, ranges)
    R = Set{String}(n for n in reached if haskey(states, n))
    live_states = union(W, R)
    # A kept state's initial condition — its explicit `ic` (`flat.field_ics`)
    # or an initialization equation `_select_init` keeps, both filed apart from
    # `equations` — is evaluated at the start of the run and may read
    # observeds over parameters (esm-spec §11.4.2), directly or through a
    # template body: those stay too, or the build of the selection has no
    # definition for them. Such an equation reads no state's trajectory
    # (`ic_reads_state`, refused here as the start of the run would, since a
    # state it reaches would otherwise be dropped while its readers stay), so
    # the live states do not change.
    ic_eqs = Equation[
        Equation(OpExpr("ic", ASTExpr[VarExpr(s)]), rhs)
            for (s, rhs) in flat.field_ics if s in live_states
    ]
    append!(ic_eqs, _select_init(flat.initialization_equations, live_states))
    if !isempty(ic_eqs)
        ic_eqs = _tpl_augmented_equations(ic_eqs, flat.template_registry)
        # An observed is a name a bare equation defines: one the system files
        # as observed, or an algebraically defined state (`_algebraic_states`).
        alg = _algebraic_states(flat)
        obs = Dict{String, ASTExpr}()
        for (n, ds) in defs
            # The refusal reads only the names a definition reads, so an
            # observed defined region by region is all its pieces at once.
            (haskey(flat.observed_variables, n) || n in alg) &&
                (obs[n] = length(ds) == 1 ? only(ds) : OpExpr("+", ds))
        end
        _refuse_ic_trajectory_reads(
            ic_eqs,
            Set{String}(n for n in keys(states) if !haskey(flat.observed_variables, n) && !(n in alg)),
            obs; error = (code, msg) -> SimulateError("[$(code)] " * msg, code)
        )
        ic_reads = Set{String}()
        ic_ranges = Set{String}()
        for eq in ic_eqs
            _selection_reads!(ic_reads, ic_ranges, eq.lhs, tt)
            _selection_reads!(ic_reads, ic_ranges, eq.rhs, tt)
        end
        reach!(ic_reads, ic_ranges)
    end
    live = union(reached, live_states)
    # ---- drop what no kept rule reaches ----
    eqs2 = Equation[]
    contribs2 = Vector{Contribution}[]
    for (eq, cs) in zip(eqs, contribs)
        if _d_target(eq.lhs) === nothing && eq.lhs isa VarExpr &&
                !((eq.lhs::VarExpr).name in live)
            continue
        end
        push!(eqs2, eq)
        push!(contribs2, cs)
    end
    filt(d) = OrderedDict{String, ModelVariable}(k => v for (k, v) in d if k in live)
    flat2 = FlattenedSystem(
        flat;
        state_variables = OrderedDict{String, ModelVariable}(
            k => v for (k, v) in states
                if k in live_states
        ),
        observed_variables = filt(flat.observed_variables),
        index_sets = index_sets,
        algebraic_variables = OrderedDict{String, ModelVariable}(
            k => v for (k, v) in flat.algebraic_variables if k in live_states
        ),
        equations = eqs2,
        field_ics = Pair{String, ASTExpr}[p for p in flat.field_ics if first(p) in live_states],
        lifted_shapes = OrderedDict{String, Vector{Int}}(
            k => v for (k, v) in flat.lifted_shapes if k in live_states
        ),
        equation_contributions = contribs2
    )
    return flat2, W, R
end

# The states the equations of a program's flattened system read. Every equation
# counts, also one that defines an observed: a system keeps the observeds a rule
# reaches, and any other it keeps is computed too. So nothing a program computes
# reads a state left out here.
function _program_reads(flat::FlattenedSystem)
    names = Set{String}()
    sets = Set{String}()
    tt = isempty(flat.template_registry) ? nothing : _TplTable(flat.template_registry)
    defs = Dict{String, Vector{ASTExpr}}()
    # Through every surviving template reference, as `_select_flat` reads.
    for eq in _tpl_augmented_equations(flat.equations, flat.template_registry)
        _selection_reads!(names, sets, eq.rhs, tt)
        if _d_target(eq.lhs) !== nothing
            _selection_ranges!(sets, eq.lhs, tt)
        elseif eq.lhs isa VarExpr
            push!(get!(() -> ASTExpr[], defs, (eq.lhs::VarExpr).name), eq.rhs)
        else
            _selection_reads!(names, sets, eq.lhs, tt)
        end
    end
    foreach(d -> union!(names, d), values(first(_index_set_dependencies(flat, defs))))
    return Set{String}(n for n in names if haskey(flat.state_variables, n))
end

# The faq initialization equations whose target the selection kept.
function _select_init(init::Vector{Equation}, live_states)
    out = Equation[]
    for eq in init
        refs = _referenced_var_names(eq.lhs)
        any(r -> r in live_states, refs) && push!(out, eq)
    end
    return out
end
