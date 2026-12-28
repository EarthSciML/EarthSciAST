"""
Coupled System Flattening for ESM Format.

Implements spec §4.7.5 (flattening algorithm) and §4.7.6 (dimension promotion).

`flatten(::EsmFile)` produces a `FlattenedSystem`: a single flat equation system
with dot-namespaced variables and real ASTExpr-tree equations. Reactions are lowered
to ODEs via `lower_reactions_to_equations`; coupling rules merge RHS terms;
`variable_map` substitutes parameters; `operator_apply`/`callback` are recorded
opaquely in metadata.

This file holds the `FlattenedSystem` type, the `flatten` orchestrator and its
stages over `FlattenState`, the right-hand-side time-derivative resolution,
angle normalization and the document exporter `flattened_to_esm`. The other
pieces of the pipeline:
- `reactions.jl` — reaction → ODE lowering (`lower_reactions_to_equations`);
- `flatten_errors.jl` — the exported §4.7.5/§4.7.6 error taxonomy;
- `expr_axes.jl` — the one inference of an expression's index sets;
- `namespacing.jl` — dot-namespacing + per-system collection (steps 1+2);
- `coupling_apply.jl` — preflight checks + coupling-rule application (step 3);
- `term_provenance.jl` — per-term provenance and the equation record `_FlatEq`;
- `cell_read.jl` — reading an array expression at one cell, shared by the lifts;
- `pointwise_lift.jl` — the §10.5 pointwise spatial lift (step 3b);
- `shape_promotion.jl`, `elementwise_lift.jl` — shape promotion and the
  elementwise template lift;
- `array_shape_inference.jl` — numeric extents for ModelingToolkit
  (`infer_array_shapes`).
"""

using OrderedCollections: OrderedDict

# ========================================
# Types
# ========================================

"""
    FlattenMetadata

Provenance metadata for a flattened system.

Fields:
- `source_systems::Vector{String}`: names of the component systems that were
  flattened, in document order (models, then reaction systems).
- `coupling_rules_applied::Vector{String}`: human-readable summary of each
  coupling entry applied.
- `dimension_promotions_applied::Vector{NamedTuple}`: always empty; no flatten
  pass records into it.
- `opaque_coupling_refs::Vector{String}`: opaque runtime references recorded
  for `operator_apply` and `callback` couplings.
- `merged_variable_renames::OrderedDict{String,String}`: every state spelling an
  `operator_compose` renaming match DELETED, mapped onto the survivor it was
  folded into. The flattener's own retarget reaches equation ASTs;
  this is the map a CONSUMER that addresses a state by name needs — a
  `parameter_overrides` / `initial_conditions` key, an output selection — to
  resolve a spelling the merge moved out from under it. Empty for a document
  with no renaming merge, which is the overwhelming majority.
- `reserved_liftings::Vector{NTuple{3,String}}`: every `variable_map` whose
  `lifting` esm-spec §10.5 reserves (`mean`, `integral`), as
  `(from, to, lifting)` in coupling order after `coupling_import` expansion.
  Flatten leaves such an edge's source unreduced, so a build refuses the system
  (`_refuse_reserved_liftings`), from a flattened system as from a document.
- `placeholder_instances::OrderedDict{String,Vector{String}}`: each intermediate
  of an operator model that depends on `_var`, by its authored name, with its
  instances in the order of the matched states (esm-spec §6.4). One with a
  single instance is also in `merged_variable_renames`: there the authored name
  names the instance.
"""
struct FlattenMetadata
    source_systems::Vector{String}
    coupling_rules_applied::Vector{String}
    dimension_promotions_applied::Vector{NamedTuple}
    opaque_coupling_refs::Vector{String}
    merged_variable_renames::OrderedDict{String, String}
    reserved_liftings::Vector{NTuple{3, String}}
    placeholder_instances::OrderedDict{String, Vector{String}}
end

FlattenMetadata(
    source_systems::Vector{String} = String[],
    coupling_rules_applied::Vector{String} = String[];
    dimension_promotions_applied::Vector{<:NamedTuple} = NamedTuple[],
    opaque_coupling_refs::Vector{String} = String[],
    merged_variable_renames::AbstractDict = OrderedDict{String, String}(),
    reserved_liftings::AbstractVector = NTuple{3, String}[],
    placeholder_instances::AbstractDict = OrderedDict{String, Vector{String}}()
) =
    FlattenMetadata(
    source_systems, coupling_rules_applied,
    NamedTuple[dp for dp in dimension_promotions_applied],
    opaque_coupling_refs,
    OrderedDict{String, String}(merged_variable_renames),
    NTuple{3, String}[r for r in reserved_liftings],
    OrderedDict{String, Vector{String}}(placeholder_instances)
)

"""
    LoaderField

A data-fed PARAMETER lowered to a flattened array input (esm-spec §8.5), and one
entry of [`FlattenedSystem`](@ref)'s `loader_fields`.

A data source is NOT a component: there is no loader subsystem and
no coupling edge. A model consumes a source by declaring a parameter whose
`update` is `{kind: "data", source: <key>, from: {file_variable: ...}}` — the
parameter IS the loaded field and it owns the units. Flatten records one
descriptor per such parameter so a runner can execute the source at its cadence
and bind the resulting array into the RHS as a read-only input, keyed by the
parameter's namespaced name. A data-fed parameter carries no defining equation:
its value is injected, not computed.

Fields:
- `name`: the namespaced parameter symbol (`"Advection.u_wind"`).
- `owner`: the owning component's namespaced prefix (`"Advection"`).
- `subkey`: the `data_sources` key the parameter's `update` names.
- `var`: the source-file variable the binding names (`from.file_variable`).
- `cadence`: `"discrete"` when the source declares a `temporal` block (refreshed
  in a discrete solver callback at its cadence), `"const"` otherwise (read once
  before integration) — the source-seeded refinement of CONFORMANCE_SPEC §5.7.2.
- `unit_conversion`: the binding's declared `unit_conversion` (§8.5), `nothing`
  when the document declares none.
- `records_per_sample`: the number of records the parameter receives per query
  time (esm-spec §8.5.1), 1 or 2: 2 when its record shape (its declared
  `shape`, else its `param_to_var` targets' declared shapes) begins with a
  record axis (an `interval` index set with `"records": true`), else 1. With 2
  the field holds the record at or before the query time and its successor,
  stacked along that first axis. The (deprecated) written
  `records_per_sample` must agree with it and is never read here.
"""
struct LoaderField
    name::String
    owner::String
    subkey::String
    var::String
    cadence::String
    unit_conversion::Union{Float64, ASTExpr, Nothing}
    records_per_sample::Int

    LoaderField(
        name::AbstractString, owner::AbstractString,
        subkey::AbstractString, var::AbstractString,
        cadence::AbstractString; unit_conversion = nothing,
        records_per_sample::Integer = 1
    ) =
        new(
        String(name), String(owner), String(subkey), String(var),
        String(cadence), unit_conversion, Int(records_per_sample)
    )
end

"""
    FlattenedSystem

A coupled ESM file flattened into a single symbolic representation.

All variables, parameters, and species are dot-namespaced (e.g.
`"SimpleOzone.O3"`, `"Atmosphere.Chemistry.NO2"`). Equations are real
`Equation` objects whose ASTExpr trees reference namespaced names via `VarExpr`.
This is the canonical intermediate form consumed by the build, the
ModelingToolkit `System` constructor (in the Julia extension) and by cross-language code generators.

Fields:
- `independent_variables::Vector{Symbol}`: `[:t]` for pure-ODE systems, or
  `[:t, :x, :y, ...]` when spatial operators are present.
- `state_variables::OrderedDict{String, ModelVariable}`: the SOLVED-FOR VECTOR —
  namespaced state variables and species (from lowered reactions), PLUS
  `algebraic_variables`, PLUS any arrayed observed that materializes into a
  buffer (esm-libraries-spec §4.7.5 step 4).
- `parameters::OrderedDict{String, ModelVariable}`: namespaced parameters,
  minus any promoted to variables by `variable_map`.
- `observed_variables::OrderedDict{String, ModelVariable}`: the namespaced
  unknowns an equation DEFINES, at either LHS spelling (esm-spec §6.3.1). NOT
  disjoint from `state_variables`: a scalar observed is eliminated by
  substitution and is in this map alone, while an arrayed one materializes into
  a buffer and is in both.
- `equations::Vector{Equation}`: all equations after reaction lowering and
  coupling, with variable references rewritten to namespaced form.
- `continuous_events::Vector{ContinuousEvent}`: collected from every source
  model with references rewritten.
- `discrete_events::Vector{DiscreteEvent}`: ditto.
- `domain::Union{Domain, Nothing}`: the target domain after any dimension
  promotion (§4.7.6), or `nothing` for purely 0D systems.
- `metadata::FlattenMetadata`: provenance.
- `index_sets::OrderedDict{String, IndexSet}`: the merged index-set registry,
  collected from every source model and namespaced per component
  (`<prefix>.<setname>`) so sibling components' sets do not collide. Empty when
  no source model declares any.
- `template_registry::OrderedDict{String, Any}`: the merged expression-template
  registry (esm-spec §9.6.4 rule 7 / §10.7).
- `algebraic_variables::OrderedDict{String, ModelVariable}`: unknowns constrained
  only by an expression-LHS equation (esm-spec §6.3.1). A **subset** of
  `state_variables`, not a sibling bucket — a DAE solves for them, so they occupy
  a slot of the `u` vector.
- `brownian_parameters::OrderedDict{String, ModelVariable}`: `update.kind ==
  "wiener"`. A **subset** of `parameters`; §6.3.1's `system_kind` derivation
  reads it to report `"sde"`.
- `discrete_parameters::OrderedDict{String, ModelVariable}`: any other `update`.
  A **subset** of `parameters`.
- `field_ics::Vector{Pair{String, ASTExpr}}`: the explicit initial conditions
  `ic(u) ~ e`, `e` mentioning no `ic` (esm-spec §11.4.1, §11.4.3), REMOVED
  from `equations`.
- `loader_fields::Vector{LoaderField}`: provider-served loaded fields the system
  consumes (esm-spec §8.5).
- `lifted_shapes::OrderedDict{String, Vector{Int}}`: post-lift grid extents for
  arrayed states (§10.5).
- `equation_contributions::Vector{Vector{Contribution}}`: per-term provenance
  (esm-libraries-spec §4.7.5), parallel to `equations`. Entry `i` lists the
  [`Contribution`](@ref)s whose left-fold sum is equation `i`'s right-hand side
  (its `faq` body when the pointwise lift wrapped it), each with the
  [`TermOrigin`](@ref)s that authored it. Read it with
  [`equation_contributions`](@ref).
- `initialization_equations::Vector{Equation}`: every initialization equation
  (esm-spec §11.4.3: one that mentions `ic`) that is not an explicit initial
  condition, in document order, named as `equations` are, and REMOVED from
  `equations` as `field_ics` entries are (esm 2.5.0). `field_ics` holds the
  explicit initial conditions.

The three subset maps are views: the struct stores their member names and
`flat.algebraic_variables` (and the other two) is read off the parent map, so a
subset always holds the parent's current `ModelVariable`s, in the parent's order.

Build one with the keyword constructor `FlattenedSystem(; kwargs...)` (every
field a keyword, each defaulting to empty; a subset map may be given as a map or
as a list of names) or copy one with changes, `FlattenedSystem(flat; kwargs...)`.

ORDERING (esm-libraries-spec §4.7.5 step 4, normative): every ordered map and
list above is in DOCUMENT ORDER — components in the order the file declares them,
variables in the order their component declares them, coupling-merged entries
keeping the position of their first occurrence. A parameter vector is
positional, so the order is observable. It is inherited from the parser:
`EsmFile.models` / `.reaction_systems` / `.index_sets` and `Model.variables` /
`.subsystems` are `OrderedDict`s in document order.
"""
struct FlattenedSystem
    independent_variables::Vector{Symbol}
    state_variables::OrderedDict{String, ModelVariable}
    parameters::OrderedDict{String, ModelVariable}
    observed_variables::OrderedDict{String, ModelVariable}
    equations::Vector{Equation}
    continuous_events::Vector{ContinuousEvent}
    discrete_events::Vector{DiscreteEvent}
    domain::Union{Domain, Nothing}
    metadata::FlattenMetadata
    index_sets::OrderedDict{String, IndexSet}
    # esm-spec §9.6.4 rule 7 / §10.7 / esm-libraries-spec §4.7.5 step 4: the
    # merged template registry, against which surviving
    # `apply_expression_template` references resolve. Empty when none survived.
    template_registry::OrderedDict{String, Any}
    # The members of the three §6.3.1 subset maps (esm-libraries-spec §4.7.5
    # step 4): `algebraic_variables` ⊆ `state_variables` ∪ `observed_variables`,
    # `brownian_parameters` and `discrete_parameters` ⊆ `parameters`. A subset
    # never removes its members from its parent (esm-spec §6.3.1 partitions the
    # parameters, so the parameter vector's length does not depend on whether
    # the model is stochastic). Read through `getproperty` below.
    algebraic_names::Vector{String}
    brownian_names::Vector{String}
    discrete_names::Vector{String}
    # Deferred `ic` equations (esm-spec §11.4.1) as ordered `state => rhs` pairs,
    # removed from `equations` (§4.7.5 step 4).
    field_ics::Vector{Pair{String, ASTExpr}}
    # One per data-fed parameter (`update.kind == "data"`, esm-spec §8.5).
    loader_fields::Vector{LoaderField}
    # The §10.5 pointwise lift's per-dimension cell extents, by lifted state.
    lifted_shapes::OrderedDict{String, Vector{Int}}
    # Per-term provenance, parallel to `equations` (see `term_provenance.jl`).
    equation_contributions::Vector{Vector{Contribution}}
    initialization_equations::Vector{Equation}
    # Every component's `guesses` (esm-spec §6.2), by flattened name: the
    # starting points of a solve (esm-spec §11.4.3).
    guesses::OrderedDict{String, Any}

    function FlattenedSystem(
            ivs, sv, p, obs, eqs, cev, dev, dom, meta, isets, treg,
            alg, brw, disc, ics, lfs, lshapes, contribs, ieqs, gs = OrderedDict{String, Any}()
        )
        length(contribs) == length(eqs) || throw(
            ArgumentError(
                "equation_contributions has $(length(contribs)) entries for " *
                    "$(length(eqs)) equations; the two are parallel"
            )
        )
        any(isempty, contribs) && throw(
            ArgumentError(
                "every flattened equation has at least one contribution"
            )
        )
        return new(
            Symbol[iv for iv in ivs], _flat_od(ModelVariable, sv), _flat_od(ModelVariable, p),
            _flat_od(ModelVariable, obs), eqs, cev, dev, dom, meta,
            _flat_od(IndexSet, isets), _flat_od(Any, treg),
            _subset_names(alg), _subset_names(brw), _subset_names(disc),
            Pair{String, ASTExpr}[Pair{String, ASTExpr}(String(k), v) for (k, v) in ics],
            LoaderField[lf for lf in lfs], _flat_od(Vector{Int}, lshapes),
            Vector{Contribution}[Contribution[c for c in cs] for cs in contribs],
            Equation[eq for eq in ieqs],
            OrderedDict{String, Any}(String(k) => v for (k, v) in gs)
        )
    end
