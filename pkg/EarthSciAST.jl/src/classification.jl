# Derived classification of a model's variables — esm-spec §6.3.1.
#
# esm 1.0.0 declares TWO variable types, `unknown` and `parameter`, and nothing
# else. Every finer category a solver needs is DERIVED from the equations and
# from the parameters' `distribution` / `update`, never declared. This file is
# the one place that derivation lives; every site that needs a finer category
# calls into it.
#
# The functions here are the cross-binding contract: all five bindings expose
# the same set, spelled in their own idiom, and
# `tests/conformance/classification/` pins one answer for all of them.

"""
    unknowns(model::Model) -> Vector{String}

Every `unknown` declared by `model`, sorted lexicographically. The union of
[`ode_states`](@ref), [`observed_unknowns`](@ref) and
[`algebraic_unknowns`](@ref), which partition it.

This is the canonical cross-binding name (API_SPEC.md §8 item 6): TypeScript
spells it `unknowns` and Python `unknowns`. [`unknown_names`](@ref) is a
Julia-only alias, kept exported because the
bare name collides badly in Julia's flat namespace — `ModelingToolkit.unknowns`
is the obvious clash, and a consumer doing `using EarthSciAST, ModelingToolkit`
needs a spelling that cannot be ambiguous.
"""
unknowns(model::Model)::Vector{String} =
    sort!(String[n for (n, v) in model.variables if v.type == UnknownVariable])

"""
    parameters(model::Model) -> Vector{String}

Every `parameter` declared by `model`, sorted lexicographically. The union of
[`brownian_parameters`](@ref), [`discrete_parameters`](@ref),
[`sampled_parameters`](@ref) and [`constant_parameters`](@ref), which partition
it.

The canonical cross-binding name; see [`unknowns`](@ref) for why the
[`parameter_names`](@ref) alias stays exported alongside it.
"""
parameters(model::Model)::Vector{String} =
    sort!(String[n for (n, v) in model.variables if v.type == ParameterVariable])

"""
    unknown_names(model::Model) -> Vector{String}

Deprecated alias of [`unknowns`](@ref) (API_SPEC.md §8 item 6). Kept exported —
not merely for one minor — because the bare canonical name collides in Julia's
flat namespace; both spellings are in the surface manifest.
"""
unknown_names(model::Model)::Vector{String} = unknowns(model)

"""
    parameter_names(model::Model) -> Vector{String}

Deprecated alias of [`parameters`](@ref) (API_SPEC.md §8 item 6). Kept exported
for the same namespace reason as [`unknown_names`](@ref).
"""
parameter_names(model::Model)::Vector{String} = parameters(model)

# ── Equation-LHS shapes ─────────────────────────────────────────────────────
#
# An equation says what it defines through the SHAPE of its left-hand side, and
# the corpus spells "define u" in several nested shapes. `_lhs_role` reduces
# them to three answers:
#
# | LHS | role |
# |---|---|
# | `D(u, t)`, `D(u[i])`, `faq{expr: D(index(u,i))}` | `(:derivative, "u")` |
# | `"y"`, `index(y,i)`, `faq{expr: index(y,i)}` | `(:definition, "y")` |
# | `ic(u)` | `(:none, "")` — an initial condition defines no dynamics |
# | `H*H*SO4`, `D(D(phi, x), x)`, anything else | `(:implicit, "")` |

"""Strip the array-addressing wrappers (`index` / `faq`) and the
vectorising `faq` from an LHS, returning the node they address."""
function _lhs_unwrap(e::ASTExpr)::ASTExpr
    while e isa OpExpr
        if e.op == "faq" && e.expr_body !== nothing
            e = e.expr_body
        elseif e.op == "index" && !isempty(e.args)
            e = e.args[1]
        else
            return e
        end
    end
    return e
end

"""True iff `e` is a STRUCTURAL time derivative — a `D` whose `wrt` is `"t"` or
absent (esm-spec §4.2: an absent `wrt` means `t`)."""
_is_time_derivative(e::ASTExpr)::Bool =
    e isa OpExpr && e.op == "D" && (e.wrt === nothing || e.wrt == "t")

"""True iff `e` is a SPATIAL derivative — a `partial` call (esm-spec §4.2), or a
`D` built in code whose `wrt` is present and is not `"t"` (a loaded document
reads such a `D` as `partial`)."""
_is_spatial_derivative(e::ASTExpr)::Bool =
    e isa OpExpr && (e.op == "partial" || e.op == "D") && e.wrt !== nothing && e.wrt != "t"

