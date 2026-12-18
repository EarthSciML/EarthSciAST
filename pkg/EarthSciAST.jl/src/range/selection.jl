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
function _selection_reads(e, acc::Set{String} = Set{String}())
    _join_read_names!(_referenced_var_names(e, acc), e)
    e isa ASTExpr && foreach_subexpr_once(e) do x
        (x isa OpExpr && (x::OpExpr).ranges !== nothing) || return
        for r in values((x::OpExpr).ranges)
            r isa IndexSetRef && push!(acc, r.from)
        end
    end
    return acc
end

# What a range over each index set of `flat` depends on, which the set names
# rather than any expression: a ragged set's `offsets` and `values`, a derived
# set's `member_factor` and the definition in `defs` holding its `from_faq`
# producer node, and the parent sets a ragged set ranges `of`. A set spells a
# name as its model wrote it, so a name matches a definition it is the dotted
# tail of.
function _index_set_dependencies(flat::FlattenedSystem, defs)
    holds_id(e, id) = begin
        found = false
        foreach_subexpr_once(e) do x
            x isa OpExpr && (x::OpExpr).id == id && (found = true)
        end
        found
    end
    out = Dict{String, Vector{String}}()
    for (name, s) in flat.index_sets
        named = String[n for n in (s.offsets, s.values, s.member_factor) if n !== nothing]
        deps = String[
            d for (d, rhss) in defs
                if any(n -> d == n || endswith(d, "." * n), named) ||
                (s.from_faq !== nothing && any(r -> holds_id(r, s.from_faq), rhss))
        ]
        s.of === nothing || append!(deps, s.of)
        isempty(deps) || (out[name] = deps)
    end
    return out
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
    defs = Dict{String, Vector{ASTExpr}}()
    roots = Set{String}()
    for eq in xeqs
        if _d_target(eq.lhs) !== nothing
            _selection_reads(eq.rhs, roots)
        elseif eq.lhs isa VarExpr
            push!(get!(() -> ASTExpr[], defs, (eq.lhs::VarExpr).name), eq.rhs)
        else
            _selection_reads(eq.lhs, roots)
            _selection_reads(eq.rhs, roots)
        end
    end
    set_deps = _index_set_dependencies(flat, defs)
    reached = Set{String}()
    function reach!(todo)
        while !isempty(todo)
            n = pop!(todo)
            n in reached && continue
            push!(reached, n)
            for r in get(set_deps, n, String[])
                r in reached || push!(todo, r)
            end
            for d in get(defs, n, ASTExpr[])
                for r in _selection_reads(d)
                    r in reached || push!(todo, r)
                end
            end
        end
        return reached
    end
    reach!(collect(roots))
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
        for eq in ic_eqs
            _selection_reads(eq.lhs, ic_reads)
            _selection_reads(eq.rhs, ic_reads)
        end
        reach!(collect(setdiff(ic_reads, reached)))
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

# The faq initialization equations whose target the selection kept.
function _select_init(init::Vector{Equation}, live_states)
    out = Equation[]
    for eq in init
        refs = _referenced_var_names(eq.lhs)
        any(r -> r in live_states, refs) && push!(out, eq)
    end
    return out
end