end

# The flattened system's independent (time) variable, as its expressions spell it.
_indep_var(flat::FlattenedSystem)::String = _indep_var(flat.domain)

# The ordered maps are `OrderedDict`s, and Julia's implicit conversion from a
# plain `Dict` is refused as order-losing. A hand-built caller may still pass a
# `Dict`, whose iteration order is the only order it has; an ordered map passes
# through untouched.
_flat_od(::Type{V}, d::OrderedDict{String, V}) where {V} = d
_flat_od(::Type{V}, d::AbstractDict) where {V} =
    OrderedDict{String, V}(String(k) => v for (k, v) in d)

# A subset map's member names, from a map (its keys) or a list of names.
_subset_names(d::AbstractDict) = String[String(k) for k in keys(d)]
_subset_names(names) = String[String(n) for n in names]

const _FLAT_SUBSETS = (
    algebraic_variables = (:algebraic_names, (:state_variables, :observed_variables)),
    brownian_parameters = (:brownian_names, (:parameters,)),
    discrete_parameters = (:discrete_names, (:parameters,)),
)

function Base.getproperty(flat::FlattenedSystem, s::Symbol)
    if haskey(_FLAT_SUBSETS, s)
        names_field, parents = _FLAT_SUBSETS[s]
        return _in_document_order(
            Set{String}(getfield(flat, names_field)),
            (getfield(flat, p) for p in parents)...
        )
    end
    return getfield(flat, s)
end

const _FLAT_PROPERTIES = (
    :independent_variables, :state_variables, :parameters, :observed_variables,
    :equations, :continuous_events, :discrete_events, :domain, :metadata,
    :index_sets, :template_registry, :algebraic_variables, :brownian_parameters,
    :discrete_parameters, :field_ics, :loader_fields, :lifted_shapes,
    :equation_contributions, :initialization_equations, :guesses,
)
Base.propertynames(::FlattenedSystem, private::Bool = false) =
    private ? (_FLAT_PROPERTIES..., :algebraic_names, :brownian_names, :discrete_names) :
    _FLAT_PROPERTIES

equation_contributions(flat::FlattenedSystem) = flat.equation_contributions

"""
    FlattenedSystem(; independent_variables = [:t], state_variables, parameters,
                    observed_variables, equations, continuous_events,
                    discrete_events, domain = nothing, metadata, index_sets,
                    template_registry, algebraic_variables, brownian_parameters,
                    discrete_parameters, field_ics, loader_fields, lifted_shapes,
                    equation_contributions = nothing, initialization_equations)

Build a `FlattenedSystem` from keywords, every one defaulting to empty. A subset
map (`algebraic_variables`, `brownian_parameters`, `discrete_parameters`) may be
a map or a list of names; only its names are kept. `equation_contributions`
defaults to one contribution per equation, its whole right-hand side, with no
origins ("author unknown", esm-libraries-spec §4.7.5).
"""
function FlattenedSystem(;
        independent_variables = Symbol[:t],
        state_variables = OrderedDict{String, ModelVariable}(),
        parameters = OrderedDict{String, ModelVariable}(),
        observed_variables = OrderedDict{String, ModelVariable}(),
        equations = Equation[],
        continuous_events = ContinuousEvent[],
        discrete_events = DiscreteEvent[],
        domain = nothing,
        metadata = FlattenMetadata(),
        index_sets = OrderedDict{String, IndexSet}(),
        template_registry = OrderedDict{String, Any}(),
        algebraic_variables = String[],
        brownian_parameters = String[],
        discrete_parameters = String[],
        field_ics = Pair{String, ASTExpr}[],
        loader_fields = LoaderField[],
        lifted_shapes = OrderedDict{String, Vector{Int}}(),
        equation_contributions = nothing,
        initialization_equations = Equation[],
        guesses = OrderedDict{String, Any}()
    )
    contribs = equation_contributions === nothing ?
        _unattributed_contributions(equations, lifted_shapes) : equation_contributions
    return FlattenedSystem(
        independent_variables, state_variables, parameters, observed_variables,
        equations, continuous_events, discrete_events, domain, metadata, index_sets,
        template_registry, algebraic_variables, brownian_parameters,
        discrete_parameters, field_ics, loader_fields, lifted_shapes, contribs,
        initialization_equations, guesses
    )
end

"""
    FlattenedSystem(flat::FlattenedSystem; kwargs...) -> FlattenedSystem

Copy `flat`, replacing only the fields passed as keywords (the keywords of
`FlattenedSystem(; ...)`).

`equation_contributions` is parallel to `equations`, so when `equations` is
replaced alone it resets to one contribution per equation with no origins
(esm-libraries-spec §4.7.5): a stale list must not survive a caller's edit. A
pass that keeps provenance passes both.
"""
function FlattenedSystem(flat::FlattenedSystem; kwargs...)
    for k in keys(kwargs)
        k in _FLAT_PROPERTIES ||
            throw(ArgumentError("FlattenedSystem has no field `$k`"))
    end
    pick(k, default) = haskey(kwargs, k) ? kwargs[k] : default
    equations = pick(:equations, flat.equations)
    contribs = pick(
        :equation_contributions,
        equations === flat.equations ? flat.equation_contributions : nothing
    )
    return FlattenedSystem(;
        independent_variables = pick(:independent_variables, flat.independent_variables),
        state_variables = pick(:state_variables, flat.state_variables),
        parameters = pick(:parameters, flat.parameters),
        observed_variables = pick(:observed_variables, flat.observed_variables),
        equations = equations,
        continuous_events = pick(:continuous_events, flat.continuous_events),
        discrete_events = pick(:discrete_events, flat.discrete_events),
        domain = pick(:domain, flat.domain),
        metadata = pick(:metadata, flat.metadata),
        index_sets = pick(:index_sets, flat.index_sets),
        template_registry = pick(:template_registry, flat.template_registry),
        algebraic_variables = pick(:algebraic_variables, getfield(flat, :algebraic_names)),
        brownian_parameters = pick(:brownian_parameters, getfield(flat, :brownian_names)),
        discrete_parameters = pick(:discrete_parameters, getfield(flat, :discrete_names)),
        field_ics = pick(:field_ics, flat.field_ics),
        loader_fields = pick(:loader_fields, flat.loader_fields),
        lifted_shapes = pick(:lifted_shapes, flat.lifted_shapes),
        equation_contributions = contribs,
        initialization_equations = pick(:initialization_equations, flat.initialization_equations),
        guesses = pick(:guesses, flat.guesses),
    )
end

# ========================================
# Spatial-axis detection (structural, esm-spec §4.2 / §4.9.1(ii) / §11.2)
# ========================================

# Spatial axes are harvested STRUCTURALLY from the `dim`/`wrt` scalar FIELDS
# of any node — never from a hand-maintained op-name list — so a user
# rewrite-target op carrying a `dim` contributes its axis. (A fully shape-derived rederivation over `index_sets`, §11.2, is the
# other admissible structural signal; the by-field `dim`/`wrt` harvest is the
# smaller one and is what §4.9.1(ii) pins for coordinate-name resolution.)

"""
    spatial_dims_in_expr(expr) -> Vector{Symbol}

Collect every spatial-axis name referenced in `expr`, resolved STRUCTURALLY by
field (esm-spec §4.9.1(ii)): the value of a `dim` field on ANY Expression node
(a user rewrite-target op's `dim` names an axis), plus
a spatial `wrt` (a `wrt` naming an axis other than the independent variable) on
a `D` node. No op name is privileged.

Returned in FIRST-ENCOUNTER order, deduplicated: it feeds
`independent_variables`, which §4.7.5 step 4 requires in document order and
which consumers read positionally as the system's axes.
"""
function spatial_dims_in_expr(expr::ASTExpr)::Vector{Symbol}
    dims = Symbol[]
    # Each unique node once: template expansion hangs one subtree under many
    # paths. A `dim` field names a spatial axis whatever op carries it; a `D`
    # names its axis by `wrt`, and `t` is temporal, not spatial.
    foreach_subexpr_once(expr) do x
        x isa OpExpr || return
        if x.dim !== nothing
            d = Symbol(x.dim)
            (d in dims) || push!(dims, d)
        end
        if x.wrt !== nothing && x.wrt != "t"
            d = Symbol(x.wrt)
            (d in dims) || push!(dims, d)
        end
    end
    return dims
end

# ========================================
# Right-hand-side time derivatives (esm-spec §4.2)
# ========================================

