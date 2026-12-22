# Equation-unknown balance and the left-hand-side names it counts.

# ============================================================================
# Helper Functions for Structural Validation
# ============================================================================

"""
    model_subsystems(model::Model)

Iterator over the `(name, subsystem)` pairs of `model.subsystems` whose value
is itself a `Model`. Model subsystems may also hold an unresolved `SubsystemRef`,
which carries no model semantics for the model-specific validators — this helper
skips it once, instead of every recursion site repeating the
`subsys isa Model || continue` boilerplate.
"""
model_subsystems(model::Model) =
    (pair for pair in model.subsystems if pair.second isa Model)

"""
    _foreach_component(f, node, path; sorted = false, scope = nothing)

Call `f(component, path, key)` for `node` and for every subsystem below it of
its own kind (a `Model` below a model, a `ReactionSystem` below a reaction
system), parent before children: `path` is the component's JSON pointer, each
subsystem's extending its parent's by `/subsystems/<key>` (escaped), and `key` is its
`subsystems` key (`nothing` for `node`). Siblings come in document order, or
by key with `sorted`. With `scope`, the dotted scoped name of `node`
(`"Atmos"`), `f(component, path, key, scope)` is called instead, each
subsystem's scope extending its parent's by `.<key>`. The one walk of a
component tree the structural checks share.
"""
function _foreach_component(
        f, node::T, path::AbstractString; sorted::Bool = false, key = nothing,
        scope::Union{Nothing, AbstractString} = nothing
    ) where {T <: Union{Model, ReactionSystem}}
    scope === nothing ? f(node, String(path), key) : f(node, String(path), key, String(scope))
    subs = Pair{String, T}[k => v for (k, v) in node.subsystems if v isa T]
    sorted && sort!(subs; by = first)
    for (k, sub) in subs
        _foreach_component(
            f, sub, _pointer(path, "subsystems", k); sorted = sorted, key = k,
            scope = scope === nothing ? nothing : string(scope, ".", k)
        )
    end
    return nothing
end

# The component the dotted `path` segments name below `c`, walking
# `subsystems` one segment at a time through components of `c`'s own kind;
# `nothing` when a segment is missing or names anything else (an unresolved
# mount, a component of the other kind). The one walk of a scoped path.
function _subsystem_at(c::T, path) where {T <: Union{Model, ReactionSystem}}
    for seg in path
        next = get(c.subsystems, String(seg), nothing)
        next isa T || return nothing
        c = next
    end
    return c
end

"""
    _equation_lhs_names(lhs::ASTExpr) -> Set{String}

The names an equation's LHS *solves for*. The LHS is not always a bare variable:
the corpus spells the same "define `u`" in five shapes, and a balance check
must understand all of them or it reports a false `missing_equation`.

Recognised shapes, in the order they nest:

| LHS | solves for |
|---|---|
| `"u"` (bare) | `u` |
| `D(u, t)` | `u` |
| `index(u, i)` / `index(D(u), i)` | `u` (an element assignment defines the array) |
| `aggregate{output_idx: [i], expr: D(index(u,i))}` | `u` (a vectorised ODE) |
| `H*H*SO4 = Ksp` (implicit/algebraic) | every bare variable on the LHS |

`ic(u)` is deliberately NOT a defining equation — an initial condition
constrains `u`'s value at t₀, it does not supply `u`'s dynamics — so it returns
the empty set and cannot satisfy a state variable's balance obligation.

Keep scoped names intact so the balance can distinguish the model's own
qualified variables from variables declared by another component.
"""
function _equation_lhs_names(lhs::ASTExpr)::Set{String}
    names = Set{String}()
    _collect_lhs_names!(names, lhs)
    return names
end

function _collect_lhs_names!(names::Set{String}, e::ASTExpr)
    if e isa VarExpr
        push!(names, e.name)
    elseif e isa OpExpr
        if e.op == "ic"
            # Initial condition: constrains a value, does not define dynamics.
            return names
        elseif e.op in ("D", "index") && !isempty(e.args)
            # Structural wrappers: the solved-for name is the head operand.
            _collect_lhs_names!(names, e.args[1])
        elseif e.op == "faq" && e.expr_body !== nothing
            # Vectorised equation: the body is the real LHS.
            _collect_lhs_names!(names, e.expr_body)
        else
            # Implicit / algebraic LHS (`H*H*SO4 = Ksp`): any bare variable on
            # the LHS is a candidate unknown this equation constrains.
            for a in e.args
                _collect_lhs_names!(names, a)
            end
        end
    end
    return names
