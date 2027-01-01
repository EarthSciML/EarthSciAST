"""The resolved system every array compiler starts from.

:func:`prepare_system` turns a flattened system and its data into a
:class:`PreparedSystem`: shapes, state layout, ordered equations, bound
parameters and arrays, index sets materialized by value invention, and the
plan of the initial state. It stops before the first evaluation of an ordinary
expression, so what it returns does not depend on how a compiler evaluates one.
"""

from __future__ import annotations

from collections.abc import Callable, Collection, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any

import numpy as np

from .classification import _derivative_targets, index_set_extent
from .errors import MissingDataError, MissingInitialValueError
from .esm_types import Expr, ExprNode
from .faq_body_arrays import read_body_arrays
from .flatten import (
    FlattenedEquation,
    FlattenedSystem,
    _integrated_state_names,
    infer_variable_shapes,
    normalize_indexed_definitions,
)
from .index_alignment import axis_sizes, promoted_axes
from .numpy_interpreter import ragged_factor_scope
from .precision import (
    binary32_keys,
    effective_element_types,
    first_inexact,
    refuse_inexact_key,
    round_declared,
)
from .recurrence_group import stacked_element_types
from .shared_expressions import SharedExpressions
from .shape_cover import operand_shapes
from .system_resolution import (
    _algebraically_defined_states,
    _align_named_operands,
    _aligned_ic_rhs,
    _assert_driver_equations_are_appliable,
    _assert_no_unsolved_algebraic_constraint,
    _bare_index_definition_rhs,
    _collect_algebraic_substitutions,
    _const_array_observed_names,
    _const_input_boundaries,
    _detect_value_invention_states,
    _differentiated_lhs_target,
    _feed_back_vi_members,
    _fetch_gated_providers,
    _frontdoor_extents_and_members,
    _gated_alias_claims,
    _initial_condition_bindings,
    _order_observed_equations,
    _plan_initialization_system,
    _refuse_unalignable_arrays,
    _refuse_unsized_scalar_broadcast,
    _resolve_index_set_shape,
    _state_field_value,
    _substitute_algebraic,
    _var_index_sets,
    ic_start_reads,
)
from .simulation_common import (
    _resolve_override,
    check_inline_array_shape,
    coerce_inline_array,
    dotted_suffixes,
    flat_namespace_scope,
    is_inline_array_value,
    resolve_override_raw,
)
from .sympy_bridge import SimulationError
from .value_invention import _vi_lhs_base


@dataclass
class PreparedSystem:
    """A flattened system with its names, shapes and data resolved."""

    flat: FlattenedSystem
    #: Extents by variable: inferred, then lifted, then declared.
    shapes: dict[str, tuple[int, ...]]
    #: The integrated states, in layout order.
    state_names: list[str]
    #: Observeds, and the states an algebraic equation defines.
    observed_names: set[str]
    #: Each state's slots in the row-major state vector.
    state_layout: dict[str, slice]
    total_size: int
    #: The equations that are neither an observed's nor an initial value, as
    #: ``flat`` has them: each with the terms it is the sum of and their origins.
    source_equations: list[FlattenedEquation]
    #: Derivative equations, after alignment and algebraic elimination.
    driver_equations: list[FlattenedEquation]
    #: Observed definitions in dependency order, recurrence groups stacked.
    ordered_observed: list[tuple[str, Expr]]
    #: Scalar parameter values by flattened name and unambiguous bare alias.
    param_values: dict[str, float]
    #: The parameters of ``param_values`` that had a default or an override; the
    #: others hold a 0.0 stand-in.
    supplied_params: frozenset[str]
    #: Shaped parameters, caller arrays and sampled forcing.
    input_arrays: dict[str, np.ndarray]
    #: Inputs that stay arrays even with one element.
    axis_valued_input_names: frozenset[str]
    #: Inputs that are fixed for the whole run.
    const_input_names: frozenset[str]
    const_array_boundaries: Mapping[str, Sequence[str]]
    #: Inputs replaced at a cadence boundary.
    refreshable_inputs: frozenset[str]
    #: The shaped parameters a caller may give another value without a new build.
    array_parameters: frozenset[str]
    #: Ragged factor name -> the variable that backs it.
    factor_scope: dict[str, str]
    #: Variable -> its declared index set, for one-dimensional variables.
    var_index_sets: dict[str, str]
    #: Variable -> the index sets of its axes.
    var_axes: dict[str, tuple[str, ...]]
    #: What is known of the axes of an operand (:func:`.shape_cover.operand_shapes`).
    operands: Mapping[str, Sequence[str]]
    #: Variable -> its effective ``element_type``. Empty when all are binary64.
    element_types: dict[str, str]
    #: The binary32 variables whose value reaches an equality or a join key.
    narrow_keys: frozenset[str]
    #: Other binary32 inputs and literals that rounding changed, with a value it changed.
    inexact_inputs: dict[str, float]
    #: Extents and members of the derived index sets.
    derived_extents: dict[str, int]
    vi_members: dict[str, np.ndarray]
    #: States that only name a derived set's members; not integrated.
    value_invention_names: set[str]
    #: ``ic`` equations of array targets and of scalar targets.
    field_ics: list[tuple[str, Expr]]
    scalar_ics: list[tuple[str, Expr]]
    #: ``(plan, supplied algebraic positions)`` of the initialization system.
    init_plan: tuple[Any, set[int]] | None
    #: The declared defaults in the state layout, NaN where there is none.
    default_state: np.ndarray
    states_without_default: list[str]
    #: The caller's initial values, as given.
    initial_conditions: dict[str, Any]
    #: The start of the run, and the arrays and policies an ``ic`` reads there.
    ic_time: float
    ic_inputs: dict[str, np.ndarray]
    ic_boundaries: dict[str, Sequence[str]]
    #: Equal expressions of this system as one object, for a compiler that
    #: remembers what it did by the identity of a node.
    expressions: SharedExpressions = field(default_factory=SharedExpressions, repr=False)

    @property
    def narrow_states(self) -> np.ndarray:
        """Which elements of the state are stored in binary32."""
        narrow = np.zeros(self.total_size, dtype=bool)
        for name in self.state_names:
            narrow[self.state_layout[name]] = self.element_types.get(name) == "Float32"
        return narrow

    def supplied_initial_values(self) -> Iterator[tuple[int | slice, float | np.ndarray]]:
        """The caller's initial values as ``(position or slice, value)`` pairs."""
        return _initial_condition_bindings(
            self.state_layout, self.shapes, self.state_names, self.initial_conditions
        )