"""
    _is_structural_time_derivative(e) -> Bool

True iff `e` is the STRUCTURAL time derivative — a `D` with `wrt == "t"` or no
`wrt` at all (esm-spec §4.2: an absent `wrt` MEANS `t`) — applied to a single
operand. The strict-unary check is the §4.2 arity contract for this tier; a
SPATIAL `D` (a `wrt` naming an axis) is the rewrite-target tier, may carry
trailing auxiliary operands, and is deliberately not matched here.
"""
_is_structural_time_derivative(e::ASTExpr)::Bool =
    e isa OpExpr && e.op == "D" && length(e.args) == 1 &&
    (e.wrt === nothing || e.wrt == "t")

"""
    _rhs_derivative_target(e) -> Union{String,Nothing}

The name a structural `D` differentiates, when `args[1]` is a bare variable
reference; `nothing` otherwise (including for a `D` of a compound expression,
which names no variable and so cannot be looked up).
"""
function _rhs_derivative_target(e::ASTExpr)::Union{String, Nothing}
    _is_structural_time_derivative(e) || return nothing
    a = e.args[1]
    return a isa VarExpr ? (a::VarExpr).name : nothing
end

"""
    _resolve_rhs_time_derivatives!(pool, time_invariant, lifted_shapes;
                                   registry = nothing, map_other_sites = nothing)

Step 3a of [`flatten`]: rewrite every right-hand-side STRUCTURAL time derivative
into the tendency this system already defines for it (esm-spec §4.2;
esm-libraries-spec §4.7.5 step 3a).

`D` on an equation's LEFT-hand side is structural: it makes the equation
differential, and system assembly consumes it. On a RIGHT-hand side,
`D(x, t)` over a STATE is `x`'s own tendency, and `D(y, t)` over an OBSERVED is
the total derivative of `y`'s defining right-hand side, by the same rule one
level down: the one recursive walk [`_dt_deriv`](@ref). It runs here, after
coupling and reaction lowering, so no evaluator meets a right-hand-side `D` and
a sibling model's `D(Chem.O3, t)` resolves to the mechanism's tendency (§7.4).

What the table covers, and nothing else: a STATE (its tendency, with any `D`
inside that tendency resolved in turn, so a chained
`D(lai)/dt ~ sla · D(biomass)/dt` terminates in states; a pointwise-lifted
state's tendency is its lifted `faq`, and one cell `index(x, ℓ…)` of it is that
cell of the `faq`); an OBSERVED (the chain
rule, by substituting its definition and differentiating it); a TIME-INVARIANT
name or a literal (`0`); and `+`, unary and binary `-`, `neg`, n-ary `*` and
binary `/`, distributed by the sum, product and quotient rules. Every other
shape — `^`, a call, a reduction, a nested `D`, a name in no table — and every
cyclic chain resolves to NOTHING and is left exactly as authored, to be refused
with `unlowered_operator`: §4.2 forbids inventing a value there, in particular
`0`. A SPATIAL `D` is untouched (§9.6.8 owns it) and left-hand sides are never
rewritten.

A structural `D` inside the body of a template a reference names, or applied
to a reference, is resolved in the body without expanding anything (esm-spec
§9.6.4 rule 3, "Time derivatives"; flatten_template_dt.jl): a parameter's
derivative becomes a `p_dt` parameter each reference binds, a reference's
derivative a reference to `<name>.ddt`, and the flattened `registry` is
rewritten in place. `map_other_sites(f)` rewrites the expression sites outside
the equation pool, which this step does not resolve, so their references keep
pointing at the unresolved bodies.

The tendency and definition tables are built straight from the equations' LHS
FORMS, never from a classification set: §6.3.1 derives an unknown's role from the
equations.

The resolved expression replaces the `D` node INSIDE the referencing
contribution, which keeps its origins; `x`'s own contributions are not spliced
in (esm-libraries-spec §4.7.5).

Mirrors the Rust `flatten::resolve_rhs_time_derivatives` and the Python
`_resolve_rhs_time_derivatives`.
"""
function _resolve_rhs_time_derivatives!(
        pool::Vector{_FlatEq}, time_invariant::Set{String}, lifted_shapes::AbstractDict;
        registry::Union{Nothing, AbstractDict} = nothing, map_other_sites = nothing
    )
    tendency = Dict{String, ASTExpr}()
    definition = Dict{String, ASTExpr}()
    for fe in pool
        eq = fe.eq
        t = _rhs_derivative_target(eq.lhs)
        t === nothing && (t = _lifted_target(eq, lifted_shapes))
        if t !== nothing
            # A lifted state's tendency is its lifted right-hand side, the `faq`
            # over its index sets (esm-libraries-spec §4.7.5 step 3a).
            tendency[t] = eq.rhs
        elseif eq.lhs isa VarExpr
            # A bare-variable LHS is a DEFINING equation (§6.3.1's observed /
            # algebraic form); its right-hand side is what the chain rule
            # differentiates.
            definition[(eq.lhs::VarExpr).name] = eq.rhs
        end
    end
    (isempty(tendency) && isempty(definition)) && return pool
    # The quantity an equation DEFINES is not available to substitute into its
    # own right-hand side; seeding `active` with it is what makes
    # `D(x)/dt ~ k·D(x, t)` and `y ~ D(y, t)` terminate as unresolved rather
    # than expand forever.
    function own_of(eq)
        own = _rhs_derivative_target(eq.lhs)
        own === nothing && (own = _lifted_target(eq, lifted_shapes))
        (own === nothing && eq.lhs isa VarExpr) && (own = (eq.lhs::VarExpr).name)
        return own
    end
    reg = registry === nothing ? OrderedDict{String, Any}() : registry
    st = _DtState(tendency, definition, time_invariant, lifted_shapes, reg)
    if isempty(reg)
        # No template: only the pool's own `D`s.
        for (i, fe) in enumerate(pool)
            eq = fe.eq
            _has_time_derivative(eq.rhs) || continue
            own = own_of(eq)
            active = own === nothing ? String[] : String[own]
            resolve(e) = _dt_rewrite(st, e, nothing, _DtAcc(), active)
            resolved = _rewrite_flat_eq(resolve, fe, _is_lifted(eq, lifted_shapes))
            resolved === fe ||
                (pool[i] = _FlatEq(Equation(eq.lhs, resolved.eq.rhs), resolved.contribs, fe.owner))
        end
        return pool
    end
    return _resolve_template_time_derivatives!(pool, st, own_of, lifted_shapes, map_other_sites)
end

"""
    _lifted_target(eq, lifted_shapes) -> Union{String,Nothing}

The state a pointwise-lifted equation defines: `x` of its left-hand side
`faq(D(index(x, ℓ…)))`, else `nothing`.
"""
function _lifted_target(eq::Equation, lifted_shapes::AbstractDict)::Union{String, Nothing}
    _is_lifted(eq, lifted_shapes) || return nothing
    d = (eq.lhs::OpExpr).expr_body::OpExpr
    _is_structural_time_derivative(d) || return nothing
    return ((d.args[1]::OpExpr).args[1]::VarExpr).name
end

"""Whether a tendency is a lifted right-hand side: a `faq` with output indices."""
_is_lifted_tendency(e)::Bool =
    e isa OpExpr && e.op == "faq" && e.output_idx !== nothing && !isempty(e.output_idx)

"""
    _has_time_derivative(e) -> Bool

Does `e` carry a structural `D` anywhere?
"""
function _has_time_derivative(e::ASTExpr)::Bool
    e isa OpExpr || return false
    _is_structural_time_derivative(e) && return true
    found = false
    foreach_child(x -> (found |= _has_time_derivative(x)), e)
    return found
end

# ---------------------------------------------------------------------------
# Small folding constructors for the derivative expressions.
#
# Folding is not cosmetic. A parameter and a literal both differentiate to `0`,
# so an unfolded product rule would emit `0*x` shapes throughout and `D(k, t)`
# would be a sum of zeros rather than the literal `0` a downstream classifier
# can read as constant.
# ---------------------------------------------------------------------------

_zero_expr() = NumExpr(0.0)

_is_zero_expr(e::ASTExpr) = (e isa NumExpr && (e::NumExpr).value == 0.0) ||
    (e isa IntExpr && (e::IntExpr).value == 0)

_is_one_expr(e::ASTExpr) = (e isa NumExpr && (e::NumExpr).value == 1.0) ||
    (e isa IntExpr && (e::IntExpr).value == 1)

function _sum_expr(terms::Vector{ASTExpr})::ASTExpr
    kept = ASTExpr[t for t in terms if !_is_zero_expr(t)]
    isempty(kept) && return _zero_expr()
    length(kept) == 1 && return kept[1]
    return OpExpr("+", kept)
end

function _negate_expr(a::ASTExpr)::ASTExpr
    _is_zero_expr(a) && return _zero_expr()
    a isa NumExpr && return NumExpr(-(a::NumExpr).value)
    a isa IntExpr && return IntExpr(-(a::IntExpr).value)
    # Unary `-`, not `neg`: both spell negation, and `-` is the spelling every
    # binding's evaluator has a rule for.
    return OpExpr("-", ASTExpr[a])
end

function _difference_expr(a::ASTExpr, b::ASTExpr)::ASTExpr
    _is_zero_expr(b) && return a
    _is_zero_expr(a) && return _negate_expr(b)
    return OpExpr("-", ASTExpr[a, b])
end

function _product_expr(factors::Vector{ASTExpr})::ASTExpr
    any(_is_zero_expr, factors) && return _zero_expr()
    kept = ASTExpr[f for f in factors if !_is_one_expr(f)]
    isempty(kept) && return NumExpr(1.0)
    length(kept) == 1 && return kept[1]
    return OpExpr("*", kept)
end

function _quotient_expr(a::ASTExpr, b::ASTExpr)::ASTExpr
    _is_zero_expr(a) && return _zero_expr()
    return OpExpr("/", ASTExpr[a, b])
end

# ========================================
# Independent-variable detection
# ========================================

function _compute_independent_variables(equations::Vector{Equation})::Vector{Symbol}
    ivs = Symbol[:t]
    seen = Set{Symbol}([:t])

    for eq in equations
        for expr in (eq.lhs, eq.rhs)
            for sym in spatial_dims_in_expr(expr)
                if !(sym in seen)
                    push!(ivs, sym)
                    push!(seen, sym)
                end
            end
        end
    end

    return ivs
end

# ========================================
# The esm-1.0.0 canonical field set (§4.7.5 step 4)
# ========================================

"""
    _classification_model(states, params, observeds, equations) -> Model

A `Model`-shaped view of the FLATTENED accumulators, so the esm-spec §6.3.1
classification accessors — [`algebraic_unknowns`](@ref),
[`brownian_parameters`](@ref), [`discrete_parameters`](@ref) — can be run over
the flattened form with no second implementation of their rules.

Classification is re-run over the flattened system rather than reused per
component because flattening moves the ground under it: `operator_compose`
merges two RHSs into one equation, `variable_map` deletes a parameter and
promotes a variable in its place, and the §10.5 pointwise lift rewrites a scalar
state ODE into a `faq`. A per-component answer namespaced after the fact
would describe the document, not the system produced from it.
"""
function _classification_model(
        states::OrderedDict{String, ModelVariable},
        params::OrderedDict{String, ModelVariable},
        observeds::OrderedDict{String, ModelVariable},
        equations::Vector{Equation}
    )::Model
    variables = OrderedDict{String, ModelVariable}()
    for m in (states, observeds, params)
        for (name, var) in m
            haskey(variables, name) || (variables[name] = var)
        end
    end
    return Model(variables, equations)
end

"""
    _in_document_order(names, maps...) -> OrderedDict{String, ModelVariable}

Select `names` out of `maps`, keeping each map's own insertion order.

The §6.3.1 accessors return SORTED name vectors — a set-valued answer spelled as
a vector. §4.7.5 step 4 requires DOCUMENT order of every map on the
`FlattenedSystem`, so membership comes from the accessor and POSITION comes from
the already-document-ordered map being filtered. Sorting here instead would be
observable: a parameter vector is positional.
"""
function _in_document_order(
        names::AbstractSet{String},
        maps::OrderedDict{String, ModelVariable}...
    )
    out = OrderedDict{String, ModelVariable}()
    for m in maps
        for (name, var) in m
            (name in names && !haskey(out, name)) && (out[name] = var)
        end
    end
    return out