end

"""
    validate_model_balance(model::Model, path::String, scope::String) -> Vector{StructuralError}

Validate the equation/unknown balance of the top-level model `model`, whose
key is `scope`, at its pointer `path` (esm-spec §4.9.4, "Where the balance is
checked", layer 1).

The count is over the model's SUBTREE: the unknowns the model and its inline
subsystems declare at every depth, against the non-`ic` equations they hold. A
subsystem is counted with its top-level model rather than on its own, because a
parent may write an equation for a subsystem's unknown (`D(Sub.x) ~ …`) and the
two only balance together. An unresolved mount contributes nothing. The balance
is stated over UNKNOWNS and EQUATIONS, not over a declared `state` type: an
equation counts whichever LHS form it takes — a derivative (`D(u,t)`), a bare
variable (`y ~ f(…)`), or an expression (`H*H*SO4 ~ Ksp`) — because all three
determine the unknowns they name. An `ic` LHS prescribes an initial value
rather than dynamics and does not count.

An ARRAYED unknown (a declared shape, or one an equation writes an element or
a region of) counts as one unknown, and every equation whose LHS writes it — as
a whole, an element or a region — counts as one equation between them (Q-149
ruling): an interior stencil written with one equation per boundary is one
equation's worth. Whether those regions cover it exactly once is checked at
flatten ([`_flat_balance_refusal`](@ref)), where the extents are known.

Reported at the MODEL's pointer under `equation_count_mismatch`, with
`unknowns` the unknowns as paths relative to the model (`x`, `Sub.x`), sorted,
`equations` the count and, when some unknown is the target of no equation,
`missing_equations_for` (sorted). A count that matches while some unknown is
still the target of no equation is reported under the same code: the count
alone cannot say it.

The caller decides which models are checked: a coupled model and an operator
model only balance after composition, which flatten checks.
"""
function validate_model_balance(model::Model, path::String, scope::String)::Vector{StructuralError}
    errors = StructuralError[]
    unknown_list = String[]
    credited = Set{String}()   # the scoped names the LHSs define
    arrayed = Set{String}()    # the scoped names of arrayed unknowns
    # Per counted equation, the scoped name of the variable its LHS writes as a
    # whole, an element or a region, or `nothing` for any other LHS.
    writes = Union{String, Nothing}[]
    _foreach_component(model, path; scope) do m, _, _, s
        rel = s == scope ? "" : s[(ncodeunits(scope) + 2):end]
        heads = _subsystem_keys(m)
        # A bare or subsystem-headed name is below `m`; any other dotted name
        # is a top-level path (esm-spec §4.6).
        scoped(n) = !occursin('.', n) || _reads_local_subsystem(heads, n) ? "$s.$n" : n
        for u in unknowns(m)
            push!(unknown_list, isempty(rel) ? u : "$rel.$u")
            _is_array_shape(m.variables[u].shape) && push!(arrayed, "$s.$u")
        end
        # An initialization equation (one that mentions `ic`, esm-spec §4.9.4,
        # §11.4.3) holds at t0 only: it has its own balance and does not count.
        for eq in m.equations
            _is_initialization_equation(eq) && continue
            for n in _equation_lhs_names(eq.lhs)
                push!(credited, scoped(n))
            end
            role, name = _lhs_role(eq.lhs)
            target = role in (:derivative, :definition) ? scoped(name) : nothing
            # Written element by element, the unknown is arrayed whatever its
            # declaration says.
            target !== nothing && _lhs_writes_part(eq.lhs) && push!(arrayed, target)
            push!(writes, target)
        end
    end
    # An arrayed unknown's equations (whole-variable, element, region) count as
    # one between them (Q-149); whether they cover it is flatten's check.
    n_eqs = count(w -> w === nothing || !(w in arrayed), writes) +
        length(Set(w for w in writes if w !== nothing && w in arrayed))
    sort!(unknown_list)
    missing_for = String[u for u in unknown_list if !("$scope.$u" in credited)]
    n_unknowns = length(unknown_list)
    details = Dict{String, Any}("unknowns" => unknown_list, "equations" => n_eqs)
    isempty(missing_for) || (details["missing_equations_for"] = missing_for)
    if n_unknowns != n_eqs
        _report!(
            errors, ERROR_CODES.EQUATION_COUNT_MISMATCH, path,
            "Number of equations ($n_eqs) does not match number of unknowns ($n_unknowns)",
            details
        )
    elseif !isempty(missing_for)
        # Square by COUNT but not by assignment: some unknown has nothing
        # crediting it while some equation credits a name the model does not
        # declare.
        _report!(
            errors, ERROR_CODES.EQUATION_COUNT_MISMATCH, path,
            "Model declares unknown '$(first(missing_for))' but has no defining " *
                "equation for it",
            details
        )
    end
    return errors