"""
    _LhsShape

What an equation's left-hand side says it defines, read once by
[`_lhs_shape`](@ref):

- `role`: `:derivative`, `:definition`, `:none` (an `ic` LHS) or `:implicit`
  (see the table above);
- `name`: the variable defined or differentiated (`""` for `:none` and
  `:implicit`); a dotted name is kept, since in a flattened system every name
  is dotted;
- `bare`: the LHS is the variable itself (`"y"`);
- `indexed_faq`: the LHS is the indexed-`faq` form `faq{expr: index(V, k…)}`
  (esm-spec §4.3), whose `output_idx` is `frame`.
"""
struct _LhsShape
    role::Symbol
    name::String
    bare::Bool
    indexed_faq::Bool
    frame::Union{Vector{Any}, Nothing}
end

"""
    _lhs_shape(lhs::ASTExpr) -> _LhsShape

The one reading of an equation's left-hand side; see [`_LhsShape`](@ref).
"""
function _lhs_shape(lhs::ASTExpr)::_LhsShape
    lhs isa VarExpr && return _LhsShape(:definition, lhs.name, true, false, nothing)
    head = _lhs_unwrap(lhs)
    if head isa VarExpr
        inner = lhs isa OpExpr && lhs.op == "faq" ? lhs.expr_body : nothing
        indexed_faq = inner isa OpExpr && inner.op == "index" && !isempty(inner.args) &&
            inner.args[1] isa VarExpr
        frame = indexed_faq ? (lhs::OpExpr).output_idx : nothing
        return _LhsShape(:definition, head.name, false, indexed_faq, frame)
    end
    head isa OpExpr || return _LhsShape(:implicit, "", false, false, nothing)
    head.op == "ic" && return _LhsShape(:none, "", false, false, nothing)
    if _is_time_derivative(head) && !isempty(head.args)
        base = _lhs_unwrap(head.args[1])
        base isa VarExpr && return _LhsShape(:derivative, base.name, false, false, nothing)
    end
    return _LhsShape(:implicit, "", false, false, nothing)
end

# Whether the left-hand side `lhs` writes an element (`index`) or a region
# (`faq`) of an arrayed unknown, under a time derivative or not.
function _lhs_writes_part(lhs::ASTExpr)
    e = lhs isa OpExpr && _is_time_derivative(lhs) && !isempty(lhs.args) ? lhs.args[1] : lhs
    return e isa OpExpr && e.op in ("faq", "index")
end

"""
    _lhs_role(lhs::ASTExpr) -> Tuple{Symbol,String}

The role an equation's LHS plays in classification: `(:derivative, base)`,
`(:definition, base)`, `(:none, "")` for an `ic` LHS, or `(:implicit, "")` for
an expression LHS that constrains its operands only implicitly. The `role` and
`name` of [`_lhs_shape`](@ref).
"""
function _lhs_role(lhs::ASTExpr)::Tuple{Symbol, String}
    s = _lhs_shape(lhs)
    return (s.role, s.name)
end

# ── The three unknown sets (they partition) ─────────────────────────────────

"""
    ode_states(model::Model) -> Vector{String}

The unknowns appearing under `D(·, t)` on some equation LHS — the quantities
the solver integrates (esm-spec §6.3.1). Sorted lexicographically.

A derivative LHS may be wrapped: `D(u)`, `D(u[i])`, and a `faq` whose
body is a `D(…)` all credit the base variable.
"""
function ode_states(model::Model)::Vector{String}
    out = Set{String}()
    for eq in model.equations
        role, name = _lhs_role(eq.lhs)
        role === :derivative || continue
        v = get(model.variables, name, nothing)
        v !== nothing && v.type == UnknownVariable && push!(out, name)
    end
    return sort!(collect(out))
end

"""
    is_ode_state(model::Model, name::AbstractString) -> Bool

Membership test for [`ode_states`](@ref).
"""
function is_ode_state(model::Model, name::AbstractString)::Bool
    v = get(model.variables, String(name), nothing)
    (v !== nothing && v.type == UnknownVariable) || return false
    for eq in model.equations
        role, n = _lhs_role(eq.lhs)
        role === :derivative && n == name && return true
    end
    return false
end