end

"""
    _extract_field_ics!(pool, init; isobserved, sizes) -> Vector{Pair{String, ASTExpr}}

Classify the initialization equations OUT of `equations` ([`_ic_role`](@ref)):
the explicit initial conditions are returned as ordered `state => rhs` pairs,
every other initialization equation is appended to `init` (esm-spec §11.4.3).
`isobserved` names the observeds (`ic(y)` of one is never explicit); `sizes`
the index-set sizes a `faq` right-hand side's cells are read with, for the
per-cell conflict check; `shape_of` an unknown's declared shape, whose axes the
aggregations of its value are put on ([`_place_initial_value`](@ref)).

§4.7.5 step 4 is normative that these entries are removed: an initial condition
is a datum, not an equation of motion, so leaving it in `equations` makes that
list unusable for building a right-hand side without first filtering it and makes
equation counts incomparable across bindings.

Runs LAST, after the pointwise lift and the independent-variable derivation, so
every intermediate pass still sees the equation list it always did and only the
FINAL, observable `equations` differs.
"""
function _extract_field_ics!(
        pool::Vector{_FlatEq}, init::Vector{Equation} = Equation[];
        isobserved = _no_observed, sizes::AbstractDict = Dict{String, Int}(),
        shape_of = _ -> nothing
    )
    ics = Pair{String, ASTExpr}[]
    remaining = _FlatEq[]
    for fe in pool
        r = _ic_role(fe.eq; isobserved = isobserved)
        if r.kind === :explicit
            # The entry leaves `equations` and its contributions together;
            # `field_ics` carries none.
            value = _place_initial_value(r.oriented.rhs, r.target, shape_of(r.target), sizes)
            push!(ics, r.target => value)
        elseif r.kind === :system
            # Every other initialization equation (esm-spec §11.4.3), `ic(y) ~ e`
            # of an observed `y` included, leaves `equations` for
            # `initialization_equations` (esm-libraries-spec §4.7.5).
            push!(init, _place_solved_form(fe.eq, r, shape_of, sizes))
        else
            push!(remaining, fe)
        end
    end
    # Two explicit initial conditions that set one cell of a state leave
    # nothing to say which one holds (esm-spec §11.4.3), so the document is
    # refused rather than one silently winning; two over disjoint cells (`faq`
    # right-hand sides over `[1, 1]` and `[2, 3]`) are not a conflict.
    covered = Dict{String, Any}()
    duplicated = String[]
    for (target, rhs) in ics
        cells = _ic_cover_cells(rhs, sizes)
        prev = get(covered, target, missing)
        if prev === missing
            covered[target] = cells === nothing ? nothing : Set(cells)
        elseif prev === nothing || cells === nothing || any(in(prev), cells)
            target in duplicated || push!(duplicated, target)
        else
            union!(prev, cells)
        end
    end
    isempty(duplicated) || throw(
        ConflictingDerivativeError(
            duplicated,
            "states have more than one initial condition `ic(x)` setting the same cell " *
                "(two authored ones, or an operator's `ic(_var)` expanded onto an authored one)"
        )
    )
    length(remaining) == length(pool) || append!(empty!(pool), remaining)
    return ics
end

"""
    _loader_fields(file, params, records) -> Vector{LoaderField}

One [`LoaderField`](@ref) per data-fed parameter in `params`, the collected
(namespaced, not yet coupled) parameter table, in its order: a model's
parameters and a reaction system's alike, at any depth (esm-libraries-spec
§4.7.5 step 4, `loader_fields`).

A parameter is data-fed when some `update` rule has `kind == "data"` and carries
a `from` binding (esm-spec §8.5). Its owner is its name without the last
segment. Its cadence follows the SOURCE, not its own declaration
(CONFORMANCE_SPEC §5.7.2): a source WITH a `temporal` block refreshes per record
(`"discrete"`), one without is read once (`"const"`). A parameter naming a
source the document does not declare is skipped — `data_source_undefined` is the
validator's finding, not flatten's. Its record count is `records[name]`, which
[`_check_flattened_record_shapes`](@ref) judged from its record shape on `file`
(refs mounted, `coupling` expanded); 1 when absent.
"""
function _loader_fields(
        file::EsmFile, params::OrderedDict{String, ModelVariable},
        records::AbstractDict{String, Int}
    )
    out = LoaderField[]
    data_sources = file.data_sources
    data_sources === nothing && return out
    for (name, var) in params
        var.update === nothing && continue
        for rule in var.update
            (_is_data_fed(rule) && rule.source !== nothing) || continue
            src = get(data_sources, rule.source, nothing)
            src === nothing && continue
            owner = String(first(rsplit(name, '.'; limit = 2)))
            push!(
                out, LoaderField(
                    name, owner, rule.source, rule.from.file_variable,
                    src.temporal === nothing ? "const" : "discrete";
                    unit_conversion = rule.from.unit_conversion,
                    records_per_sample = get(records, name, 1)
                )
            )
        end
    end
    return out
end

"""
    system_kind(flat::FlattenedSystem) -> String

Derive what a flattened system's `system_kind` field would declare (esm-spec
§6.3.1), over the FLATTENED form rather than a component.

Row 1 of the derivation tests `brownian_parameters` FIRST, and it reads the
bucket the `FlattenedSystem` carries. That is precisely what the bucket is for: a
flattened representation that dropped it could not report `"sde"`, and a consumer
would integrate a stochastic system as a deterministic one.
"""
function system_kind(flat::FlattenedSystem)::String
    isempty(flat.brownian_parameters) || return "sde"
    view = _classification_model(
        flat.state_variables, flat.parameters,
        flat.observed_variables, flat.equations
    )
    has_time_derivative(view) || return "nonlinear"
    return "ode"
end

# ========================================
# Top-level flatten (§4.7.5)
# ========================================

"""
    _check_flattened_record_shapes(file::EsmFile) -> Dict{String, Int}

esm-spec §8.5.1 "When rules 2 and 3 are checked", at `flatten`, on the document
with refs mounted and `file.coupling` already the expanded coupling sequence:
every `data` rule of a parameter, of a model or a reaction system at any depth,
is checked against the record shapes of that sequence
([`_record_shape_findings`](@ref)), a shapeless one with no `param_to_var`
target now read as the empty record shape. Throws `ExpressionTemplateError` with
the first finding's code (`record_axis_misplaced`,
`record_axis_time_invariant_source` or `records_per_sample_invalid`), the
message naming the rule's pointer. Returns the number of records each data-fed
parameter receives, by scoped name, for its `LoaderField`.
"""
function _check_flattened_record_shapes(file::EsmFile)
    records = Dict{String, Int}()
    file.data_sources === nothing && return records
    targets = _param_to_var_target_map(file.coupling)
    decls = _scoped_index(file)
    _for_each_data_param(file) do scope, name, var, declpath
        rules = var.update
        rules === nothing && return
        for (ri, rule) in enumerate(rules)
            (_is_data_fed(rule) && rule.source !== nothing) || continue
            src = get(file.data_sources, rule.source, nothing)
            src === nothing && continue
            at = _update_rule_path(_pointer(declpath, name), rules, ri)
            findings, n = _record_shape_findings(
                file, decls, targets, scope, name, var, rule, src, at; defer_empty = false
            )
            if !isempty(findings)
                code, msg, _ = first(findings)
                throw(ExpressionTemplateError(code, msg))
            end
            n === nothing || (records["$scope.$name"] = n)
        end
        return
    end
    return records
end

"""
    flatten(file::EsmFile; base_path=".", load_ref=nothing) -> FlattenedSystem

Flatten the coupled systems in `file` into a single symbolic representation
per spec §4.7.5 (+ §4.7.6 for hybrid dimension-promoted cases).

`coupling_import` entries (esm-spec §10.10) are expanded first; `base_path`
anchors their `ref`s and `load_ref` optionally overrides the resolver (see
[`expand_coupling_imports`](@ref)).

Throws `ConflictingDerivativeError` if any species is both the LHS of an
explicit `D(X, t) = ...` equation and a reactant/product of a reaction — such
a system is over-determined — or if two components still define one unknown
differently after the coupling ([`_merge_repeated_definitions!`](@ref)). Refuses a composed system whose equations do not
balance its unknowns (`equation_count_mismatch`, esm-spec §4.9.4,
[`_flat_balance_refusal`](@ref)); a build makes that count after its own
refusals ([`_flatten_for_build`](@ref)).

INVARIANT (esm-spec §9.6.4 Option B): `flatten` ALWAYS carries surviving
`apply_expression_template` references — MODEL-equation references ride into
the `FlattenedSystem` (namespacing scopes their `bindings`), resolvable against
the merged `template_registry` it also carries. Reaction-system RATE and event
references survive too: their templates' free names are explicit parameters in
the merged registry, bound at each reference in the system's scope
(`_collect_reaction_system!`). Consumers that need the Option-A expanded image
call [`expand_flattened_refs`](@ref) at their own boundary (RFC
out-of-line-expression-templates §7.7); the tree-walk build compiles each
reference as a call.
"""
function flatten(
        file::EsmFile; base_path::AbstractString = ".", load_ref = nothing
    )::FlattenedSystem
    flat, file, cover = _flatten_unbalanced(file; base_path, load_ref)
    refusal = _flat_balance_refusal(flat, file, cover)
    refusal === nothing || throw(refusal)
    return flat
end

# `flatten` without its last refusals: the system, the document it was
# flattened from (coupling imports expanded), and the shape cover's refusal
# (`_shape_cover_refusal`) or `nothing`, for `_flat_balance_refusal` to report.
function _flatten_unbalanced(
        file::EsmFile; base_path::AbstractString = ".", load_ref = nothing, supplied_names = ()
    )
    file, records = _flatten_preflight(file; base_path, load_ref, supplied_names)
    st = _collect_components(file, records)
    operators = _apply_coupling!(st)
    pointwise = _apply_pointwise_lift!(st)
    _check_lifted_axes(operators, st)
    _merge_repeated_definitions!(st)
    # esm-libraries-spec §4.7.5 step 3a: a right-hand-side time derivative of an
    # ODE unknown resolves to the tendency this system defines for it (esm-spec
    # §4.2). After the lift, so it sees the lifted equations; after collection,
    # so a reaction network's mass-action tendency (§7.4) is available to a
    # sibling model's scoped `D(Chem.O3, t)`.
    _resolve_rhs_time_derivatives!(
        st.equations, Set{String}(keys(st.params)), st.lifted_shapes;
        registry = st.template_registry,
        map_other_sites = f -> _map_flat_sites!(f, st)
    )
    flat, cover = _finish_flatten(st, pointwise)
    return flat, st.file, cover
end

"""
    _flatten_for_build(file::EsmFile; base_path, count = true, supplied_names = ()) -> FlattenedSystem

`flatten` as a build calls it (esm-spec §4.9.4 layer 2): the composed system's
balance is counted after the build's more specific refusals of the same
system, so a system that defines a parameter, reads a state in an initialization equation
(`ic_reads_state`, §11.4.2) or defines an unknown twice (CONFORMANCE §5.52)
reports that reason, of which the count's mismatch is only the symptom. With
`count = false` (a document `strip` made, counted before stripping) the count
is not made. Bare names in `supplied_names` are bound by the build caller.
"""
function _flatten_for_build(
        file::EsmFile; base_path::AbstractString = ".", count::Bool = true, supplied_names = ()
    )
    flat, _, cover = _flatten_unbalanced(file; base_path, supplied_names)
    count || return flat
    refusal = _flat_balance_refusal(flat, file, cover)
    refusal === nothing && return flat
    _refuse_doubly_defined_unknown(flat.equations)
    _refuse_flat_ic_trajectory_reads(flat)
    _refuse_parameter_definitions(flat.equations, flat.parameters)
    # The compiler diagnoses a full-field indexed definition with incompatible
    # extents before it rewrites that definition. Preserve that diagnostic if
    # the same definition also fails the region cover check. The equations of an
    # array defined in pieces each write some of it, so the cover is their defect.
    targets = map(_piece_target, flat.equations)
    written = Dict{Union{Nothing, String}, Int}()
    foreach(name -> written[name] = get(written, name, 0) + 1, targets)
    for (eq, name) in zip(flat.equations, targets)
        written[name] == 1 && _indexed_observed_lhs(
            eq.lhs, flat.observed_variables, keys(flat.observed_variables), flat.index_sets
        )
    end
    throw(refusal)