def refuse_unset_states(prepared: PreparedSystem, y0: np.ndarray) -> None:
    """Refuse an ODE state nothing gave a starting value, and zero in ``y0`` the
    cells of the others that are still unset."""
    flat = prepared.flat
    no_default = prepared.states_without_default
    state_layout = prepared.state_layout
    # Only an ODE state needs a starting value; an unknown the build solves for
    # or eliminates takes it from its definition.
    # A state some of whose cells were set is not refused: the cells left over
    # are layout (a grid widened past the cells the document names), and keep
    # the 0.0 they always had.
    ode = set().union(*(_derivative_targets(eq.lhs) for eq in flat.equations))
    unset = [n for n in no_default if n in ode and np.isnan(y0[state_layout[n]]).all()]
    if unset:
        raise MissingInitialValueError(unset)
    for n in no_default:
        seg = y0[state_layout[n]]
        seg[np.isnan(seg)] = 0.0


def _array_parameters(
    flat: FlattenedSystem, arrays: Mapping[str, Any], wanted: bool | Collection[str]
) -> frozenset[str]:
    """The shaped parameters with a value and no ``update`` that ``wanted`` asks for
    (API_SPEC §5.8). Refuses a name that is none."""
    if wanted is False:
        return frozenset()
    found = {
        name
        for name, variable in flat.parameters.items()
        if variable.shape and not variable.update and name in arrays
    }
    if wanted is True:
        return frozenset(found)
    for name in wanted:
        if name not in found:
            raise SimulationError(
                f"`runtime_array_parameters` names '{name}', which is not a shaped parameter "
                "with a value and no `update` in this system (API_SPEC §5.8)"
            )
    return frozenset(wanted)


def resolve_driver_equations(
    equations: list[FlattenedEquation],
    var_axes: dict[str, tuple[str, ...]],
    operands: Mapping[str, Sequence[str]],
    flat: FlattenedSystem,
) -> list[FlattenedEquation]:
    """``equations`` with their named operands aligned, and the variables that a
    simple ``v[i] = <body>`` among them defines replaced by that body."""
    aligned, _ = _align_named_operands(
        equations, [], var_axes, axis_sizes(flat.index_sets), operands
    )
    remaining, eliminated = _collect_algebraic_substitutions(aligned)
    if not eliminated:
        return remaining
    return [
        FlattenedEquation(
            lhs=_substitute_algebraic(eq.lhs, eliminated),
            rhs=_substitute_algebraic(eq.rhs, eliminated),
            source_system=eq.source_system,
        )
        for eq in remaining
    ]