"""
    observed_definitions(model::Model) -> Dict{String,ASTExpr}

Each observed unknown mapped to its DEFINING EQUATION's right-hand side, as
[`in_left_hand_frame`](@ref) gives it.

An observed's definition lives in the model's `equations` array, as the
bare-variable-LHS equation whose LHS names it; this is the way to read it.

An unknown that is also an ODE state is excluded (a `D(y)` equation defines
`y`'s dynamics, not `y` itself). Where more than one equation has the same
bare-variable LHS the FIRST wins, matching the reference implementation. An array
defined in pieces (`y[1] ~ a` beside `faq{k in 2..5}(y[k]) ~ b`) has them all as the
`values` of one `makearray`, without the `regions`: what it reads is what any of
them reads.
"""
function observed_definitions(model::Model)::Dict{String, ASTExpr}
    states = Set(ode_states(model))
    defs = Dict{String, ASTExpr}()
    pieces = Dict{String, Vector{ASTExpr}}()
    for eq in model.equations
        role, name = _lhs_role(eq.lhs)
        role === :definition || continue
        name in states && continue
        v = get(model.variables, name, nothing)
        (v !== nothing && v.type == UnknownVariable) || continue
        (haskey(defs, name) && !(haskey(pieces, name) && _lhs_writes_part(eq.lhs))) && continue
        rhs = in_left_hand_frame(eq.lhs, eq.rhs)
        haskey(defs, name) || (defs[name] = rhs)
        _lhs_writes_part(eq.lhs) && push!(get!(Vector{ASTExpr}, pieces, name), rhs)
    end
    for (name, values) in pieces
        length(values) > 1 && (defs[name] = OpExpr("makearray", ASTExpr[]; values))
    end
    return defs
end

"""
    observed_definition(model::Model, name::AbstractString) -> Union{ASTExpr,Nothing}

The defining right-hand side of the observed unknown `name`, or `nothing` when
it is not an observed unknown of `model`. Convenience over
[`observed_definitions`](@ref) for a single lookup.
"""
observed_definition(model::Model, name::AbstractString) =
    get(observed_definitions(model), String(name), nothing)

"""
    observed_unknowns(model::Model) -> Vector{String}

The unknowns defined by a bare-variable LHS (`y ~ f(…)`) — eliminable and
materializable (esm-spec §6.3.1). Sorted lexicographically.
"""
observed_unknowns(model::Model)::Vector{String} =
    sort!(collect(keys(observed_definitions(model))))

"""
    _inlineable_observed_unknowns(model::Model) -> Set{String}

The observed unknowns whose defining LHS is a BARE variable — the strict
`y ~ f(…)` form esm-spec §6.3.1 sanctions for INLINING specifically, which
"does not narrow the partition".

Narrower than [`observed_unknowns`](@ref) on purpose. An ARRAYED definition
(`y[i] ~ f(…)`, or the `aggregate{k}(y[k]) ~ …` shell the corpus writes) is
observed exactly as its scalar counterpart is, but it is not eliminated by
substitution: it materializes into a buffer its consumers index. The difference
between the two sets is therefore the observeds that occupy storage, which is
what esm-libraries-spec §4.7.5 step 4 puts in `state_variables` as well as
`observed_variables`. Mirrors Rust's `Classification::inlined_unknowns`,
Python's `inlined_unknowns` and Go's `inlinedUnknownSet`.
"""
function _inlineable_observed_unknowns(model::Model)::Set{String}
    states = Set(ode_states(model))
    out = Set{String}()
    for eq in model.equations
        eq.lhs isa VarExpr || continue
        name = eq.lhs.name
        name in states && continue
        v = get(model.variables, name, nothing)
        (v !== nothing && v.type == UnknownVariable) || continue
        push!(out, name)
    end
    return out
end

"""
    _DottedTargets(models)

The unknowns `models` and their subsystems target by a dotted name, each by its
full scoped name (esm-spec §4.6): `M.c` for `M.c ~ …` inside `M`, and `P.S.c` for
`S.c ~ …` inside its parent `P`. The per-model classification reads a model's own
names, so it does not see these. `bare` holds those a bare left-hand side names
([`_inlineable_observed_unknowns`](@ref)), `defined` those a left-hand side of
either form defines, and `differentiated` those under a time derivative.
"""
struct _DottedTargets
    bare::Set{String}
    defined::Set{String}
    differentiated::Set{String}
end
_DottedTargets() = _DottedTargets(Set{String}(), Set{String}(), Set{String}())

function _DottedTargets(models::AbstractDict{String, Model})
    out = _DottedTargets()
    for (name, model) in models
        _visit_dotted!(out, name, model)
    end
    return out
end

function _visit_dotted!(out::_DottedTargets, path::AbstractString, model::Model)
    for eq in model.equations
        role, name = _lhs_role(eq.lhs)
        '.' in name || continue
        # A subsystem's name is read here, any other from the top level.
        haskey(model.subsystems, first(split(name, '.'; limit = 2))) && (name = "$(path).$(name)")
        if role === :derivative
            push!(out.differentiated, name)
        elseif role === :definition
            push!(out.defined, name)
            eq.lhs isa VarExpr && push!(out.bare, name)
        end
    end
    for (name, sub) in model.subsystems
        sub isa Model && _visit_dotted!(out, "$(path).$(name)", sub)
    end
    return