end

# The scoped names of every species of `file`'s reaction systems, at any depth.
function _species_names(file::EsmFile)
    species = Set{String}()
    function visit(rs::ReactionSystem, prefix::String)
        for sp in rs.species
            push!(species, "$prefix.$(sp.name)")
        end
        for (k, sub) in rs.subsystems
            sub isa ReactionSystem && visit(sub, "$prefix.$k")
        end
        return nothing
    end
    file.reaction_systems === nothing || foreach(((k, rs),) -> visit(rs, k), pairs(file.reaction_systems))
    return species
end

# Those `file` collects as states of `flat` (a constant species is a parameter),
# after any merge rename.
function _flat_species(file::EsmFile, flat::FlattenedSystem)
    renames = flat.metadata.merged_variable_renames
    return Set{String}(
        n for n in (get(renames, s, s) for s in _species_names(file)) if haskey(flat.state_variables, n)
    )
end

"""
    _flat_balance_refusal(flat::FlattenedSystem, file::EsmFile, cover) -> Union{FlattenRefusal, Nothing}

The flatten-time equation balance (esm-spec §4.9.4, "Where the balance is
checked", layer 2) of `flat`, flattened from `file`: the composed system's
equations (`ic` ones are already out of `equations`) against its unknowns, the
states and observeds. A reaction-system species ([`_flat_species`](@ref)) that
no equation targets by a `D(X)` or bare `X` left-hand side is not counted: it
is the inert or catalyst case of esm-libraries-spec §4.6.1, unconstrained on
purpose. A mismatch is the `equation_count_mismatch` refusal returned, naming
both counts and the unknowns no equation targets; `nothing` when it balances.

An ARRAYED unknown (a declared shape, a lifted one, or one an equation writes an
element or a region of) counts as one unknown, and the equations whose
left-hand sides write it as one equation (Q-149), provided their regions cover
its index space exactly once ([`_region_cover_refusal`](@ref)); a gap, an
overlap or an element written outside a declared space is refused under the
same code. A left-hand side whose region cannot be analysed leaves that
unknown's cover unchecked. Last, a right-hand side that does not cover its
unknown's declared shape is refused: `cover`, which
[`_shape_cover_refusal`](@ref) decided on the equations before the elementwise
lift.
"""
function _flat_balance_refusal(flat::FlattenedSystem, file::EsmFile, cover)
    unknown_vars = merge(flat.state_variables, flat.observed_variables)
    arrayed = Set{String}(
        n for (n, v) in unknown_vars if _is_array_shape(v.shape) || haskey(flat.lifted_shapes, n)
    )
    # Per equation, the variable its LHS writes as a whole, an element or a
    # region, or `nothing` for any other LHS.
    writes = Union{String, Nothing}[]
    targeted = Set{String}()
    for eq in flat.equations
        union!(targeted, _equation_lhs_names(eq.lhs))
        role, name = _lhs_role(eq.lhs)
        target = role in (:derivative, :definition) ? name : nothing
        target !== nothing && _lhs_writes_part(eq.lhs) && push!(arrayed, target)
        push!(writes, target)
    end
    # The equations writing each arrayed unknown, in first-written order.
    groups = OrderedDict{String, Vector{ASTExpr}}()
    n_eqs = 0
    for (eq, w) in zip(flat.equations, writes)
        if w !== nothing && w in arrayed
            haskey(groups, w) || (n_eqs += 1)
            push!(get!(Vector{ASTExpr}, groups, w), eq.lhs)
        else
            n_eqs += 1
        end
    end
    species = _flat_species(file, flat)
    unknown_list = String[n for n in keys(unknown_vars) if n in targeted || !(n in species)]
    n_unknowns = length(unknown_list)
    if n_eqs != n_unknowns
        untargeted = sort!(String[n for n in unknown_list if !(n in targeted)])
        # An unknown defined twice (`D(x) ~ f` beside `x ~ g`) is named with both
        # equations, as the build's refusal of it names them.
        twice = _first_doubly_defined_unknown(flat.equations)
        cause = twice === nothing ?
            (isempty(untargeted) ? "" : "; no equation targets $(join(untargeted, ", "))") :
            "; $(_doubly_defined_refusal(twice...).detail)"
        arrays = isempty(groups) ? "" : " (an arrayed unknown, and the equations writing it, count as one)"
        return FlattenRefusal(
            ERROR_CODES.EQUATION_COUNT_MISMATCH,
            "[equation_count_mismatch] the flattened system has $n_eqs equations for " *
                "$n_unknowns unknowns$arrays$cause (esm-spec §4.9.4)"
        )
    end
    for (name, lhss) in groups
        msg = _region_cover_refusal(
            name, get(unknown_vars, name, nothing), lhss, flat.index_sets, flat.lifted_shapes
        )
        msg === nothing || return FlattenRefusal(
            ERROR_CODES.EQUATION_COUNT_MISMATCH, "[equation_count_mismatch] $msg"
        )
    end
    return cover
end

"""
    FlattenState

`flatten`'s working state between its stages: the document (coupling imports
expanded) and the accumulators the stages read and write. `equations` is the
equation pool, each equation with its contributions and its owner
([`_FlatEq`](@ref)).
"""
mutable struct FlattenState
    file::EsmFile
    components::Vector{String}
    states::OrderedDict{String, ModelVariable}
    params::OrderedDict{String, ModelVariable}
    observeds::OrderedDict{String, ModelVariable}
    declared_unknowns::Vector{String}   # in either table, in document order
    equations::Vector{_FlatEq}
    init_equations::Vector{Equation}
    field_ics::Vector{Pair{String, ASTExpr}}
    continuous_events::Vector{ContinuousEvent}
    discrete_events::Vector{DiscreteEvent}
    index_sets::OrderedDict{String, IndexSet}
    template_registry::OrderedDict{String, Any}
    loader_fields::Vector{LoaderField}
    lifted_shapes::OrderedDict{String, Vector{Int}}
    merged_renames::OrderedDict{String, String}
    coupling_rules_applied::Vector{String}
    opaque_refs::Vector{String}
    guesses::OrderedDict{String, Any}
    placeholder_instances::OrderedDict{String, Vector{String}}
end

FlattenState(file::EsmFile, template_registry) = FlattenState(
    file, String[],
    OrderedDict{String, ModelVariable}(), OrderedDict{String, ModelVariable}(),
    OrderedDict{String, ModelVariable}(), String[],
    _FlatEq[], Equation[],
    Pair{String, ASTExpr}[], ContinuousEvent[], DiscreteEvent[],
    # esm-spec §2: one document-scoped index-set registry, plain names.
    OrderedDict{String, IndexSet}(file.index_sets),
    template_registry, LoaderField[], OrderedDict{String, Vector{Int}}(),
    OrderedDict{String, String}(), String[], String[], OrderedDict{String, Any}(),
    OrderedDict{String, Vector{String}}(),
)

"""
    _map_flat_sites!(f, st::FlattenState; equations = false, targets = nothing)

Rewrite every expression site of the flattened system under construction
through `f`: the initialization equations, the field initial conditions, every
event's conditions, trigger and affect right-hand sides, and every variable's
update rules and bounds (the variable and event walks of `expression_sites.jl`).
With `equations = true` the equation pool too, inside each contribution
(`_rewrite_contributions`), so no term crosses a contribution boundary. A pass
over the pool that keeps its own contribution rule (a coupling merge) leaves
`equations` false. `targets`, when given, renames each event affect target
(a variable name, not an expression).
"""
function _map_flat_sites!(f::F, st::FlattenState; equations::Bool = false, targets = nothing) where {F}
    if equations
        for (i, fe) in enumerate(st.equations)
            st.equations[i] = _rewrite_flat_eq(f, fe, _is_lifted(fe.eq, st.lifted_shapes))
        end
    end
    st.init_equations = _map_equation_sides(f, st.init_equations)
    st.field_ics = Pair{String, ASTExpr}[name => f(rhs)::ASTExpr for (name, rhs) in st.field_ics]
    st.guesses = _map_guesses(f, st.guesses, targets)
    st.continuous_events = _map_event_exprs(f, st.continuous_events)
    st.discrete_events = _map_event_exprs(f, st.discrete_events)
    if targets !== nothing
        st.continuous_events = ContinuousEvent[_rename_affect_targets(targets, ev) for ev in st.continuous_events]
        st.discrete_events = DiscreteEvent[_rename_affect_targets(targets, ev) for ev in st.discrete_events]
    end
    st.states = _map_variable_sites(f, st.states)
    st.params = _map_variable_sites(f, st.params)
    st.observeds = _map_variable_sites(f, st.observeds)
    return st
end

# Each guess value through `f` and, with `targets`, each guess key through it
# too, so a guess filed under a merged-away name (`B.x` merged into `A.x`)
# lands on the name that survives. A guess filed under the surviving name
# itself outranks one renamed onto it.
function _map_guesses(f::F, guesses::OrderedDict{String, Any}, targets) where {F}
    isempty(guesses) && return guesses
    out = OrderedDict{String, Any}()
    renamed = Pair{String, Any}[]
    for (name, g) in guesses
        r = g isa ASTExpr ? f(g)::ASTExpr : g
        to = targets === nothing ? name : targets(name)::String
        to == name ? (out[name] = r) : push!(renamed, to => r)
    end
    for (to, r) in renamed
        haskey(out, to) || (out[to] = r)
    end
    return out
end

# Both sides of each equation through `f`; the same vector when nothing changed.
function _map_equation_sides(f::F, eqs::Vector{Equation}) where {F}
    out = nothing
    for (i, eq) in enumerate(eqs)
        l = f(eq.lhs)::ASTExpr
        r = f(eq.rhs)::ASTExpr
        (l === eq.lhs && r === eq.rhs) && continue
        out === nothing && (out = copy(eqs))
        out[i] = Equation(l, r; _comment = eq._comment)
    end
    return out === nothing ? eqs : out
end

# esm-spec §10.2: every `operator_compose` `translate` endpoint names a declared
# variable, imported entries included once their roles are substituted.
function _refuse_unresolved_translate_endpoints(file::EsmFile)
    members = nothing
    for (i, entry) in enumerate(file.coupling)
        entry isa CouplingOperatorCompose || continue
        (entry.translate === nothing || isempty(entry.translate)) && continue
        members === nothing && (members = _scoped_index(file).members)
        for (ref, cause) in _unresolved_translate_endpoints(file, entry; members)
            throw(
                FlattenRefusal(
                    ERROR_CODES.UNRESOLVED_SCOPED_REF,
                    "$(_pointer("", "coupling", i, "translate")): operator_compose translate " *
                        "endpoint '$ref' names no variable: $cause (esm-spec §10.2)."
                )
            )
        end
    end
    return
end