end

# Whether `model` or one of its inline subsystems is an operator model
# (esm-spec §6.4): one whose equations mention the `_var` placeholder.
function _is_operator_model(model::Model)
    found = false
    _foreach_component(model, "") do m, _, _
        found = found || any(
            eq -> PLACEHOLDER_VAR in free_variables(eq.lhs) || PLACEHOLDER_VAR in free_variables(eq.rhs),
            m.equations
        )
    end
    return found
end

"""
    _validate_ic_overdetermination(model, path, sizes) -> Vector{StructuralError}

esm-spec §11.4.3 "What `validate` reports": the over-determination one model's
initialization equations show by themselves, before any supplied value. Its
equations that are not explicit initial conditions ([`_ic_role`](@ref), with no
name read as an observed; the target a plain name) count their scalar equations
([`_ic_equation_count`](@ref) with no variable shapes: a `faq` side with output
indices one per cell, anything else one); the starting values they mention
count all their cells, unless the model's explicit initial conditions set every
one of them. More equations than cells is reported as `ic_system_unbalanced`.
No finding when an extent cannot be read (an index set without a size, a scoped
name, `ic(D(x))`). Everything else in the balance is the build's.
"""
function _validate_ic_overdetermination(
        model::Model, path::String, sizes::AbstractDict
    )::Vector{StructuralError}
    errors = StructuralError[]
    sys = Equation[]
    covered = Dict{String, Any}()   # explicit target => nothing (all) or its cells
    for eq in model.equations
        r = _ic_role(eq)
        r.kind === :dynamics && continue
        if r.kind === :explicit && !occursin('.', r.target)
            cells = _ic_cover_cells(r.oriented.rhs, sizes)
            prev = get(covered, r.target, missing)
            covered[r.target] = (cells === nothing || prev === nothing) ? nothing :
                union(prev === missing ? Set{Vector{Int}}() : prev, cells)
        else
            push!(sys, eq)
        end
    end
    isempty(sys) && return errors
    n_eqs = 0
    names = String[]
    for eq in sys
        c = _ic_equation_count(eq, sizes, Dict{String, Vector{String}}())
        c === nothing && return errors
        n_eqs += c
        for side in (eq.lhs, eq.rhs), (n, is_d) in _ic_reads(side)
            (is_d || occursin('.', n)) && return errors
            n in names || push!(names, n)
        end
    end
    n_values = 0
    free = String[]
    for n in names
        v = get(model.variables, n, nothing)
        v === nothing && return errors
        cells = 1
        for s in (v.shape === nothing ? () : v.shape)
            sz = get(sizes, String(s), nothing)
            sz === nothing && return errors
            cells *= sz
        end
        c = get(covered, n, missing)
        (c === nothing || (c !== missing && length(c) >= cells)) && continue
        n_values += cells
        push!(free, n)
    end
    n_eqs > n_values || return errors
    _report!(
        errors, ERROR_CODES.IC_SYSTEM_UNBALANCED, path,
        "The initialization system is over-determined: the initialization equations " *
            "that are not explicit initial conditions stand for $(n_eqs) scalar " *
            "equation(s), and the starting values they mention that no explicit initial " *
            "condition sets have $(n_values) cell(s) (esm-spec §11.4.3)",
        Dict{String, Any}("equations" => n_eqs, "starting_values" => free)
    )
    return errors
end