end

"""
    algebraic_unknowns(model::Model) -> Vector{String}

The unknowns constrained only implicitly (`H*H*SO4 ~ Ksp`) — those an equation
never names as a derivative target or a bare-variable LHS (esm-spec §6.3.1).
Sorted lexicographically.

Defined as the complement so that [`ode_states`](@ref),
[`observed_unknowns`](@ref) and `algebraic_unknowns` PARTITION the unknowns by
construction: an unknown with no equation of its own lands here rather than
vanishing (the equation balance, not the classification, is what reports it).
"""
function algebraic_unknowns(model::Model)::Vector{String}
    accounted = Set(ode_states(model))
    union!(accounted, keys(observed_definitions(model)))
    return String[n for n in unknowns(model) if !(n in accounted)]
end

"""
    solver_unknowns(model::Model) -> Vector{String}

The unknowns that occupy a SOLVER SLOT — [`ode_states`](@ref) plus
[`algebraic_unknowns`](@ref), sorted lexicographically. Equivalently, the
unknowns minus the observed ones, which are eliminable.

This is the set every partition, cell-enumeration, and live-state guard in the
tree-walk build wants: an algebraic unknown is solved for exactly like an ODE state (it just has no
time derivative), so treating only `ode_states` as "the states" drops a
declared, array-shaped algebraic unknown out of the partition it belongs to.
It is also the CONTINUOUS half of the cadence leaf-seed table
(CONFORMANCE_SPEC §5.7.2), which seeds both alike.
"""
function solver_unknowns(model::Model)::Vector{String}
    observed = Set(observed_unknowns(model))
    return String[n for n in unknowns(model) if !(n in observed)]
end

# ── The four parameter sets (they partition) ────────────────────────────────

"""
    _update_rules(v::ModelVariable) -> Vector{ParameterUpdate}

The variable's update rules, empty when it declares none. `update` is stored as
a vector whatever its wire spelling, so a single rule and an ordered array read
the same here.
"""
_update_rules(v::ModelVariable)::Vector{ParameterUpdate} =
    v.update === nothing ? ParameterUpdate[] : v.update

"""True iff any of the parameter's update rules is a `wiener` process. The
schema forbids `wiener` inside an array, so in practice an array update is
never Brownian — but the test reads through the vector rather than assuming
it, so a schema relaxation cannot silently change the answer."""
_is_wiener(v::ModelVariable)::Bool = any(r -> r.kind == "wiener", _update_rules(v))

"""
    brownian_parameters(model::Model) -> Vector{String}

Parameters whose `update.kind` is `"wiener"` — the SDE noise sources
(esm-spec §6.3.1). Sorted lexicographically. Their presence is what makes
[`system_kind`](@ref) `"sde"`.
"""
brownian_parameters(model::Model)::Vector{String} =
    sort!(
    String[
        n for (n, v) in model.variables
            if v.type == ParameterVariable && _is_wiener(v)
    ]
)

"""
    discrete_parameters(model::Model) -> Vector{String}

Parameters carrying any update OTHER than `wiener` — piecewise-constant between
refreshes (esm-spec §6.3.1). Sorted lexicographically. These are the sole seed
of the DISCRETE cadence class (CONFORMANCE_SPEC §5.7.2).
"""
discrete_parameters(model::Model)::Vector{String} =
    sort!(
    String[
        n for (n, v) in model.variables
            if v.type == ParameterVariable && !isempty(_update_rules(v)) &&
            !_is_wiener(v)
    ]
)

"""
    sampled_parameters(model::Model) -> Vector{String}

Parameters with a `distribution` and no `update` — drawn ONCE at setup
(uncertainty quantification, ensembles). Sorted lexicographically.
"""
sampled_parameters(model::Model)::Vector{String} =
    sort!(
    String[
        n for (n, v) in model.variables
            if v.type == ParameterVariable && v.distribution !== nothing &&
            isempty(_update_rules(v))
    ]
)

"""
    constant_parameters(model::Model) -> Vector{String}

Parameters with neither a `distribution` nor an `update` — plain constants.
Sorted lexicographically.
"""
constant_parameters(model::Model)::Vector{String} =
    sort!(
    String[
        n for (n, v) in model.variables
            if v.type == ParameterVariable && v.distribution === nothing &&
            isempty(_update_rules(v))
    ]
)

# ── System kind ─────────────────────────────────────────────────────────────