# Stage 0: expand `coupling_import` entries (esm-spec §10.10.3), so imported
# edges take part in every later step as inline ones do; re-check the record
# shapes against the expanded `param_to_var` edges (esm-spec §8.5.1, "When rules
# 2 and 3 are checked"); refuse a document with nothing to flatten, a species
# with two derivations (§4.7.5 item E), or a `variable_map` whose units do not
# agree. Returns the expanded file and each data-fed parameter's record count.
function _flatten_preflight(file::EsmFile; base_path, load_ref, supplied_names)
    expanded = expand_coupling_imports(file; base_path = base_path, load_ref = load_ref)
    expanded === file.coupling || (file = reconstruct(file; coupling = expanded))
    _refuse_unresolved_translate_endpoints(file)
    records = _check_flattened_record_shapes(file)
    # A document whose only payload is an `expression_templates` registry is a
    # template library (esm-spec §9.7): its metaparameters bind per import edge,
    # so there is no system to produce.
    n_components = (file.models === nothing ? 0 : length(file.models)) +
        (file.reaction_systems === nothing ? 0 : length(file.reaction_systems))
    n_components == 0 && throw(
        FlattenRefusal(
            ERROR_CODES.NOTHING_TO_FLATTEN,
            "nothing to flatten: '$(file.metadata.name)' declares no `models` and no " *
                "`reaction_systems`. A file carrying only `expression_templates` is a " *
                "template LIBRARY (esm-spec §9.7); import it from a document that " *
                "declares components rather than flattening it directly."
        )
    )
    # esm-spec §4.9.1.4: a model and a reaction system sharing a key leave a
    # scoped reference's first segment ambiguous. A loaded document is refused
    # at load; this refuses one built in memory.
    # §4.9.1.5: a dotted independent variable can spell a flat variable name.
    # §4.6 (Q-132): a dotted reference whose head is a local subsystem names
    # a member below it or nothing; §4.6/§6.3.2: a reference in an equation,
    # an update rule or a bound that resolves nowhere is `undefined_variable`.
    # Namespacing would emit either as a dangling name.
    for e in vcat(
            _duplicate_component_key_errors(file.models, file.reaction_systems),
            _dotted_independent_variable_errors(_indep_var(file)),
            _local_scoped_ref_errors(file),
            _undefined_reference_errors(file),
        )
        _caller_supplies_reference(e, supplied_names) && continue
        throw(FlattenRefusal(e.error_type, "[$(e.error_type)] $(e.path): $(e.message) (esm-spec $(_NAME_RULE_SECTIONS[e.error_type]))"))
    end
    conflicting = _find_conflicting_derivatives(file)
    isempty(conflicting) || throw(ConflictingDerivativeError(conflicting))
    _check_variable_map_units(file)
    return file, records
end

# Steps 1 and 2: the components collected ([`_collected_state`](@ref)); check the
# `variable_map` endpoints against the collected tables, before any coupling
# consumes a spelling; record the data-fed parameters.
function _collect_components(file::EsmFile, records::AbstractDict{String, Int})
    st = _collected_state(file)
    _check_variable_map_endpoints(st.file, st.states, st.params, st.observeds)
    st.loader_fields = _loader_fields(st.file, st.params, records)
    return st
end

# Namespace and collect every model, then every reaction system (lowered to
# ODEs), in document order.
function _collected_state(file::EsmFile)
    # The merged template registry (esm-spec §9.6.4 rule 7, §10.7;
    # esm-libraries-spec §4.7.5 step 4). A body's free names are read in the
    # scope of each reference's site (a subsystem's reference reads the
    # subsystem's names, and one definition can serve several subsystems), so
    # every body first gets its free names as explicit parameters
    # (`_tpl_explicit_free`), which every reference then binds in its own
    # site's scope as it is namespaced. Computed before collection because the
    # collision rename must reach each component's reference sites while they
    # are still attributable to their owner.
    ct0 = file.component_templates
    scoped = ct0 === nothing ? nothing : OrderedDict{String, Any}(String(k) => v for (k, v) in ct0)
    tpl_added = Dict{String, Dict{String, Vector{String}}}()
    if scoped !== nothing
        for (compkey, block) in collect(scoped)
            parts = split(String(compkey), "."; limit = 2)
            length(parts) == 2 || continue
            # The flattened registry is written as is: no load-private key.
            scoped[compkey], tpl_added[String(parts[2])] = _tpl_explicit_free(_without_private_keys(block))
        end
    end
    template_registry, template_rename = _merge_flat_registry(scoped)
    file = _own_transform_refs(file, template_rename, tpl_added)
    st = FlattenState(file, template_registry)
    ct = file.component_templates
    if file.models !== nothing
        dotted = _DottedTargets(file.models)
        for (name, model) in file.models
            push!(st.components, name)
            _collect_model!(
                st, model, name;
                tpl_rename = get(template_rename, name, nothing),
                refs = _ComponentTemplates(
                    ct === nothing ? nothing : get(ct, "models.$(name)", nothing),
                    get(tpl_added, name, nothing)
                ),
                dotted = dotted
            )
        end
    end
    if file.reaction_systems !== nothing
        for (name, rsys) in file.reaction_systems
            push!(st.components, name)
            _collect_reaction_system!(
                st, rsys, name;
                tpl_rename = get(template_rename, name, nothing),
                refs = _ComponentTemplates(
                    ct === nothing ? nothing : get(ct, "reaction_systems.$(name)", nothing),
                    get(tpl_added, name, nothing)
                )
            )
        end
    end
    return st
end

# The `apply_expression_template` references of a `variable_map` expression
# transform are owned by the RECEIVING component (the first segment of `to`,
# esm-spec §10.4), whose registry they resolve against: they follow that
# component's slice of the registry collision rename (§9.6.4 rule 7, §10.7) and
# bind its templates' explicit free names (`_tpl_explicit_free`) to the
# component's scoped names, as its own references do. The transform's other references are fully scoped already
# (§10.4), so nothing else is namespaced. Library edges (§10.10) arrive here
# role-substituted and are treated the same way.
function _own_transform_refs(file::EsmFile, template_rename, tpl_added)
    (isempty(template_rename) && isempty(tpl_added)) && return file
    changed = false
    coupling = CouplingEntry[]
    for entry in file.coupling
        if entry isa CouplingVariableMap && entry.transform isa ASTExpr
            owner = String(first(split(entry.to, "."; limit = 2)))
            tr = entry.transform::ASTExpr
            added = get(tpl_added, owner, nothing)
            if added !== nothing && !isempty(added)
                tr = _tpl_bind_explicit(tr, added)
                tr = _scope_added_bindings(tr, added, owner)
            end
            rn = get(template_rename, owner, nothing)
            rn === nothing || (tr = _rename_expr_apply_refs(tr, rn))
            if tr !== entry.transform
                changed = true
                entry = CouplingVariableMap(
                    entry.from, entry.to, tr;
                    factor = entry.factor, description = entry.description,
                    lifting = entry.lifting
                )
            end
        end
        push!(coupling, entry)
    end
    return changed ? reconstruct(file; coupling = coupling) : file
end

# The bindings `_tpl_bind_explicit` added (a free name bound to itself) are
# names of the receiving component `owner`: scope them `owner.name`.
function _scope_added_bindings(e::ASTExpr, added, owner::String)
    e isa OpExpr || return e
    out = map_children(c -> _scope_added_bindings(c, added, owner), e)::OpExpr
    if _tpl_is_call(out) && out.name isa AbstractString && out.bindings !== nothing
        names = get(added, String(out.name), nothing)
        if names !== nothing
            b = copy(out.bindings)
            for n in names
                v = get(b, n, nothing)
                v isa VarExpr && v.name == n && (b[n] = VarExpr("$owner.$n"))
            end
            out = reconstruct(out; bindings = b)
        end
    end
    return out
end

# Step 3: apply the coupling entries, by kind in the order §4.7 fixes
# ("Resolution order", normative): every `operator_compose`, then every
# `couple`, then every `variable_map`, keeping the array's order within each
# kind. The order is what makes the result independent of the order the entries
# were typed in: a multiplicative `couple` and an `operator_compose` on the same
# variable do not commute. `variable_map` runs last so its substitution cannot
# rename a dependent variable out from under a merge that has not run.
# `callback`, `operator_apply` and `event` entries apply nothing; they and the
# entry descriptions are recorded in declaration order.
function _apply_coupling!(st::FlattenState)
    file = st.file
    for entry in file.coupling
        push!(st.coupling_rules_applied, describe_coupling_entry(entry))
        if entry isa CouplingOperatorApply
            push!(st.opaque_refs, "operator_apply:$(entry.operator)")
        elseif entry isa CouplingCallback
            push!(st.opaque_refs, "callback:$(entry.callback_id)")
        elseif entry isa CouplingEvent
            push!(st.opaque_refs, "event:$(entry.event_type)")
        end
    end

    solved_for = collect(keys(st.states))
    species = _species_names(file)
    independent = _indep_var(file)
    # A template-registry body reads no component name (`_tpl_explicit_free`
    # made its free names parameters its references bind), so a replaced or
    # merged-away name it read is in a reference's bindings, where the rewrites
    # below reach it like any other site.
    shapeless = _data_fed_without_shape(file)
    replaced = Dict{String, Tuple{String, ASTExpr}}()
    function apply_map!(k, entry)
        resolved = _retarget_pending_entry(entry, st.merged_renames)
        rewrite = _apply_variable_map!(
            st.equations, st.params, resolved;
            observeds = st.observeds, index = k - 1, components = st.components, shapeless = shapeless,
            replaced = replaced, independent = independent
        )
        # Every other site naming the replaced parameter follows the
        # replacement the equations took (esm-libraries-spec §4.7.5).
        rewrite === nothing || _map_flat_sites!(rewrite, st)
        return
    end
    # An entry that feeds one operator model's parameter from an intermediate of
    # another one of the same system is read for each state (esm-spec §6.4), so it
    # is applied before there are instances.
    ops = _OperatorModels(st)
    applied = Set{Int}()
    _saturate!() do
        joined = Int[
            k for (k, entry) in enumerate(file.coupling)
                if entry isa CouplingVariableMap && !(k in applied) && _joins_operators(ops, st, entry)
        ]
        for k in joined
            apply_map!(k, file.coupling[k])
            file.coupling[k].transform isa ASTExpr && _declare_observed!(st, file.coupling[k].to)
        end
        union!(applied, joined)
        isempty(joined) || _find_dependent!(ops, st)
        return !isempty(joined)
    end
    unmatched = _unmatched_intermediates(st, ops)
    expanded = Set{String}()
    for entry in file.coupling
        (entry isa CouplingOperatorCompose && length(entry.systems) >= 2) || continue
        _expand_placeholders!(st, ops, entry, species, expanded)
        foreach(names -> union!(unmatched, names), values(st.placeholder_instances))
        merged = _apply_operator_compose!(
            st.equations, entry, st.states, st.observeds;
            renames = st.merged_renames, components = st.components,
            index_sets = file.index_sets, registry = st.template_registry, unmatched = unmatched
        )
        _compose_renames!(st.merged_renames, merged)
        _rename_instance_scopes!(st, ops, merged)
    end
    # What no entry found a state for exists zero times. It goes only now: until
    # here it takes part in the matching, whose report names `_var`, and a later
    # entry may still find it a state.
    for entry in file.coupling
        (entry isa CouplingOperatorCompose && length(entry.systems) >= 2) || continue
        _expand_onto_states!(st, ops, entry, String[], expanded)
    end
    _name_single_instances!(st)
    # Document order (esm-libraries-spec §4.7.5 step 4): an observed that a merge
    # made a state takes its declared place.
    issubset(keys(st.states), solved_for) || _declared_order!(st.states, st.declared_unknowns)
    # The merge retargets the equation pool itself; every other site still
    # names a merged-away spelling it was namespaced to at collection
    # (CONFORMANCE_SPEC §5.35).
    if !isempty(st.merged_renames)
        renames = st.merged_renames
        _map_flat_sites!(
            e -> _rename_variables(e, renames), st; targets = n -> get(renames, n, n)
        )
    end
    _check_instance_references(st, applied)

    # A coupling entry's origin index is its 0-based position in the expanded
    # coupling sequence, whatever its kind.
    n_observeds = length(st.observeds)
    for (k, entry) in enumerate(file.coupling)
        entry isa CouplingCouple || continue
        _apply_couple!(
            st.equations, _retarget_pending_entry(entry, st.merged_renames),
            st.opaque_refs; index = k - 1, states = st.states, params = st.params,
            observeds = st.observeds, components = st.components,
            independent = independent
        )
    end
    # Document order (esm-libraries-spec §4.7.5 step 4): an observed a
    # replacement defined takes its declared place.
    length(st.observeds) > n_observeds && _declared_order!(st.observeds, st.declared_unknowns)

    for (k, entry) in enumerate(file.coupling)
        entry isa CouplingVariableMap && !(k in applied) && apply_map!(k, entry)
    end
    # A `couple` replacement and an expression transform append an observed to
    # the table; it belongs at the end of its component's (§4.7.5 step 4).
    rank = Dict{String, Int}(c => k for (k, c) in enumerate(st.components))
    component(name) = rank[_component_root(name)]
    issorted(keys(st.observeds); by = component) ||
        (st.observeds = OrderedDict(sort!(collect(st.observeds); by = component ∘ first, alg = MergeSort)))
    return ops
