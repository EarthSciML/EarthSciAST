# ============================================================
# The document passes on a prepared run (esm-libraries-spec §2.5.14)
# ============================================================
#
# A document pass rewrites the flattened system every build route compiles,
# before any compiler sees it. The passes that rewrite expressions node by node
# (`power_lowering`, then `simplification`) run here, in registry order, on
# the flattened system of every prepared run; `projection_pushdown` desugars
# the document earlier, at load (pushdown_rewrite.jl).

# `flat` with `f` applied to every expression a build compiles — inside every
# contribution of every equation, each right-hand side rebuilt from its list so
# no rewrite acts across a contribution boundary (esm-libraries-spec §4.7.5) —
# and `body_f` to the JSON body of every operator definition of its template
# registry, once per definition (a reference stays a reference).
function _map_flattened_expressions(f, body_f, flat::FlattenedSystem)
    equations, contributions = _rewrite_flat_equations(f, flat)
    registry = OrderedDict{String, Any}()
    for (name, body) in flat.template_registry
        registry[name] = body_f(body)
    end
    guesses = OrderedDict{String, Any}(
        k => (g isa ASTExpr ? f(g) : g) for (k, g) in flat.guesses
    )
    return FlattenedSystem(
        flat;
        equations = equations,
        equation_contributions = contributions,
        initialization_equations = _map_equation_sides(f, flat.initialization_equations),
        field_ics = Pair{String, ASTExpr}[name => f(rhs) for (name, rhs) in flat.field_ics],
        guesses = guesses,
        continuous_events = _map_event_exprs(f, flat.continuous_events),
        discrete_events = _map_event_exprs(f, flat.discrete_events),
        state_variables = _map_variable_sites(f, flat.state_variables),
        parameters = _map_variable_sites(f, flat.parameters),
        observed_variables = _map_variable_sites(f, flat.observed_variables),
        template_registry = registry,
    )
end

# The expression-rewriting document passes, in registry order, each with the
# function from a flattened system to the rewritten system and its count.
const _FLAT_DOCUMENT_PASSES = (
    "power_lowering" => _lower_powers_flattened,
    "simplification" => _simplify_flattened,
)

# `prep` with the document passes the open build runs applied, when none has
# run on `prep` already (a prepared run handed back to `_prepare_run`). The
# prepared run records how often each pass that ran fired.
function _document_passes_prepared(prep::PreparedRun)
    prep.document_passes === nothing || return prep
    switches = _pass_switches_now()
    flat = prep.flat
    fired = Dict{String, Int}()
    for (name, pass) in _FLAT_DOCUMENT_PASSES
        _pass_on(switches, name) || continue
        flat, fired[name] = pass(flat)
    end
    isempty(fired) && return prep
    return PreparedRun(flat, prep.coordinates, prep.solver, prep.coupling_reads, prep.file, fired)
end