_equation_has(pred, eq::Equation)::Bool =
    _any_subexpr(pred, eq.lhs) || _any_subexpr(pred, eq.rhs)

"""
    has_spatial_derivative(model::Model) -> Bool

True iff some equation of `model` contains a spatial derivative anywhere in its
LHS or RHS — a `D` whose `wrt` is present and is not `"t"` (esm-spec §6.3.1).
"""
has_spatial_derivative(model::Model)::Bool =
    any(eq -> _equation_has(_is_spatial_derivative, eq), model.equations)

"""
    has_time_derivative(model::Model) -> Bool

True iff some equation of `model` contains a structural time derivative
(`D` with `wrt` `"t"` or absent) anywhere in its LHS or RHS.
"""
has_time_derivative(model::Model)::Bool =
    any(eq -> _equation_has(_is_time_derivative, eq), model.equations)

"""
    system_kind(model::Model) -> String

Derive what the `system_kind` field declares (esm-spec §6.3.1). Three
conditions tested **in this order**, first match winning:

| # | Condition | Result |
|---|---|---|
| 1 | any parameter in [`brownian_parameters`](@ref) | `"sde"` |
| 2 | no time-derivative equation at all | `"nonlinear"` |
| 3 | otherwise | `"ode"` |

There is no `"pde"` kind (removed at esm 2.4.0): a spatial derivative does not
change the derived kind.

The rule is stated over the EQUATIONS and not over a `domain` block: `domain`
says nothing about space, so a domain-based test is not implementable.

A binding uses this derivation when the `system_kind` field is absent — see
[`effective_system_kind`](@ref), which composes it with
[`declared_system_kind`](@ref) — and reports `system_kind_mismatch` when a
present field contradicts it.
"""
function system_kind(model::Model)::String
    isempty(brownian_parameters(model)) || return "sde"
    has_time_derivative(model) || return "nonlinear"
    return "ode"
end

"""
    declared_system_kind(model::Model) -> Union{String,Nothing}

The `system_kind` the model DECLARES, verbatim, or `nothing` when the field is
absent. A declared `"pde"` (deprecated at esm 2.4.0 and ignored, with the
load-time warning `deprecated_system_kind`) counts as absent, so it is
`nothing` too. No derivation happens here: this is the raw field read, the question
`validate` asks when it needs to know whether the author committed to a kind at
all.

Contrast [`system_kind`](@ref), which ignores the field and derives the kind
from the equations and parameters, and [`effective_system_kind`](@ref), which
composes the two.
"""
declared_system_kind(model::Model)::Union{String, Nothing} =
    model.system_kind == "pde" ? nothing : model.system_kind

"""
    effective_system_kind(model::Model) -> String

[`declared_system_kind`](@ref) when the model declares one, otherwise the
derived [`system_kind`](@ref). This is the question a caller choosing a solver
actually asks — the declaration wins, because an author who wrote it down meant
it, and `validate` separately reports a `system_kind_mismatch` when the two
disagree (API_SPEC.md §8 item 11).
"""
function effective_system_kind(model::Model)::String
    declared = declared_system_kind(model)
    return declared === nothing ? system_kind(model) : declared
end

# ── Partition assertions (§6.3.1: "these sets PARTITION") ───────────────────

"""
    assert_classification_partitions(model::Model)

Check that the three unknown sets and the four parameter sets each partition
their side of the model's variables, throwing `ArgumentError` otherwise. The
spec states the partition property normatively, so it is asserted rather than
assumed; the conformance runner and `test/classification_test.jl` call it on
every fixture.
"""
function assert_classification_partitions(model::Model)
    us = ode_states(model)
    uo = observed_unknowns(model)
    ua = algebraic_unknowns(model)
    all_u = unknowns(model)
    covered = vcat(us, uo, ua)
    length(covered) == length(unique(covered)) ||
        throw(ArgumentError("unknown sets overlap: $(sort!(covered))"))
    sort(covered) == all_u ||
        throw(
        ArgumentError(
            "unknown sets do not cover the unknowns: " *
                "$(sort!(covered)) vs $(all_u)"
        )
    )

    pb = brownian_parameters(model)
    pd = discrete_parameters(model)
    ps = sampled_parameters(model)
    pc = constant_parameters(model)
    all_p = parameters(model)
    pcov = vcat(pb, pd, ps, pc)
    length(pcov) == length(unique(pcov)) ||
        throw(ArgumentError("parameter sets overlap: $(sort!(pcov))"))
    sort(pcov) == all_p ||
        throw(
        ArgumentError(
            "parameter sets do not cover the parameters: " *
                "$(sort!(pcov)) vs $(all_p)"
        )
    )
    return nothing
end