end

# Put `table`, unknowns by name, in the order `declared` lists them.
function _declared_order!(table::OrderedDict, declared)
    entries = copy(table)
    empty!(table)
    for name in declared
        haskey(entries, name) && (table[name] = entries[name])
    end
    return table
end

# The component that wrote an equation, by its full dotted path (a subsystem is
# its own component); of an equation a coupling entry wrote, the component of the
# unknown `name` it defines.
function _definition_source(f::_FlatEq, name::String)::String
    path = f.contribs[1].origins[1].component
    return path === nothing ? _component_root(name) : path
end

# The document form of an expression two equations are compared by: canonical
# (`canonicalize_document`), a time derivative's `wrt` written out, and without
# the node annotations that change no value.
function _definition_key(value)
    value isa AbstractVector && return Any[_definition_key(v) for v in value]
    value isa AbstractDict || return value
    out = Dict{String, Any}(
        String(k) => _definition_key(v) for (k, v) in pairs(value) if !(String(k) in ("id", "expect_cadence"))
    )
    get(out, "op", nothing) == "D" && get!(out, "wrt", "t")
    return out
end
_definition_key(e::ASTExpr) = _definition_key(
    _canonical_document_numbers(_canonicalize_document_value(serialize_expression(e), false))
)
_same_definition(a::ASTExpr, b::ASTExpr) =
    _expr_equal(a, b) || isequal(_definition_key(a), _definition_key(b))

"""
    _merge_repeated_definitions!(st::FlattenState) -> pool

Merge identical scalar definitions from different components after coupling
and pointwise lifting. A different left or right side for the same scalar
raises `ConflictingDerivativeError` (esm-libraries-spec §4.7.6.10), except that
`D(x) ~ f` beside `x ~ g` is `equation_count_mismatch`, naming both equations
(CONFORMANCE §5.52). Leave array writes, including whole-array definitions, to
the coverage check.
"""
function _merge_repeated_definitions!(st::FlattenState)
    pool = st.equations
    # The components defining each unknown; only one with two is looked at.
    first_source = Dict{String, String}()
    shared = Set{String}()
    for f in pool
        name = lhs_dependent_variable(f.eq.lhs)
        name === nothing && continue
        source = _definition_source(f, name)
        get!(first_source, name, source) == source || push!(shared, name)
    end
    isempty(shared) && return pool
    seen = Dict{String, _FlatEq}()
    authored = Set{Tuple{String, String}}()
    dropped = Int[]
    for (i, f) in enumerate(pool)
        name = lhs_dependent_variable(f.eq.lhs)
        (name === nothing || !(name in shared)) && continue
        v = get(st.states, name, nothing)
        v === nothing && (v = get(st.observeds, name, nothing))
        v !== nothing && _is_array_shape(v.shape) && continue
        source = _definition_source(f, name)
        again = (name, source) in authored
        push!(authored, (name, source))
        other = get(seen, name, nothing)
        if other !== nothing && _definition_source(other, name) != source
            twice = _first_doubly_defined_unknown([other.eq, f.eq])
            twice === nothing || throw(
                FlattenRefusal(
                    ERROR_CODES.EQUATION_COUNT_MISMATCH,
                    "[equation_count_mismatch] unknown '$name' is defined twice, by `$(twice[2])` " *
                        "and by `$(twice[3])` (esm-spec §4.9.4, CONFORMANCE §5.52)"
                )
            )
            (_same_definition(other.eq.rhs, f.eq.rhs) && _same_definition(other.eq.lhs, f.eq.lhs)) || throw(
                ConflictingDerivativeError(
                    [name],
                    "two components ($(_definition_source(other, name)) and $source) define one " *
                        "unknown by non-additive equations"
                )
            )
            again || (push!(dropped, i); continue)
        end
        seen[name] = f
    end
    return deleteat!(pool, dropped)
end

# Step 3b: the §10.5 pointwise lift over the state's tables
# (esm-libraries-spec §4.7.5).
_apply_pointwise_lift!(st::FlattenState) = _apply_pointwise_lift!(
    st.equations, st.states, st.params, st.observeds, st.index_sets,
    st.file.coupling;
    template_registry = isempty(st.template_registry) ? nothing : st.template_registry,
    lifted_shapes = st.lifted_shapes, iv = _indep_var(st.file)
)

# Steps 4 to 9: independent variables, metadata, the §6.3.1 subsets, the
# deferred `ic` equations, angle normalization and the elementwise template
# lift; then the `FlattenedSystem`, and the shape cover's refusal or `nothing`.
function _finish_flatten(st::FlattenState, pointwise)
    ivs = _compute_independent_variables(_pool_equations(st.equations))
    # Components in the order the file declares them (§4.7.5 step 4).
    metadata = FlattenMetadata(
        collect(st.components), st.coupling_rules_applied;
        opaque_coupling_refs = st.opaque_refs,
        merged_variable_renames = st.merged_renames,
        reserved_liftings = _reserved_liftings(st.file.coupling),
        placeholder_instances = st.placeholder_instances,
    )
    # The §6.3.1 subsets, every membership decided by the classification
    # accessors run over the flattened form (esm-spec §6.3.1: "the ONLY
    # sanctioned way to ask these questions"); the order is the parents'.
    view = _classification_model(
        st.states, st.params, st.observeds, _pool_equations(st.equations)
    )
    algebraic = algebraic_unknowns(view)
    brownian = brownian_parameters(view)
    discrete = discrete_parameters(view)
    # The deferred `ic` equations leave `equations` (§4.7.5 step 4, normative);
    # last, so every pass above saw the list it always did.
    st.field_ics = _extract_field_ics!(
        st.equations, st.init_equations;
        isobserved = n -> haskey(st.observeds, n), sizes = _index_set_sizes(st.index_sets),
        shape_of = n -> (v = get(st.states, n, get(st.observeds, n, nothing)); v === nothing ? nothing : v.shape)
    )
    # A scaled angle argument of `sin`/`cos`/`tan` to radians (esm-spec §4.8.3).
    _normalize_angle_arguments!(st)
    cover = _shape_cover_refusal(st)
    # Each elementwise template application (esm-spec §9.6.11) as its per-cell
    # `faq`, reusing the shapes the pointwise lift inferred.
    st.field_ics = _lift_elementwise_applications_flat!(
        st.equations, st.field_ics, st.states, st.params, st.observeds,
        st.template_registry;
        seed = pointwise === nothing ? nothing : pointwise.shapes,
        stale = pointwise === nothing ? () : pointwise.stale
    )
    # Every lift is done: the cellwise variants they made take their final
    # names (esm-spec §9.6.11), at every site that references them.
    renames = _name_cellwise_variants!(st.template_registry)
    isempty(renames) ||
        _map_flat_sites!(e -> _rename_expr_apply_refs(e, renames), st; equations = true)
    flat = FlattenedSystem(;
        independent_variables = ivs,
        state_variables = st.states, parameters = st.params,
        observed_variables = st.observeds, equations = _pool_equations(st.equations),
        continuous_events = st.continuous_events, discrete_events = st.discrete_events,
        domain = st.file.domain, metadata = metadata, index_sets = st.index_sets,
        template_registry = st.template_registry,
        algebraic_variables = algebraic, brownian_parameters = brownian,
        discrete_parameters = discrete, field_ics = st.field_ics,
        loader_fields = st.loader_fields, lifted_shapes = st.lifted_shapes,
        equation_contributions = Vector{Contribution}[f.contribs for f in st.equations],
        initialization_equations = st.init_equations,
        guesses = st.guesses,
    )
    return flat, cover
end

"""
    _normalize_angle_arguments!(st::FlattenState)

Fold the declared angle scale into every circular-trig argument, so the
evaluator receives RADIANS (esm-spec §4.8.3, "Angles are the ONE exception"):
`sin(theta)` with `theta` in `deg` becomes `sin(theta * π/180)`. The conversion
is exact and has one reading.

`flatten` is the funnel every consumer draws from, so converting here converts
for all of them. It is not on the validation path (`validate` never flattens):
the checker keeps the authored spelling, whose bare literal would otherwise
make the product's unit undeterminable (§4.8.4). Every expression site is
rewritten; the other bindings run the same phase at the same point.
"""
function _normalize_angle_arguments!(st::FlattenState)
    var_units = Dict{String, String}()
    for table in (st.states, st.params, st.observeds), (name, var) in table
        haskey(var_units, name) && continue
        var.units !== nothing && !isempty(var.units) &&
            parse_units(var.units) !== nothing && (var_units[name] = var.units)
    end
    # Nothing declared at an angle scale other than 1: nothing to rewrite.
    any(
        angle_normalization_factor(parse_units(u)) !== nothing
            for u in values(var_units)
    ) || return st
    # An array operator carries its element's unit (the checker's rule too), so
    # `cos(index(lat, i))` with `lat` in `deg` converts like `cos(lat)`.
    _map_flat_sites!(e -> _normalize_angle_expr(e, var_units), st; equations = true)
    return st
end

# Rewrite every `sin`/`cos`/`tan` in `expr` whose argument is an angle at a scale
# other than 1 so the argument is in RADIANS, inner calls first. Returns `expr`
# itself when nothing applies.
_normalize_angle_expr(expr::ASTExpr, var_units::AbstractDict)::ASTExpr =
    _rewrite_expr((x, _) -> x, (n, _) -> _angle_to_radians(n, var_units), expr)

function _angle_to_radians(out::OpExpr, var_units::AbstractDict)::ASTExpr
    (out.op in ("sin", "cos", "tan") && length(out.args) == 1) || return out
    arg_unit = _expr_dimensions!(String[], out.args[1], var_units)
    arg_unit === nothing && return out
    factor = angle_normalization_factor(arg_unit)
    factor === nothing && return out
    scaled = OpExpr("*", ASTExpr[out.args[1], NumExpr(factor)])
    return reconstruct(out; args = ASTExpr[scaled])
end

"""
    flatten(model::Model; name::String="anonymous") -> FlattenedSystem

Convenience: wrap a single Model in a synthetic EsmFile (with a default system
name) and run the full flattener. `ModelingToolkit.System(::Model)` in the
MTK extension calls it.
"""
function flatten(model::Model; name::String = "anonymous")::FlattenedSystem
    file = EsmFile(
        SCHEMA_VERSION, Metadata(name);
        models = Dict{String, Model}(name => model)
    )
    return flatten(file)
end

"""
    flatten(rsys::ReactionSystem; name::String="anonymous") -> FlattenedSystem

Convenience: wrap a ReactionSystem in a synthetic EsmFile and flatten.
"""
function flatten(rsys::ReactionSystem; name::String = "anonymous")::FlattenedSystem
    file = EsmFile(
        SCHEMA_VERSION, Metadata(name);
        reaction_systems = Dict{String, ReactionSystem}(name => rsys)
    )
    return flatten(file)
end

# ========================================
# FlattenedSystem → runnable single-model ESM document
# ========================================