def prepare_system(
    flat: FlattenedSystem,
    parameters: dict[str, float],
    initial_conditions: dict[str, float],
    loader_arrays: dict[str, np.ndarray] | None = None,
    static_cache: dict[str, Any] | None = None,
    gated_providers: dict[str, Any] | None = None,
    sample_time: float = 0.0,
    build_only: bool = False,
    start_time: float | None = None,
    ic_start_samples: Callable[[set[str]], dict[str, np.ndarray]] | None = None,
    refreshable_inputs: frozenset[str] = frozenset(),
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    runtime_array_parameters: bool | Collection[str] = False,
) -> PreparedSystem:
    """Resolve ``flat`` and its data. The arguments are those of
    :func:`~earthsci_ast.simulation_array._build_numpy_rhs`, which documents
    them, and ``runtime_array_parameters``, which says which shaped parameters are
    :attr:`~PreparedSystem.array_parameters`: all, none, or the ones it names."""
    flat = read_body_arrays(normalize_indexed_definitions(flat))
    shapes = infer_variable_shapes(flat)
    # Prefer the concrete grid shapes assigned by the pointwise lift (esm-spec
    # §10.5). A lifted species' own operator makearray reads offset cells
    # (``index(sp, i+1, j)``) that would otherwise widen the index-use-inferred
    # extent past the true grid; the lift's recorded extent is authoritative.
    if flat.lifted_shapes:
        shapes.update(flat.lifted_shapes)
    # Declared-shape resolution (esm-spec §11): a variable's declared ``shape``
    # (index-set names) is authoritative over usage inference — a whole-array
    # ``D(SST)`` never index-uses SST, so inference alone collapses it to a
    # scalar. Resolve each declared shape against the index-set registry so the
    # array variable gets its true per-cell extent (ocean_cells → 3).
    #
    # STATES **and** OBSERVEDS: §6.3 gives every variable role the same `shape`
    # field and says nothing that makes it authoritative for one role only, and
    # a whole-array observed body (``flux = k * theta``, no ``index`` anywhere)
    # under-reports through usage inference exactly the way a whole-array state
    # does. This is also the authority ``problem._declares_resolvable_shape``
    # routes on, so routing and layout now read the SAME resolver over the SAME
    # roles — a declared shape that sends a document to this pathway is a
    # declared shape this pathway then honours. Parameters are excluded: a
    # shaped parameter is bound from its inline array data / loader slice
    # below, not laid out from `shapes`.
    var_axes = promoted_axes(flat)
    for _varmap in (flat.state_variables, flat.observed_variables):
        for _name, _var in _varmap.items():
            _decl = getattr(_var, "shape", None)
            if _decl is None and _name in flat.observed_variables:
                _decl = var_axes.get(_name)
            if _decl:
                _res = _resolve_index_set_shape(_decl, flat.index_sets)
                if _res is not None:
                    shapes[_name] = _res
    # Value-invention states (candidate-set membership) are materialized at setup
    # and DROPPED from the ODE (RFC §5.3 / §6.1).
    vi_var_names = _detect_value_invention_states(flat)
    # An unknown filed as a state but DEFINED by a bare-LHS equation (`x ~ body`,
    # no derivative anywhere) is algebraic, not integrated: esm-spec §6.3.1 makes
    # the bare-variable-LHS equation the thing that defines an observed. Left in
    # `state_names` such a name holds an ODE slot nothing writes — the per-step
    # driver has no case for a bare LHS — so it would sit at its declared default
    # for the whole run while its defining equation reached nothing (issue #425).
    # Reclassifying it as an observed is the normalization Julia's tree-walk makes
    # before it builds (`algebraic_states_to_observeds`): the definition is
    # materialized in dependency order each step and reported under its own name,
    # which is also how the SymPy pathway recovers it, so the three bindings
    # answer alike.
    alg_state_names = _algebraically_defined_states(flat, vi_var_names)
    # A second whole definition that determines an otherwise-undefined unknown is
    # an algebraic constraint, and this interpreter has no elimination pass to
    # solve one. Checked after the reclassification above, because that is what
    # settles which unknowns have a definition at all.
    _assert_no_unsolved_algebraic_constraint(flat, vi_var_names)
    state_names = [
        n
        for n in _integrated_state_names(flat)
        if n not in vi_var_names and n not in alg_state_names
    ]
    observed_names: set[str] = set(flat.observed_variables.keys()) | alg_state_names
    # Keep the CALLER's dict identity (when given): the pushdown hooks below
    # merge derived member-factor / gated-fetch arrays into this registry, and
    # `prepare` reads them back through the same object for its inspection fill.
    loader_arrays = {} if loader_arrays is None else loader_arrays
    # Refresh mutates the provider registry between builds. Keep generated
    # aliases in this segment's own scope so the next build sees fresh data
    # and never mistakes an old alias for an independent fixed array.
    if refreshable_inputs:
        loader_arrays = dict(loader_arrays)

    # Layout: concatenate every state variable's flattened payload.
    state_layout: dict[str, slice] = {}
    offset = 0
    for name in state_names:
        shape = shapes.get(name, ())
        size = int(np.prod(shape)) if shape else 1
        state_layout[name] = slice(offset, offset + size)
        offset += size
    total_size = offset

    if total_size == 0 and not vi_var_names and not build_only:
        # A model whose ONLY states are value-invention producers (the pushdown
        # rewrite's generated member set) is a legitimate pure build-time
        # relational model: the build proceeds with an empty state vector so
        # `prepare` can evaluate its observed graph (integrating it is
        # meaningless and `simulate` still has nothing to integrate).
        #
        # `build_only` extends that to a model with NO states at all — a static
        # evaluation whose whole content is its observed graph over loaded
        # parameters (`system_kind: "nonlinear"`, `equations: []`). `prepare`
        # sets it, because evaluating such a graph is exactly what `prepare` is
        # for; `simulate` leaves it false, because it really does have nothing
        # to integrate.
        raise SimulationError("Flattened system has no state variables to integrate")

    # Partition equations: an observed assignment is ``name = <body>`` whose
    # LHS is an observed variable name (flatten lowers each observed's
    # `expression` to such an equation). These are materialized into the eval
    # context in dependency order BEFORE the state derivatives each RHS call,
    # so an observed `area = sum_product FAQ(...)` and the observeds it reads
    # are available when `D(tracer) = -area·tracer` evaluates. Everything else (state ODEs,
    # algebraic constraints) flows through the existing driver path.
    observed_eqs: list[tuple[str, Expr]] = []
    source_equations: list[FlattenedEquation] = []
    # ``ic`` equations (esm-spec §11.4): the LHS is an ``ic`` op naming a state
    # and the RHS is its initial value. These are NOT ODE drivers — they fold
    # into u0 at build time (below), so route them out by the TARGET's rank:
    #   * an ARRAY / lifted target (§11.4.1) carries a per-cell FIELD RHS and is
    #     folded once the grid shape is known (``_fold_field_ics``);
    #   * a 0-D target carries a SCALAR RHS (§11.4 "A 0-D component's `ic` RHS
    #     is a scalar") and is const-folded in the parameter scope.
    # The 0-D branch used to be missing entirely: a scalar ``ic`` fell through
    # to the driver path, where ``_apply_equation_to_dy`` recognizes an ``ic``
    # LHS as an intentional no-op, so the equation was dropped and the state
    # silently started at its declared ``default``. Nothing warned, because the
    # no-op is deliberate for the ARRAY case whose value has already been
    # folded.
    # The initial conditions arrive on `flat.field_ics`, not in `flat.equations`:
    # flatten classifies them out (esm-libraries-spec §4.7.5 step 4) so the
    # equation list is a right-hand side and nothing else. Split by TARGET SHAPE,
    # which is what decides whether the value is folded per grid cell or as a
    # scalar; the resolved `shapes` map is only available here, which is why the
    # split is not done in flatten.
    field_ic_eqs: list[tuple[str, Expr]] = []
    scalar_ic_eqs: list[tuple[str, Expr]] = []
    for _target, _rhs in flat.field_ics:
        if shapes.get(_target):
            field_ic_eqs.append(
                (_target, _aligned_ic_rhs(_target, _rhs, var_axes, flat.index_sets))
            )
        else:
            scalar_ic_eqs.append((_target, _rhs))
    for eq in flat.equations:
        # Value-invention state assignments (distinct candidate-set
        # membership) are materialized at setup, not integrated.
        _base = _vi_lhs_base(eq.lhs)
        if _base is not None and _base in vi_var_names:
            continue
        if isinstance(eq.lhs, str) and eq.lhs in observed_names:
            observed_eqs.append((eq.lhs, eq.rhs))
        elif (
            isinstance(eq.lhs, ExprNode)
            and eq.lhs.op == "index"
            and _base is not None
            and _base in observed_names
        ):
            observed_eqs.append((_base, _bare_index_definition_rhs(_base, eq.lhs, eq.rhs, flat)))
        else:
            source_equations.append(eq)
    # The working precision of each variable (esm-spec §11.3.1).
    element_types = effective_element_types(flat)
    ordered_observed = _order_observed_equations(
        observed_eqs, observed_names, element_types, flat=flat
    )
    element_types = {**element_types, **stacked_element_types(ordered_observed, element_types)}
    for name, rhs in ordered_observed:
        var = flat.observed_variables.get(name)
        value = rhs.value if isinstance(rhs, ExprNode) and rhs.op == "const" else rhs
        boolean_literal = isinstance(rhs, ExprNode) and rhs.op in ("true", "false")
        if var is not None and (isinstance(value, (int, float)) or boolean_literal):
            _refuse_unsized_scalar_broadcast(name, var.shape, flat.index_sets)

    sizes = {
        name: extent
        for name, entry in flat.index_sets.items()
        if (extent := index_set_extent(entry)) is not None
    }
    operands = operand_shapes(flat, sizes, var_axes)

    def refuse_unalignable(name: str, lhs: Expr, rhs: Expr) -> None:
        _refuse_unalignable_arrays(
            name, lhs, rhs, shapes.get(name), flat.index_sets, sizes, operands
        )

    for name, rhs in ordered_observed:
        refuse_unalignable(name, name, rhs)
    for eq in source_equations:
        target = _differentiated_lhs_target(eq.lhs)
        if target is not None:
            refuse_unalignable(target, eq.lhs, eq.rhs)

    # Index-set NAME alignment (esm-spec §4.3; issue #100). Runs BEFORE the
    # algebraic elimination and the compile below so the substituted/compiled
    # trees already carry the aligned operands.
    _, ordered_observed = _align_named_operands(
        [], ordered_observed, var_axes, axis_sizes(flat.index_sets), operands
    )
    working_equations = resolve_driver_equations(source_equations, var_axes, operands, flat)

    # Every equation that survives to the per-step driver must actually reach a
    # slot of ``dy``; one that does not leaves its target frozen and the run
    # reports the initial value as the trajectory (esm-spec §9.6.6).
    _assert_driver_equations_are_appliable(working_equations, state_layout)

    # Parameter resolution: overrides win over defaults.
    #
    # A SHAPED parameter may carry its value as INLINE ARRAY DATA — a row-major
    # nested JSON array on its `default` or in a test's `parameter_overrides`
    # (esm-spec §6.3 / §6.6.2). That value is a whole column, not a float, so it
    # is bound on the ARRAY channel (`loader_arrays`, which reaches the
    # interpreter as `input_arrays`) rather than in the scalar `param_values`
    # map: `_resolve_symbol` consults `input_arrays` BEFORE `param_values`, so a
    # bare read of the name yields the column and `index(p, k)` gathers a cell.
    # `setdefault` keeps a provider-fed array of the same name authoritative —
    # loaded data beats a document default, matching the caller-wins direction
    # the Rust `vi_factor_arrays` overlay takes.
    #
    # A SCALAR on a shaped parameter takes the SAME channel, BROADCAST over the
    # declared grid: esm-spec §6.3 gives it the same meaning ("the one value
    # applies to every element"), and only the array channel can express that.
    # Left in `param_values` alone the name resolves to a float, so `index(p, k)`
    # raises "index applied to scalar value" and a whole-array read has the wrong
    # rank — which is the shaped-UNKNOWN rule (one scalar `default` seeds every
    # cell of the state vector) simply not applied to the parameter side
    # (EarthSciML/EarthSciAST#219). It stays in `param_values` too, so the
    # §6.6.5 build-time SCALAR scope keeps resolving it.
    #
    # Register bare aliases only when they are unambiguous and do not collide
    # with an existing name. Both scalar and array aliases can escape the build
    # into the scope of §6.6.5 references.
    _all_names = set(flat.state_variables) | set(flat.observed_variables) | set(flat.parameters)
    gated_claims = _gated_alias_claims(gated_providers or {}, _all_names)
    # Match the names the deferred fetch will actually publish. A shared
    # alias is usable only if a provider owns that exact key.
    gated_array_names = {
        name for name, providers in gated_claims.items() if len(providers) == 1 or name in providers
    }
    _bare_owners: dict[str, list[str]] = {}
    for _n in flat.parameters:
        _bare_owners.setdefault(_n.rsplit(".", 1)[-1], []).append(_n)
    param_values: dict[str, float] = {}
    supplied_params: set[str] = set()
    param_array_names: set[str] = set()
    # Inline arrays over an axis whose extent the build materializes (a
    # `derived` set): checked against the shape once that extent is known.
    unsized_inline_arrays: list[tuple[str, np.ndarray, Any, str]] = []
    # §5.5.5 binds supplied snapshots and authored shaped defaults as const
    # arrays. A cadence-driven field stays refreshable even with a default.
    const_param_names = {
        name for name, arr in loader_arrays.items() if arr.ndim and name not in refreshable_inputs
    }

    def _bind_param_array(name: str, arr: np.ndarray, alias: str | None) -> None:
        if name not in loader_arrays and name not in refreshable_inputs:
            const_param_names.add(name)
        bound = loader_arrays.setdefault(name, arr)
        param_array_names.add(name)
        if alias is not None:
            if alias not in loader_arrays and name in const_param_names:
                const_param_names.add(alias)
            loader_arrays.setdefault(alias, bound)
            param_array_names.add(alias)

    # The whole flattened parameter set: §6.6.2 rule 2 resolves a key FORWARD to
    # the single name it designates, so a key that exactly names one parameter is
    # never also read as a more-qualified spelling of another.
    known_params = set(flat.parameters)
    # esm-spec §6.6.2 rule 2 validates a key's LEADING segments against the
    # document's component / subsystem scope, so a typo'd qualifier is reported
    # rather than silently discarded down to a suffix match.
    param_namespaces = flat_namespace_scope(flat)
    for pname, pvar in flat.parameters.items():
        bare = pname.rsplit(".", 1)[-1]
        alias = (
            bare
            if bare != pname and bare not in _all_names and len(_bare_owners[bare]) == 1
            else None
        )
        raw = resolve_override_raw(
            pname, parameters, pvar.default, known=known_params, namespaces=param_namespaces
        )
        if is_inline_array_value(raw):
            decl = getattr(pvar, "shape", None)
            want = (
                _resolve_index_set_shape(decl, flat.index_sets, derived_extents=None)
                if decl
                else None
            )
            # esm-spec §6.6.2 rule 3 admits EVERY dotted suffix of the
            # flattened name, not just its trailing segment, so `sub.g` names
            # `P.sub.g` as surely as `g` does.
            origin = (
                "parameter_overrides"
                if (pname in parameters or any(s in parameters for s in dotted_suffixes(pname)))
                else "default"
            )
            arr = coerce_inline_array(pname, raw, want, origin=origin)
            if decl and want is None:
                unsized_inline_arrays.append((pname, arr, decl, origin))
            _bind_param_array(pname, arr, alias)
            continue
        val = _resolve_override(
            pname, parameters, pvar.default, known=known_params, namespaces=param_namespaces
        )
        param_values[pname] = val
        if alias is not None:
            param_values[alias] = val
        if raw is not None:
            supplied_params.add(pname)
        decl = getattr(pvar, "shape", None)
        want = (
            _resolve_index_set_shape(decl, flat.index_sets, derived_extents=None) if decl else None
        )
        # Only a value the document or the caller actually SUPPLIED is broadcast.
        # ``_resolve_override`` substitutes 0.0 for a missing or non-numeric
        # ``default`` (the same substitution the scalar ``param_values`` binding
        # has always made), and filling the whole grid with that stand-in would
        # turn "this shaped parameter has no value yet" — a name a forcing buffer
        # or an `update` is meant to fill — into a silent column of zeros. Rust
        # (`lower_inline_array_parameters` skips a `None` default) and Julia
        # (`scalar === nothing` skips) both leave such a name alone.
        supplied = isinstance(raw, (int, float)) and not isinstance(raw, bool)
        if supplied and not want:
            array_bound = pname in loader_arrays and np.ndim(loader_arrays[pname]) > 0
            if not array_bound and pname not in gated_array_names:
                _refuse_unsized_scalar_broadcast(pname, decl, flat.index_sets)
        if want and supplied:
            # esm-spec §6.3 broadcast. A shape that does not resolve (an
            # unmaterialized derived set) has no extent to fill, so the name
            # keeps its scalar binding and the build's own extent checks report
            # any real disagreement.
            arr = np.full(tuple(want), float(val), dtype=float)
            _bind_param_array(pname, arr, alias)

    # Keyed-factor scope (esm-spec §5.4 / RFC §5.2): a RAGGED index set's
    # `offsets`/`values` keyed factors bind by BARE name in the model scope, but
    # flattening prefixes every variable with its owning component path while
    # the document-scoped registry keeps the authored bare name. Resolve each
    # bare factor name against the flattened variable scope ONCE at build —
    # exact name wins, else the unique dot-suffix match at the shallowest
    # namespace depth (the model's own re-exposed alias, not the mounted
    # subsystem's original); genuine ambiguity keeps the bare name so the
    # existing unresolved-symbol error surfaces. Mirrors the Julia tree-walk
    # `_factor_scope`. Empty (byte-identical) without ragged index sets.
    factor_scope = ragged_factor_scope(
        flat.index_sets,
        list(flat.state_variables) + list(flat.observed_variables) + list(flat.parameters),
    )
    # Declared 1-D index-set axis per variable — the table a §5.5.6 overlap gate
    # resolves its envelope factors through (numpy_interpreter._overlap_env_sym).
    var_index_sets = _var_index_sets(flat)
    # Data rounds once, where it enters (esm-spec §11.3.1). A key must survive that.
    aliases = {alias: owners[0] for alias, owners in _bare_owners.items() if len(owners) == 1}
    narrow_keys = binary32_keys(flat, element_types)
    inexact_inputs: dict[str, float] = {}

    def check_exactness(name: str, value: Any) -> None:
        if element_types.get(name) != "Float32":
            return
        if name in narrow_keys:
            refuse_inexact_key(name, value)
        elif (lost := first_inexact(value)) is not None:
            inexact_inputs.setdefault(name, lost)

    def round_on_entry(arrays: dict[str, Any], *others: dict[str, Any]) -> None:
        for values in (arrays, *others):
            for name in sorted(values):
                check_exactness(aliases.get(name, name), values[name])
            round_declared(values, element_types, aliases)

    for name, definition in ordered_observed:
        literal: Any = definition
        if isinstance(definition, ExprNode) and definition.op == "const":
            literal = definition.value
        if isinstance(literal, (int, float, list)):
            check_exactness(name, literal)
    round_on_entry(loader_arrays, param_values)

    # Value-invention front-door (RFC §5.3 / §6.1): materialize the
    # derived-index-set extents ONCE here through the relational engine, so a
    # ``kind:"derived"`` set resolves to its dense extent ``[1, n]``. Runs BEFORE
    # the observed hoist so the observeds that range over a derived set (which
    # ride it) can resolve it. These inputs (index sets, params, shapes, layout)
    # are fixed for the run, so a cadence-segmented rebuild reuses them from
    # ``static_cache`` rather than re-running the producers every segment.
    if static_cache is not None and "derived_extents" in static_cache:
        derived_extents = static_cache["derived_extents"]
        vi_members = static_cache.get("vi_members", {})
    else:
        derived_extents, vi_members = _frontdoor_extents_and_members(
            flat,
            ordered_observed,
            param_values,
            shapes,
            state_layout,
            total_size,
            factor_scope,
            loader_arrays,
            const_array_boundaries,
            element_types,
            const_param_names,
        )
        if static_cache is not None:
            static_cache["derived_extents"] = derived_extents
            static_cache["vi_members"] = vi_members
    # esm-spec §6.3: an inline array over an axis known only at build is
    # refused here, with the code validate() gives a load-time mismatch, before
    # any evaluator gathers from it.
    for pname, arr, decl, origin in unsized_inline_arrays:
        want = _resolve_index_set_shape(decl, flat.index_sets, derived_extents)
        if want is not None:
            check_inline_array_shape(pname, arr, want, origin=origin)

    # ---- Phase 3 pushdown hook 1: value-invention MEMBERS fed back as const
    # factors. A `kind:"derived"` index set naming a `member_factor` gets that
    # model parameter filled with the set's materialised member ids, so the
    # generated `cell_*[c] = index(F, index(member_factor, c))` gathers resolve
    # in the observed hoist below. No-op without such a set.
    _all_var_names = (
        list(flat.state_variables) + list(flat.parameters) + list(flat.observed_variables)
    )
    # Names both hooks bind are DECLARED axis-valued (a member-factor feedback
    # vector spans its derived set; a gated slab spans the gate's axes), so the
    # bare-reference scalarisation in ``_resolve_symbol`` must not collapse
    # them when a derived set materialises exactly ONE member (size-1 array).
    # A SHAPED parameter's inline column (above) is DECLARED axis-valued: its
    # extent is an index set by declaration, so a one-element column must stay an
    # ndarray rather than being scalarised by the bare-reference rule.
    axis_valued_input_names = param_array_names | {
        name for name in loader_arrays if shapes.get(name)
    }
    if vi_members:
        for _k, _v in _feed_back_vi_members(flat.index_sets, vi_members, _all_var_names).items():
            loader_arrays[_k] = _v  # engine-derived: overwrites, like Julia merge!
            axis_valued_input_names.add(_k)

    # ---- Phase 3 pushdown hook 2: gated-provider deferral → post-VI selective
    # fetch. Providers stashed by `prepare` (skipped by its eager const loop)
    # are fetched HERE, pre-sliced to the gating derived set's members, and the
    # compact slabs merged into the const registry under the model-variable
    # aliases their gates name. This is the const-tier dependency edge:
    # value-invention (above) → gated provider sample(selection) → const merge.
    if gated_providers:
        for _k, _v in _fetch_gated_providers(
            gated_providers,
            flat.index_sets,
            vi_members,
            derived_extents,
            float(sample_time),
            _all_var_names,
        ).items():
            loader_arrays[_k] = _v
            axis_valued_input_names.add(_k)
            if _v.ndim and _k not in refreshable_inputs:
                const_param_names.add(_k)
        round_on_entry(loader_arrays)
    axis_valued_names = frozenset(axis_valued_input_names)

    # esm-spec §10.10: a parameter with neither a default nor a supplied value
    # is an error when a problem is built. One no channel above filled would
    # otherwise keep the 0.0 stand-in ``_resolve_override`` binds.
    for pname, pvar in flat.parameters.items():
        if pname in loader_arrays:
            continue
        if getattr(pvar, "distribution", None) is not None:
            continue
        raw = resolve_override_raw(
            pname, parameters, pvar.default, known=known_params, namespaces=param_namespaces
        )
        if raw is None:
            raise MissingDataError(pname, pvar)

    # Initial conditions. A state with no declared default starts as NaN, a
    # marker :func:`refuse_unset_states` reads: a slot nothing then set is
    # refused (esm-spec §11.4), not run from 0.0.
    y0 = np.zeros(total_size, dtype=float)
    no_default: list[str] = []
    for name in state_names:
        default = flat.state_variables[name].default
        if is_inline_array_value(default):
            # A SHAPED unknown's declared `default` may be a row-major nested JSON
            # array (esm-spec §6.3) — the whole initial profile, not a broadcast.
            y0[state_layout[name]] = _state_field_value(
                name, shapes.get(name, ()), default, origin="default"
            )
        elif isinstance(default, (int, float)) and not isinstance(default, bool):
            sl = state_layout[name]
            y0[sl] = float(default)
        else:
            y0[state_layout[name]] = np.nan
            no_default.append(name)
    init_planned = None
    if flat.initialization_equations:
        # Plan over positions before sampling the providers used by its steps.
        overridden: set[int] = set()
        for target, _ in _initial_condition_bindings(
            state_layout, shapes, state_names, initial_conditions
        ):
            if isinstance(target, slice):
                overridden.update(range(target.start, target.stop))
            else:
                overridden.add(target)
        init_planned = _plan_initialization_system(
            flat,
            shapes=shapes,
            state_layout=state_layout,
            field_ic_eqs=[*field_ic_eqs, *scalar_ic_eqs],
            overridden=overridden,
            defaulted={
                p
                for n in state_names
                if n not in no_default
                for p in range(state_layout[n].start, state_layout[n].stop)
            },
            var_axes=var_axes,
        )
    init_steps = init_planned[0].steps if init_planned else []
    # What an `ic` reads is taken at the run's start (esm-spec §11.4.2).
    ic_t0 = float(sample_time if start_time is None else start_time)
    const_array_boundaries = _const_input_boundaries(const_array_boundaries, loader_arrays)
    ic_boundaries = {
        name: const_array_boundaries.get(name, ())
        for name in const_param_names | _const_array_observed_names(ordered_observed)
    }
    ic_data = dict(loader_arrays)
    if ic_start_samples is not None:
        samples = dict(ic_start_samples(ic_start_reads(flat, init_steps)))
        round_on_entry(samples)
        ic_data.update(samples)
    return PreparedSystem(
        flat=flat,
        shapes=shapes,
        state_names=state_names,
        observed_names=observed_names,
        state_layout=state_layout,
        total_size=total_size,
        source_equations=source_equations,
        driver_equations=working_equations,
        ordered_observed=ordered_observed,
        param_values=param_values,
        supplied_params=frozenset(supplied_params),
        input_arrays=loader_arrays,
        axis_valued_input_names=axis_valued_names,
        const_input_names=frozenset(const_param_names),
        const_array_boundaries=const_array_boundaries or {},
        refreshable_inputs=refreshable_inputs,
        array_parameters=_array_parameters(flat, loader_arrays, runtime_array_parameters),
        factor_scope=factor_scope,
        var_index_sets=var_index_sets,
        var_axes=var_axes,
        operands=operands,
        element_types=element_types,
        narrow_keys=narrow_keys,
        inexact_inputs=inexact_inputs,
        derived_extents=derived_extents,
        vi_members=vi_members,
        value_invention_names=vi_var_names,
        field_ics=field_ic_eqs,
        scalar_ics=scalar_ic_eqs,
        init_plan=init_planned,
        default_state=y0,
        states_without_default=no_default,
        initial_conditions=initial_conditions,
        ic_time=ic_t0,
        ic_inputs=ic_data,
        ic_boundaries=ic_boundaries,
    )