# A single-model export needs local keys. Freshen each dotted name against
# existing declarations, free names, and binders before changing any references.
function _export_variable_renames(flat, variables, equations)
    renames = Dict{String, String}()
    dotted = [n for n in keys(variables) if occursin('.', n)]
    isempty(dotted) && return renames, Set{String}()

    used = Set{String}(keys(variables))
    union!(used, String.(flat.independent_variables), keys(flat.index_sets))
    push!(used, _indep_var(flat), "_var")
    function reserve(expr)
        foreach_subexpr_once(expr) do e
            if e isa VarExpr
                push!(used, e.name)
            elseif e isa OpExpr
                union!(used, _bound_symbols(e))
                e.wrt === nothing || push!(used, e.wrt)
                e.dim === nothing || push!(used, e.dim)
            end
        end
        _join_read_names!(used, expr)
        return expr
    end
    for eq in equations
        reserve(eq.lhs)
        reserve(eq.rhs)
    end
    for v in values(variables)
        _map_variable_sites(reserve, v)
    end
    _walk_json(flat.template_registry) do key, value
        key === nothing || push!(used, key)
        value isa AbstractString && push!(used, String(value))
        return true
    end
    for index_set in values(flat.index_sets), factor in
            (index_set.offsets, index_set.values, index_set.member_factor)
        factor === nothing || push!(used, factor)
    end
    for original in dotted
        renames[original] = _fresh_export_key!(used, replace(original, "." => "__"))
    end
    return renames, used
end

function _fresh_export_key!(used, base)
    key = base
    suffix = 2
    while key in used
        key = "$(base)_$suffix"
        suffix += 1
    end
    push!(used, key)
    return key
end

"""
    flattened_to_esm(flat::FlattenedSystem; name="Flattened", esm_version=SCHEMA_VERSION) -> Dict{String,Any}

Reconstitute a `FlattenedSystem` into a single-model native ESM **document**
(`Dict{String,Any}`): the exporter for a caller that wants the flattened system
as a document. The build does not read it; it compiles a typed run file made
from the flattened system directly.

The single model collects:
- all three variable partitions (states, parameters, observeds) — observeds keep
  their defining `expression`, which the geometry materializer reads directly;
- every flattened equation (state ODEs + the synthesized observed definitions),
  so the evaluator's own observed-equation synthesis is a no-op (it skips any
  observed already defined by an equation — no double definition);
- the namespaced initialization equations;
- the document-scoped `index_sets` registry (esm-spec v0.8.0), emitted at the
  top level so the regridders' `ranges.from` / `from_faq` / producer `id`
  references resolve.

`equation_contributions` is NOT carried: the `.esm` format has no slot for
per-term provenance (esm-libraries-spec §4.7.5), so it is a documented loss.
Qualified variable names become local keys by replacing dots with double
underscores and adding a numeric suffix where needed to avoid collisions.
References use those same keys throughout the exported document.
When a derived set feeds several renamed member factors, extra registry
entries bind those factors to the same producer.
"""
function flattened_to_esm(
        flat::FlattenedSystem;
        name::AbstractString = "Flattened",
        esm_version::AbstractString = SCHEMA_VERSION
    )::Dict{String, Any}
    sname = String(name)

    declarations = OrderedDict{String, ModelVariable}()
    # Order: states, parameters, observeds. `state_variables` and
    # `observed_variables` are NOT disjoint — esm-libraries-spec §4.7.5 step 4
    # files a materialized arrayed observed in both — but the two maps hold the
    # SAME `ModelVariable` for such a name, so the second write reproduces the
    # first and the merge stays unambiguous. `parameters` is disjoint from both.
    for partition in (flat.state_variables, flat.parameters, flat.observed_variables)
        for (k, v) in partition
            declarations[k] = v
        end
    end

    # `field_ics` are REMOVED from `flat.equations` (esm-libraries-spec §4.7.5
    # step 4) because an initial condition is not an equation of motion — but a
    # DOCUMENT spells an initial condition as exactly an `ic(state) ~ rhs`
    # equation (esm-spec §11.4.1), so they are re-emitted here. Dropping them
    # would make the reconstituted document lose its `u0`: the tree-walk build's
    # `_split_ic_equations` reads `ic` out of the document's `equations`, and
    # without this every field-IC'd state silently seeds to its bare `default`.
    equations = copy(flat.equations)
    for (state, rhs) in flat.field_ics
        push!(
            equations, Equation(OpExpr("ic", ASTExpr[VarExpr(state)]), rhs)
        )
    end

    # The other initialization equations (esm-spec §11.4.3) are `ic` equations
    # a document spells in `equations` too.
    append!(equations, flat.initialization_equations)
    renames, used = _export_variable_renames(flat, declarations, equations)
    rename(name) = get(renames, name, name)
    rewrite(expr) = _rename_variables(expr, renames)
    model = Dict{String, Any}(
        "variables" => Dict{String, Any}(
            rename(k) => serialize_model_variable(_map_variable_sites(rewrite, v))
                for (k, v) in declarations
        ),
        "equations" => Any[serialize_equation(eq) for eq in _map_equation_sides(rewrite, equations)],
    )
    # esm-spec §9.6.4 Option B: surviving `apply_expression_template` references
    # in the equations resolve against the merged registry — emit it as the
    # model's `expression_templates` block so the reconstituted document is
    # self-contained (the tree-walk front-door re-parses it into
    # `EsmFile.component_templates` and the impl entry expands with site
    # recording). Absent for every reference-free system.
    if !isempty(flat.template_registry)
        unchanged = Dict{String, String}()
        model["operators"] = OrderedDict{String, Any}(
            k => (isempty(renames) ? v : _rename_decl(v, renames, unchanged, unchanged))
                for (k, v) in flat.template_registry
        )
    end

    doc = Dict{String, Any}(
        "esm" => String(esm_version),
        "metadata" => Dict{String, Any}("name" => sname),
        "models" => Dict{String, Any}(replace(sname, "." => "__") => model),
    )
    # esm-spec v0.8.0: the index-set registry is document-scoped — emit it as a
    # sibling of `models` so the reconstituted document validates and both the
    # typed (`coerce_esm_file`) and value-invention front-doors resolve it.
    if !isempty(flat.index_sets)
        factor_scope = _ragged_factor_scope(flat.index_sets, declarations)
        index_sets = Dict{String, Any}()
        for (k, v) in flat.index_sets
            spec = serialize_index_set(v)
            for field in ("offsets", "values")
                factor = get(spec, field, nothing)
                factor === nothing || (spec[field] = rename(get(factor_scope, factor, factor)))
            end
            if v.member_factor !== nothing
                factor = v.member_factor
                aliases = _const_factor_aliases((; variables = declarations), factor)
                delete!(aliases, factor)
                spec["member_factor"] = rename(factor)
                if length(aliases) == 1 && !haskey(declarations, factor)
                    spec["member_factor"] = rename(only(aliases))
                elseif !isempty(aliases) && v.kind == "derived" && v.from_faq !== nothing
                    # Each wire entry binds one buffer. The same producer can
                    # feed the renamed buffers without merging their declarations.
                    for alias in sort!(collect(aliases))
                        key = _fresh_export_key!(used, k * ".member_factor")
                        index_sets[key] = merge(spec, Dict("member_factor" => rename(alias)))
                    end
                end
            end
            index_sets[k] = spec
        end
        doc["index_sets"] = index_sets
    end
    if flat.domain !== nothing
        # v0.8.0: single top-level `domain` object shared by the document; a
        # model is spatial via its variable shapes, not a `domain` reference.
        doc["domain"] = serialize_domain(flat.domain)
    end
    return doc
end

"""
    expand_flattened_refs(flat::FlattenedSystem) -> FlattenedSystem

The shared "Expand at your boundary" utility for `FlattenedSystem` consumers
(esm-spec §9.6.4 rule 2, RFC out-of-line-expression-templates §7.7): expand
every surviving `apply_expression_template` reference against the merged
`template_registry`, returning an Expanded copy, bit-identical to the
Expand-at-load image. A no-op when the registry is empty (no references
survived). `flatten` ALWAYS carries references, so a consumer with no template
handling calls this at its entry — the ModelingToolkit `System` constructor does; the
tree-walk build does NOT (it expands at its own entry with site recording).

Expanded positions: the equations, the field initial conditions, every event
expression (conditions, condition triggers, affect right-hand sides), and each
variable's sites (update rules and expression bounds, `_map_variable_sites`)
in all three variable buckets; a bucket with no reference is kept as it is.
The three subset maps (`algebraic_variables`, `brownian_parameters`,
`discrete_parameters`) are re-read from the expanded buckets, so they hold the
same expanded variables.

`memo` is the shared expansion memo (`_expand_model_refs!`'s default):
structurally identical apply sites expand once and share the result. Pass `nothing` for the
per-site re-expansion. Sharing is safe here for the same reason it is in
`_expand_model_refs!` — the expanded set becomes a DAG, which is what interning
would produce one pass later anyway.

Not for build or analysis paths: esm-spec §9.6.4 rule 2 says builders,
evaluators and analyses SHOULD NOT expand references (they analyse and compile
each template once). This is an explicit expansion utility for tools and
interchange.
"""
function expand_flattened_refs(
        flat::FlattenedSystem;
        memo::Union{_ExpandMemo, Dict{Tuple{String, String}, OpExpr}} = _ExpandCache()
    )::FlattenedSystem
    memo = _expand_cache(memo)
    reg = flat.template_registry
    isempty(reg) && return flat
    # Expansion rewrites inside each contribution (esm-libraries-spec §4.7.5): a
    # reference whose body is a sum expands into terms that all inherit the
    # contribution's origins.
    expand = e -> _expand_expr_refs(e, reg, nothing, memo)
    neweqs, newcontribs = _rewrite_flat_equations(expand, flat)
    states = _map_variable_sites(expand, flat.state_variables)
    params = _map_variable_sites(expand, flat.parameters)
    observeds = _map_variable_sites(expand, flat.observed_variables)
    return FlattenedSystem(
        flat; equations = neweqs, equation_contributions = newcontribs,
        state_variables = states, parameters = params, observed_variables = observeds,
        algebraic_variables = _resubset(flat.algebraic_variables, states, observeds),
        brownian_parameters = _resubset(flat.brownian_parameters, params),
        discrete_parameters = _resubset(flat.discrete_parameters, params),
        field_ics = Pair{String, ASTExpr}[name => expand(e) for (name, e) in flat.field_ics],
        continuous_events = _map_event_exprs(expand, flat.continuous_events),
        discrete_events = _map_event_exprs(expand, flat.discrete_events)
    )
end

# `flat` with every template reference renamed through `renames` (old => new),
# in each expression site `expand_flattened_refs` rewrites, its initialization
# equations, and its field initial conditions.
function _rename_flat_refs(flat::FlattenedSystem, renames::AbstractDict{String, String})
    isempty(renames) && return flat
    f = e -> _rename_expr_apply_refs(e, renames)
    neweqs, newcontribs = _rewrite_flat_equations(f, flat)
    return FlattenedSystem(
        flat; equations = neweqs, equation_contributions = newcontribs,
        state_variables = _map_variable_sites(f, flat.state_variables),
        parameters = _map_variable_sites(f, flat.parameters),
        observed_variables = _map_variable_sites(f, flat.observed_variables),
        field_ics = Pair{String, ASTExpr}[name => f(e) for (name, e) in flat.field_ics],
        continuous_events = _map_event_exprs(f, flat.continuous_events),
        discrete_events = _map_event_exprs(f, flat.discrete_events),
        initialization_equations = _map_equation_sides(f, flat.initialization_equations)
    )
end

# The §6.3.1 subset maps re-read from their parents after a pass rewrote the
# parents' variables, so a subset never holds a stale copy.
_resubset(subset::OrderedDict{String, ModelVariable}, parents::OrderedDict{String, ModelVariable}...) =
    _in_document_order(Set{String}(keys(subset)), parents...)
