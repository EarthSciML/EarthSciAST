"""
Coupled system flattening for ESM Format (spec §4.7.5 + §4.7.6).

The flattened representation is the canonical intermediate form between an
EsmFile and any downstream consumer (simulation, graph construction, validation,
solver export). All variables are dot-namespaced by their owning system, and
coupling rules have been resolved into the equation set itself.

This module is the Python equivalent of EarthSciAST.jl/src/flatten.jl.
"""

from __future__ import annotations

import itertools
import warnings
from collections import Counter, OrderedDict
from collections.abc import Callable, Container, Iterable, Iterator, Mapping, Set
from dataclasses import dataclass, field, replace
from functools import partial
from itertools import chain
from typing import Any

from . import compiler as _compiler
from . import op_registry
from ._show import canonical_key
from .classification import (
    DottedTargets,
    _base_name,
    _derivative_targets,
    _op,
    cells_set,
    dotted_targets,
    explicit_initial_condition,
    faq_loop_symbols,
    ic_target,
    in_left_hand_frame,
    index_set_extent,
    indexed_observed_extent_mismatch,
    inlined_unknowns,
    is_initial_condition,
    lhs_targets,
    observed_unknowns,
    ode_states,
    reading_unchanged_models,
)
from .error_handling import (
    ARRAY_SHAPE_MISMATCH,
    CONFLICTING_DERIVATIVE,
    REPEATED_OUTPUT_INDEX,
    VARIABLE_MAP_TRANSFORM_MISSING_FROM,
    ErrorCode,
)
from .errors import EarthSciAstError
from .esm_types import (
    AppliedName,
    ARRAY_OPS,
    AffectEquation,
    CallbackCoupling,
    Connector,
    ContinuousEvent,
    CouplingCouple,
    CouplingEntry,
    DataSource,
    DiscreteEvent,
    Domain,
    Equation,
    EsmFile,
    EventCoupling,
    Expr,
    ExprNode,
    Model,
    OperatorApplyCoupling,
    OperatorComposeCoupling,
    ReactionSystem,
    VariableMapCoupling,
    is_aggregate_op,
    is_named_transform,
)
from .expr_walk import (
    faq_axes,
    fresh_loops,
    index_arg_loop,
    is_reduction,
    iter_children,
    iter_free_names,
    lift_loops,
    map_children,
    walk,
    walk_once,
)

# ``_expand_range`` moved to the dependency-free leaf :mod:`.index_ranges` (so
# :mod:`.numpy_interpreter` can import it at module load instead of via three
# function-local imports that dodged an import cycle). Re-exported here under its
# original name for backward compatibility — ``simulation_array`` and callers in
# this module still import ``_expand_range`` from :mod:`.flatten`.
from .index_alignment import ELEMENTWISE_OPS
from .index_ranges import expand_range as _expand_range
from .index_ranges import makearray_extents
from .json_walk import pointer_token
from .reactions import derive_odes
from .shape_cover import is_data_fed
from .sharing import sharing_is_on
from .mount_lift import MountLiftError
from .placeholder_axes import (
    StateFrame,
    declared_axes,
    inferred_shapes,
    loop_axes,
    placeholder_rank,
)
from .region_cover import Box, lhs_region, same_cells, with_own_loops
from .structural_checks import (
    declared_scoped_members,
    duplicate_component_key_findings,
    judge_record_shapes,
    local_scoped_ref_problem,
    record_shape_findings,
    resolve_in_component,
    unwalkable_name_findings,
    written_records_per_sample,
)
from .substitute import has_var_placeholder, substitute

#: The operator-model placeholder (esm-spec §6.4). A GLOBAL sentinel: it is
#: never namespaced, and it is exempt from ``translate``-endpoint qualification.
PLACEHOLDER_VAR = "_var"

#: The independent TIME variable. A differential taken with respect to anything
#: else names a spatial axis (esm-libraries-spec §4.7.6 step 2).
TIME_VAR = "t"

# ============================================================================
# Errors (spec §4.7.5 + §4.7.6 — names mirror Rust's FlattenError enum
# variants for cross-language error-name parity)
# ============================================================================


class FlattenError(EarthSciAstError):
    """Base class for errors raised during flatten()."""


class ConflictingDerivativeError(FlattenError):
    """Two systems define non-additive equations for the same dependent variable,
    or two explicit initial conditions set the same cell of one unknown
    (esm-spec §11.4.3)."""

    code = CONFLICTING_DERIVATIVE


class CoupleMultiplicativeNoTendencyError(FlattenError):
    """A ``multiplicative`` connector transform targets something with no tendency.

    esm-spec §10.3 and esm-libraries-spec §4.7.2 define ``multiplicative``
    against the target's EXISTING ODE right-hand side. When ``to`` names a
    parameter, an observed, an algebraic unknown, or an undefined name, there is
    no ``D(to)`` to multiply and the operation has no meaning.

    Silently dropping the connector equation -- what this binding did before --
    is the one outcome a coupling mis-specification must not have: the document
    declares a coupling and the flattened system carries no trace of it.

    ``additive`` is refused in the same situation, with
    :class:`CoupleAdditiveNoTendencyError`.
    """

    code = "couple_multiplicative_no_tendency"


class CoupleAdditiveNoTendencyError(FlattenError):
    """An ``additive`` connector transform targets something with no tendency.

    esm-spec §10.3 and esm-libraries-spec §4.7.2 define ``additive`` against the
    target's EXISTING ODE right-hand side, exactly as ``multiplicative``: a
    parameter, an observed, an algebraic unknown or an undefined name has no
    ``D(to)`` to add to, and the term neither creates one nor is dropped.
    """

    code = "couple_additive_no_tendency"


class CoupleReplacementNotAlgebraicError(FlattenError):
    """A ``replacement`` connector transform targets something that is not algebraic.

    ``replacement`` replaces the algebraic value of ``to`` (esm-spec §10.3,
    esm-libraries-spec §4.7.2). A target with a ``D(to)`` equation, a parameter,
    or an undefined name has no algebraic value to replace.
    """

    code = "couple_replacement_not_algebraic"


class OperatorComposeNoMergeError(FlattenError):
    """An ``operator_compose`` entry merged NOTHING (esm-libraries-spec §4.7.1 step 5).

    An entry that matches nothing is indistinguishable from an entry that is not
    there: the operator integrates a private, decoupled system from its own
    defaults, the other system receives no contribution at all, and the only
    evidence is a state count one too high. That is the one outcome a coupling
    mis-specification must not have, so it is refused rather than reported.

    An operator that genuinely contributes only states of its own -- a transport
    operator whose single equation defines its own wind field, say -- says so
    with ``require_match: false``, and is then permitted.
    """

    code = "operator_compose_no_merge"


class OperatorComposeRequireMatchError(FlattenError):
    """An ``operator_compose`` entry declared ``require_match`` and did not match.

    esm-libraries-spec §4.7.1 step 5: ``require_match: true`` says the
    ``systems[1]`` equations are CONTRIBUTIONS and every one of them must land on
    an equation of ``systems[0]``. Step 5 otherwise preserves an unmatched
    equation unchanged, and a PARTIAL shortfall is only a warning by default;
    this is the author's opt-in to make it fatal.

    A PARTIAL match raises here. There is no "some is enough" reading an author
    could rely on: the seven-of-twelve-species case is exactly the defect the
    flag exists to catch.
    """

    code = "operator_compose_require_match_unmatched"


class OperatorComposeAmbiguousBareNameError(FlattenError):
    """A bare-name match unified two STATES and the document did not say which survives.

    esm-libraries-spec §4.7.1 step 3. The bare-name fallback binds ``A.x`` to
    ``B.x`` on the strength of a shared local name alone. When both are state
    variables, each carries its own INITIAL CONDITION, and the merge has to
    delete one of them -- so the choice decides which IC the flattened system
    integrates from. Nothing in the document expresses that choice, and picking
    one silently is how flipping the entry's ``systems`` order came to change the
    answer.

    So it is refused. The author says what they mean with ``translate``, which
    names the surviving spelling outright, or with ``require_match``.

    A match where only ONE side is a state is NOT ambiguous: the other carries no
    initial condition, so the state is the owner and the merge renames onto it.
    """

    code = "operator_compose_ambiguous_bare_name"


class OperatorComposeUnresolvedTranslateError(FlattenError):
    """An ``operator_compose`` ``translate`` endpoint names no declared variable.

    esm-spec §10.2 "Every endpoint names a variable". Ignored, a misspelled
    endpoint would make an entry that matches nothing indistinguishable from one
    that was never written. Checked over the expanded coupling list, so an
    endpoint a ``coupling_import`` substituted is checked too. Not re-exported
    from the package root, for the reason given on
    :class:`VariableMapUnresolvedEndpointError`.
    """

    code = "unresolved_scoped_ref"


class PlaceholderScopeNameTakenError(FlattenError):
    """An operator model has both an unknown that depends on ``_var`` and a
    subsystem whose key is the first segment of a matched state's name, so a path
    below that key could mean the subsystem or an instance scope (esm-spec §6.4,
    "Intermediate equations", point 3)."""

    code = "placeholder_scope_name_taken"


class PlaceholderAxisMissingError(FlattenError):
    """A state an operator model is composed onto lacks an index set that the
    model's ``placeholder`` declares (esm-spec §6.4, "Axes of `_var`")."""

    code = "placeholder_axis_missing"

    def __init__(self, operator: str, state: str, shape: Iterable[str], missing: str) -> None:
        super().__init__(
            f"[{self.code}] the operator model {operator!r} declares `_var` over the index set "
            f"{missing!r}, which the state {state!r} of shape {list(shape)} does not have "
            f"(esm-spec §6.4)."
        )


class PlaceholderLiftError(FlattenError):
    """An equation of an operator model cannot be read per cell of the axes it
    does not use (esm-spec §6.4, "Axes of `_var`"; §4.7)."""

    code = "lift_over_unsupported"


class PlaceholderInstanceAmbiguousError(FlattenError):
    """A reference gives the authored name of an intermediate of an operator model
    that has several instances (esm-spec §6.4, point 5). The message lists them."""

    code = "placeholder_instance_ambiguous"

    def __init__(self, name: str, instances: Iterable[str], where: str) -> None:
        self.name = name
        self.instances = list(instances)
        super().__init__(
            f"[{self.code}] {where} reads {name!r}, an intermediate of an operator model "
            f"that has one instance per matched state (esm-spec §6.4). Name one of them: "
            f"{', '.join(self.instances)}."
        )


class PlaceholderUnknownNotRepeatedError(FlattenError):
    """An operator model composed onto several states has an unknown that depends
    on ``_var`` and is no observed, or an event or update handler that reads or
    sets an intermediate with several instances (esm-spec §6.4, point 7)."""

    code = "placeholder_unknown_not_repeated"


class VariableMapUnresolvedEndpointError(FlattenError):
    """A ``variable_map`` endpoint names nothing the flattened system carries.

    esm-spec §4.6: a scoped reference walks EVERY dot-separated segment, so a
    subsystem endpoint is spelled ``<Model>.<Subsystem>.<name>``. §10.4: the
    entry binds ``to`` to ``from``, which presupposes that both resolve.

    Both halves used to fail SILENTLY, and each fails differently. A ``to``
    that resolves to no parameter is simply never promoted: the document
    declares a coupling, the target keeps its declared default, and nothing
    downstream can tell "applied" from "ignored". A ``from`` that resolves to
    nothing is worse -- the substitution still runs, so every consumer of
    ``to`` is rewritten to a name no table binds and the run yields NaN rather
    than a diagnostic. Both are reported in issue #198 item 1.

    Same reasoning as :class:`CoupleMultiplicativeNoTendencyError`: a coupling
    mis-specification must not have the one outcome that looks like success.

    Deliberately NOT re-exported from the package root and given no stable
    ``code``: `api-surface.json` is the cross-binding record of what every
    binding exports ("a symbol absent from this manifest MUST NOT be
    exported"), and adding a name there is a five-binding contract change.
    Callers catch :class:`FlattenError`, which IS exported, or import this
    class from ``earthsci_ast.flatten``.
    """


class VariableMapShapeConflictError(FlattenError):
    """A data-fed ``variable_map`` source's shape differs from its shaped target's.

    esm-libraries-spec §4.7.3: the parameter that survives a ``param_to_var``
    or ``conversion_factor`` edge is the SOURCE's own declaration. When the
    removed target is shaped, the rewritten equations index the source the way
    the target was declared, so a source that declares a ``shape`` (``[]``, a
    scalar buffer, included) must declare the target's, and a source that
    declares none takes it -- which requires every target it replaces to
    declare the same one. Taking either shape silently would leave equations
    indexing a parameter of the wrong rank, or -- with one source feeding two
    targets -- make the result depend on coupling order.

    Same export policy as :class:`VariableMapUnresolvedEndpointError`.
    """


class VariableMapTransformError(FlattenError):
    """A coupling-authored expression breaks an esm-spec §10.3/§10.4 rule.

    ``code`` is ``variable_map_transform_missing_from`` (a ``variable_map``
    transform does not reference the entry's ``from`` variable) or
    ``undefined_variable`` (a transform or a ``couple`` connector expression
    reads a bare name that is neither a loop symbol it binds nor the
    independent variable, where every other name MUST be fully scoped).
    ``pointer`` is the expression's: ``/coupling/<i>/transform`` or
    ``/coupling/<i>/connector/equations/<j>/expression``, ``i`` the entry's
    position in the expanded coupling sequence.

    Same export policy as :class:`VariableMapUnresolvedEndpointError`.
    """

    def __init__(self, pointer: str, message: str, code: str) -> None:
        super().__init__(f"[{code}] {pointer}: {message}")
        self.code = code
        self.pointer = pointer


class RecordAxisError(FlattenError):
    """A data-fed parameter's record shape, which structural validation could
    not see, breaks an esm-spec §8.5.1 rule ("When rules 2 and 3 are
    checked"): ``code`` is ``record_axis_misplaced``,
    ``record_axis_time_invariant_source`` or (as the
    :class:`RecordsPerSampleInvalidError` subclass) ``records_per_sample_invalid``.

    A parameter that declares no ``shape`` takes its record shape from
    its ``param_to_var`` targets. An edge imported from a coupling library
    exists only once ``flatten`` expands it, and a target inside a model
    mounted by ref is reachable only after the mount, while validation runs on
    the unmounted document. So the check finishes here, under the same code
    and pointer validation would use.
    ``pointer`` is the rule's: ``.../update`` or ``.../update/<i>``.
    """

    def __init__(self, pointer: str, message: str, code: str) -> None:
        super().__init__(f"[{code}] {pointer}: {message}")
        self.code = code
        self.pointer = pointer


class DeclarationNameError(FlattenError):
    """A name a scoped path cannot use (esm-spec §4.9.1.3 - §4.9.1.6).

    ``code`` is ``dotted_declaration_key``, ``empty_declaration_key``,
    ``dotted_independent_variable`` or (as the
    :class:`DuplicateComponentKeyError` subclass) ``duplicate_component_key``.
    ``load`` refuses such a document; this covers an :class:`EsmFile` assembled
    in memory, under the same code and pointer.
    """

    def __init__(self, pointer: str, message: str, code: str) -> None:
        super().__init__(f"[{code}] {pointer}: {message}")
        self.code = code
        self.pointer = pointer


class DuplicateComponentKeyError(DeclarationNameError):
    """A key names both a model and a reaction system (esm-spec §4.9.1.4).

    The two top-level maps share one namespace, so a scoped reference ``X.c``
    would be ambiguous.
    """

    def __init__(self, pointer: str, message: str) -> None:
        super().__init__(pointer, message, "duplicate_component_key")


class UnresolvedScopedRefError(FlattenError):
    """A reference inside a component whose first segment is one of the
    component's own subsystem keys names nothing below it (esm-spec §4.6,
    "References inside a component"). Such a reference never falls back to the
    top level, so flattening it would leave a dangling name. ``load`` refuses
    such a document; this covers an :class:`EsmFile` assembled in memory, under
    the same code and the equation side's pointer.

    Also raised, wherever the reference stands, for a name in an instance scope
    of an operator model that is no instance (esm-spec §6.4, "Intermediate
    equations", point 5).
    """

    code = "unresolved_scoped_ref"

    def __init__(self, pointer: str, message: str) -> None:
        super().__init__(f"[{self.code}] {pointer}: {message}")
        self.pointer = pointer


def _check_local_scoped_refs(esm_file: EsmFile) -> None:
    """Refuse the first unresolved local reference in a component's equations."""
    list_members: dict[int, set[str]] = {}

    def dotted_refs(expr: Expr) -> set[str]:
        refs: set[str] = set()
        seen: set[int] = set()
        pending = [expr]
        while pending:
            node = pending.pop()
            if isinstance(node, str) and "." in node:
                refs.add(node)
            elif isinstance(node, ExprNode) and id(node) not in seen:
                seen.add(id(node))
                pending.extend(iter_children(node))
        return refs

    def walk(component: Model | ReactionSystem, owner: str, pointer: str) -> None:
        subsystems = component.subsystems
        if not subsystems:
            return
        field_name = "equations" if isinstance(component, Model) else "constraint_equations"
        for i, eq in enumerate(getattr(component, field_name)):
            for side in ("lhs", "rhs"):
                for ref in sorted(dotted_refs(getattr(eq, side))):
                    if ref.split(".", 1)[0] not in subsystems:
                        continue
                    problem = local_scoped_ref_problem(component, owner, ref, list_members)
                    if problem is not None:
                        raise UnresolvedScopedRefError(
                            f"{pointer}/{field_name}/{i}/{side}",
                            f"Scoped reference '{ref}' cannot be resolved: {problem}",
                        )
        for name, child in subsystems.items():
            if isinstance(child, (Model, ReactionSystem)):
                walk(child, f"{owner}.{name}", f"{pointer}/subsystems/{pointer_token(name)}")

    for section, table in (
        ("models", esm_file.models),
        ("reaction_systems", esm_file.reaction_systems),
    ):
        for owner, component in (table or {}).items():
            walk(component, owner, f"/{section}/{pointer_token(owner)}")


class UndefinedVariableError(FlattenError):
    """A bare name in a subsystem's equation that the subsystem does not
    declare (esm-spec §4.6: a bare reference names a variable of the component
    that holds the equation, at any depth). ``load`` refuses such a document;
    this covers an :class:`EsmFile` assembled in memory, under the code and
    pointer validation reports."""

    code = "undefined_variable"

    def __init__(self, pointer: str, message: str) -> None:
        super().__init__(f"[{self.code}] {pointer}: {message}")
        self.pointer = pointer


def _check_subsystem_bare_names(esm_file: EsmFile) -> None:
    """Raise :class:`UndefinedVariableError` for the first undeclared bare name
    in an inline model subsystem's equation, at any depth.

    The sides checked are validate's: both sides of an initialization
    equation, and the right-hand side of an equation whose left-hand side is a
    derivative or names a variable the subsystem declares (an operator-composed
    equation reads names coupled in from elsewhere). A name is declared when it
    is one of the subsystem's own variables, an index set, the independent
    variable, a built-in symbol (``pi``, the spatial coordinates, …), a loop
    symbol the expression binds, or ``_var``. Subsystems of a model a coupling
    entry names are skipped, since coupling may supply their names. Top-level
    models are left to validate, which resolves their bare names more loosely.
    """
    from .structural_checks import coupling_named_components, implicit_names

    document_names = {*implicit_names(esm_file), "_var"}
    coupled = coupling_named_components(esm_file)

    def check(model: Model, owner: str, pointer: str) -> None:
        declared = set(model.variables or {})
        for i, eq in enumerate(model.equations or []):
            if is_initial_condition(eq):
                sides = ("lhs", "rhs")
            elif _op(eq.lhs) == "D" or lhs_targets(eq.lhs) & declared:
                sides = ("rhs",)
            else:
                continue
            for side in sides:
                for name in iter_free_names(getattr(eq, side)):
                    if "." in name or name in declared or name in document_names:
                        continue
                    raise UndefinedVariableError(
                        f"{pointer}/equations/{i}/{side}",
                        f"Variable '{resolve_in_component(owner, model, name)}' referenced in "
                        f"an equation of '{owner}' "
                        "is not declared there (esm-spec §4.6)",
                    )
        visit(model, owner, pointer)

    def visit(model: Model, owner: str, pointer: str) -> None:
        for name, sub in (model.subsystems or {}).items():
            if isinstance(sub, Model):
                check(sub, f"{owner}.{name}", f"{pointer}/subsystems/{pointer_token(name)}")

    for owner, model in (esm_file.models or {}).items():
        if owner not in coupled and isinstance(model, Model):
            visit(model, owner, f"/models/{pointer_token(owner)}")


class EquationCountMismatchError(FlattenError):
    """The flattened system's governing equations do not match its unknowns
    (esm-spec §4.9.4, "Where the balance is checked", layer 2).

    ``equations`` and ``unknowns`` are the two counts (an arrayed unknown and
    the equations that write it counting one each), ``untargeted`` the
    unknowns no flattened equation targets and ``overtargeted`` maps each
    unknown more than one targets to those equations, rendered. When the counts
    agree but an arrayed unknown's regions do not cover its index space exactly
    once, ``cover`` says which unknown and which element. ``detail`` is the
    message without the code prefix, which ``esm_problem`` re-raises as its own
    ``equation_count_mismatch`` refusal.
    """

    code = "equation_count_mismatch"

    def __init__(
        self,
        equations: int,
        unknowns: int,
        untargeted: list[str],
        overtargeted: dict[str, list[str]],
        cover: str | None = None,
    ) -> None:
        if cover is not None:
            detail = f"{cover} (esm-spec §4.9.4)"
        else:
            detail = (
                f"Number of equations ({equations}) does not match number of unknowns "
                f"({unknowns}) in the flattened system (esm-spec §4.9.4)"
            )
            if untargeted:
                detail += f"; no equation targets {', '.join(untargeted)}"
            for name, shown in overtargeted.items():
                detail += f"; {name} is targeted by {' and by '.join(f'`{e}`' for e in shown)}"
        super().__init__(f"[{self.code}] {detail}")
        self.detail = detail
        self.equations = equations
        self.unknowns = unknowns
        self.untargeted = untargeted
        self.overtargeted = overtargeted
        self.cover = cover


def _check_flat_balance(flat: FlattenedSystem, extents: dict[str, int] | None = None) -> None:
    """esm-spec §4.9.4 layer 2: count the composed system once.

    The non-``ic`` equations of ``flat`` against its unknowns (the solved-for
    states and the observed unknowns), where a reaction-system species that no
    equation targets is not counted: it is the inert or catalyst case of
    esm-libraries-spec §4.6.1, left unconstrained on purpose.

    An ARRAYED unknown (one that declares a ``shape``, that the pointwise lift
    shaped, or that an equation writes through ``index`` or ``faq`` on its
    left-hand side) counts as one unknown, and every equation that writes it
    as one equation between them (Q-149). The regions those equations write
    must then cover its index space exactly once
    (:func:`_check_region_covers`). Raises :class:`EquationCountMismatchError`.
    """
    from .region_cover import writes_elementwise

    unknowns = {**flat.state_variables, **flat.observed_variables}
    governing = [eq for eq in flat.equations if not is_initial_condition(eq)]
    arrayed = {name for name, var in unknowns.items() if var.shape or name in flat.lifted_shapes}
    targeting: dict[str, list[FlattenedEquation]] = {}
    for eq in governing:
        targets = lhs_targets(eq.lhs)
        for name in targets:
            targeting.setdefault(name, []).append(eq)
        if writes_elementwise(eq.lhs):
            arrayed.update(name for name in targets if name in unknowns)
    counted = [name for name, var in unknowns.items() if var.type != "species" or name in targeting]
    region_equations = {id(eq) for name in arrayed for eq in targeting.get(name, ())}
    equations = (
        len(governing) - len(region_equations) + sum(1 for name in arrayed if name in targeting)
    )
    if equations != len(counted):
        from ._show import show_equation

        raise EquationCountMismatchError(
            equations,
            len(counted),
            sorted(n for n in counted if n not in targeting),
            {
                n: [show_equation(eq.lhs, eq.rhs) for eq in targeting[n]]
                for n in sorted(counted)
                if n not in arrayed and len(targeting.get(n, ())) > 1
            },
        )
    _check_region_covers(flat, unknowns, sorted(arrayed), targeting, equations)
    _check_shape_covers(flat, _index_set_extents(flat) if extents is None else extents)


def _check_region_covers(
    flat: FlattenedSystem,
    unknowns: dict[str, FlattenedVariable],
    arrayed: list[str],
    targeting: dict[str, list[FlattenedEquation]],
    count: int,
) -> None:
    """esm-spec §4.9.4 item 2 (Q-149): the regions the equations writing each
    arrayed unknown write must cover its index space exactly once. An unknown
    any of whose equations has an unanalysable left-hand side is not checked."""
    from .region_cover import cover_defect, declared_space, lhs_region, show_element, show_region

    index_sets = flat.index_sets or {}
    for name in arrayed:
        eqs = targeting.get(name, [])
        regions = [lhs_region(eq.lhs, index_sets) for eq in eqs]
        if not eqs or any(region is None for region in regions):
            continue
        shape = unknowns[name].shape
        lifted = flat.lifted_shapes.get(name)
        space = (
            tuple((1, extent, 1) for extent in lifted)
            if lifted
            else declared_space(shape, index_sets)
        )
        defect = cover_defect(regions, space, len(shape) if shape else None)  # type: ignore[arg-type]
        if defect is None:
            continue
        shown = [show_region(name, regions[i]) for i in defect.regions]
        element = show_element(name, defect.element) if defect.element is not None else name
        if defect.kind == "gap":
            message = f"no equation writes {element}, so the equations writing {name} leave a gap"
        elif defect.kind == "overlap":
            message = f"{element} is written twice, by the regions {' and '.join(shown)}"
        else:
            message = f"{element} lies outside its index space, written by the region {shown[0]}"
        raise EquationCountMismatchError(
            count,
            count,
            [],
            {},
            cover=f"The regions written for the arrayed unknown {name} must cover it "
            f"exactly once: {message}",
        )


class ShapeCoverError(FlattenError):
    """An ``output_idx`` names a symbol twice (``repeated_output_index``,
    esm-spec §4.3.1), or an array gives an arrayed unknown its value without
    covering its declared shape (``array_shape_mismatch``, §6.3, §11.4.3)."""

    def __init__(self, code: str, detail: str, details: dict[str, Any]) -> None:
        super().__init__(f"[{code}] {detail}")
        self.code = code
        self.detail = detail
        self.details = details


def _index_set_extents(flat: FlattenedSystem) -> dict[str, int]:
    """The extent of each index set of ``flat`` that has one."""
    return {
        name: extent
        for name, entry in (flat.index_sets or {}).items()
        if (extent := index_set_extent(entry)) is not None
    }


def _check_shape_covers(flat: FlattenedSystem, extents: dict[str, int]) -> None:
    """Refuse an ``output_idx`` that names a symbol twice, and a definition, a
    ``D(u)`` right-hand side or a solved initial condition that does not
    cover the declared shape (:mod:`.shape_cover`). Raises
    :class:`ShapeCoverError`."""
    from . import shape_cover
    from ._show import show_expr

    def refuse_repeated(site: str, expr: Expr) -> None:
        found = shape_cover.repeated_output_index(expr)
        if found is not None:
            outputs, sym = found
            raise ShapeCoverError(
                REPEATED_OUTPUT_INDEX,
                f"{site}: {shape_cover.repeated_message(outputs, sym)}",
                {"output_idx": outputs, "symbol": sym},
            )

    written: list[tuple[str, Expr, str]] = []
    for eq in [*flat.equations, *flat.initialization_equations]:
        for side in (eq.lhs, eq.rhs):
            target = _lhs_dependent_var(eq.lhs) or show_expr(eq.lhs)
            refuse_repeated(f"the equation of {target}", side)
    for name, value in flat.field_ics:
        refuse_repeated(f"the initial condition of {name}", value)
    for eq in flat.equations:
        lhs = eq.lhs
        if isinstance(lhs, ExprNode) and lhs.op == "D" and len(lhs.args) == 1:
            lhs = lhs.args[0]
        if isinstance(lhs, str):
            written.append((lhs, eq.rhs, shape_cover.WHOLE))
    written.extend((name, value, shape_cover.INITIAL) for name, value in flat.field_ics)
    # An equation of the initialization system in solved form gives its unknown's
    # starting value too.
    for eq in flat.initialization_equations:
        for side, value in ((eq.lhs, eq.rhs), (eq.rhs, eq.lhs)):
            name = ic_target(side)
            if name is not None:
                written.append((name, value, shape_cover.INITIAL))
                break
    unknowns = {**flat.observed_variables, **flat.state_variables}
    for name, value, target in written:
        shape = unknowns[name].shape if name in unknowns else None
        if target == shape_cover.WHOLE and shape and all(isinstance(s, str) for s in shape):
            # Check named axes without rewriting the definition.
            _place_for_unknown(value, name, list(shape), "the equation of")
        found = shape_cover.mismatch(value, shape, target, extents)
        if found is not None:
            raise ShapeCoverError(
                ARRAY_SHAPE_MISMATCH,
                found.message(name, list(shape or []), target),
                found.details(name, list(shape or [])),
            )


class RecordsPerSampleInvalidError(RecordAxisError):
    """A written (deprecated) ``records_per_sample`` disagrees with the count
    the record shape gives, found by ``flatten`` (see :class:`RecordAxisError`)."""

    def __init__(self, pointer: str, message: str) -> None:
        super().__init__(pointer, message, "records_per_sample_invalid")


class DimensionPromotionError(FlattenError):
    """A variable or equation cannot be promoted given the available Interfaces.

    Raised when dimension promotion is ambiguous, when required dimension
    metadata is missing, or when the promotion request would otherwise fail
    independent of mapping-tier support — see spec §4.7.6.
    """


# The following five errors are declared for cross-binding parity; they are not
# raised by the Python Core tier (§4.7.6 dimension-promotion is not implemented
# in this tier). They exist so callers catching them by name behave uniformly
# across language bindings. (DomainUnitMismatchError, below, IS raised — by the
# identity-transform variable_map unit check, mirroring Julia.)
class UnmappedDomainError(FlattenError):
    """A coupling references a variable whose domain has no mapping rule."""


class UnsupportedMappingError(FlattenError):
    """A dimension-promotion mapping is not supported by this implementation tier.

    Core-tier libraries (the Python tier) only implement ``broadcast`` and
    ``identity`` mappings; ``slice``, ``project``, and ``regrid`` raise this
    error — see spec §4.7.6.
    """


class DomainUnitMismatchError(FlattenError):
    """An Interface coupling requires a unit conversion that was not declared.

    Raised by the flatten preflight when a ``variable_map`` coupling with an
    ``identity`` transform binds two variables whose declared, non-empty units
    differ (§4.7.6). Mirrors Julia's ``DomainUnitMismatchError``.
    """


class DomainExtentMismatchError(FlattenError):
    """Two domains coupled via ``identity`` have incompatible spatial extents."""


class SliceOutOfDomainError(FlattenError):
    """A ``slice`` mapping reaches outside the source variable's domain."""


class CyclicPromotionError(FlattenError):
    """Promotion rules form a cycle (A→B→…→A)."""


class UnsupportedDimensionalityError(FlattenError):
    """The flattened system has a dimensionality the simulator cannot handle.

    Raised by esm_problem() when the flattened system still contains a spatial
    independent variable. Such a system carries an *undiscretized* spatial
    operator (a spatial ``D`` or another open-tier rewrite-target op) that no
    discretization rule reduced to a stencil, so it surfaces the uniform
    cross-binding ``code = "unlowered_operator"`` diagnostic (esm-spec §4.2 /
    §9.6.8).
    """

    #: Stable cross-binding diagnostic code (esm-spec §9.6.6).
    code = "unlowered_operator"


# ============================================================================
# Data classes
# ============================================================================


@dataclass
class FlattenedVariable:
    """A single variable in the flattened system."""

    name: str  # dot-namespaced
    # The DERIVED role (esm-spec §6.3.1), not a declared type: "state" (an ODE
    # state or an algebraic unknown -- both are solved for), "observed" (an
    # unknown a bare-variable-LHS equation defines, eliminable), "parameter", or
    # "species" (a reaction-system state).
    type: str  # "state" | "parameter" | "observed" | "species"
    units: str | None = None
    default: Any = None
    description: str | None = None
    source_system: str | None = None
    # Array-variable shape: the ordered index-set names (esm-spec §10.5 / RFC
    # §5.2) the variable is shaped over, e.g. ``["lon", "lat"]``. None / empty
    # means scalar. Carried so the pointwise lift can recognize a grid-shaped
    # operand (a loaded wind / BC field bound by ``variable_map``) that must be
    # indexed per grid cell.
    shape: list[str] | None = None
    # The DECLARED cadence machinery, carried verbatim so the flattened form is
    # self-describing (esm-libraries-spec §4.7.5 step 4, "Full metadata, not
    # names"): a consumer must be able to build a solver problem — and to re-run
    # the §6.3.1 parameter classification — from the FlattenedSystem alone,
    # without re-reading the source document. ``update`` is one
    # :class:`~.esm_types.ParameterUpdate` or an ordered list of >= 2;
    # ``distribution`` is the sampling law. Both are None for an unknown.
    update: Any = None
    distribution: Any = None
    # The variable's declared ``element_type`` (esm-spec §11.3.1), carried
    # verbatim so the flattened form stays self-describing: an evaluator must be
    # able to fold a `real*4` recurrence at the declared precision from the
    # FlattenedSystem alone, without re-reading the source document.
    element_type: str | None = None
    # The declared bounds (esm-spec §6.3.2), carried per esm-libraries-spec
    # §4.7.5 "Bounds follow the renaming": a number unchanged, a reference
    # rewritten by the renaming the component's equations get, so it names a
    # variable of the flattened system (or, under a scaled ``variable_map``,
    # is the replacement Expression). None means unbounded on that side.
    lb: Any = None
    ub: Any = None


def _map_bounds(var: FlattenedVariable, fn) -> FlattenedVariable:
    """``var`` with ``fn`` applied to each reference-form bound.

    A bound reference is a variable reference held on the declaration rather
    than in an expression, so every rename flatten applies to the equations
    (namespacing, a merged-away retarget, a ``variable_map`` substitution) has
    to reach it through here as well, or the bound names a variable the
    flattened system no longer declares. A numeric bound is left alone.
    Returns ``var`` itself when nothing changed.
    """
    lb = var.lb if var.lb is None or _is_number(var.lb) else fn(var.lb)
    ub = var.ub if var.ub is None or _is_number(var.ub) else fn(var.ub)
    if lb == var.lb and ub == var.ub:
        return var
    return replace(var, lb=lb, ub=ub)


@dataclass
class LoaderField:
    """A data-fed PARAMETER lowered to a flattened array input (esm-spec §8.5).

    A data source is not a component: there is no loader subsystem and no
    coupling edge. A model consumes a source by declaring a PARAMETER
    whose ``update`` is ``{kind: "data", source: <key>, from: {file_variable}}``
    — the parameter IS the loaded field, and it owns the units. Flatten records
    this descriptor per such parameter so the simulator can execute the source at
    its cadence and bind the resulting array into the RHS as a read-only input,
    keyed by the parameter's namespaced name. A data-fed parameter carries no
    defining equation: its value is injected, not computed.

    ``cadence`` follows the source-seeded refinement (CONFORMANCE_SPEC §5.7.2,
    cadence.py): a source WITH a ``temporal`` block is time-varying →
    ``"discrete"`` (refreshed in a discrete solver callback at its cadence); a
    source WITHOUT ``temporal`` is non-time-varying → ``"const"`` (read once
    before integration).
    """

    name: str  # "Plume.wind" — the namespaced parameter symbol
    owner: str  # "Plume" — the owning model's namespaced prefix
    subkey: str  # "pl" — the `data_sources` key the parameter's update names
    var: str  # "U" — the source-file variable the binding names
    data_source: DataSource  # the source entry (carries kind/source/temporal)
    cadence: str  # "const" | "discrete"
    # The binding's declared `unit_conversion` (§8.5), applied by the provider
    # path when producing values in the parameter's declared units. None when the
    # document declares none, which must cost nothing.
    unit_conversion: Expr | None = None
    # The number of records the parameter receives (esm-spec §8.5.1), said by
    # its record shape: 2 when it begins with a record axis (an interval index
    # set with ``"records": true``), else 1. With 2 the field holds the record
    # at or before the query time and its successor, stacked along the
    # parameter's first dimension. ``flatten`` sets it once every
    # ``param_to_var`` edge is known.
    records_per_sample: int = 1


@dataclass(frozen=True)
class TermOrigin:
    """Who authored one contribution to a flattened equation (esm-libraries-spec
    §4.7.5, "Per-term provenance").

    Exactly one of the two fields is set: ``component`` is the full dotted path
    of the model, subsystem or reaction system whose equation contained the
    expression (``"Atmosphere.Chemistry"``); ``coupling`` is the 0-based index of
    the coupling entry that wrote the expression itself, counted in the coupling
    sequence AFTER ``coupling_import`` expansion (the sequence
    ``metadata.coupling_rules`` lists).
    """

    component: str | None = None
    coupling: int | None = None

    def __post_init__(self) -> None:
        if (self.component is None) == (self.coupling is None):
            raise ValueError("a TermOrigin names exactly one of `component` or `coupling`")

    def to_json(self) -> dict[str, Any]:
        """The corpus form: ``{"component": path}`` or ``{"coupling": index}``."""
        if self.component is not None:
            return {"component": self.component}
        return {"coupling": self.coupling}


@dataclass
class Contribution:
    """One summand of a flattened equation's right-hand side, with its authors.

    ``origins`` is non-empty and deduplicated in first-appearance order. It has
    more than one entry only where a non-additive merge (a multiplicative
    ``couple``, or an ``operator_compose`` ``translate`` factor applied to a
    multi-contribution equation) collapsed several contributions into one
    indivisible expression. Provenance lives here, beside the expression tree,
    never on a node: ``expr`` is an ordinary expression and compares, hashes and
    canonicalizes as one.
    """

    expr: Expr
    origins: list[TermOrigin]


def _union_origins(contributions: list[Contribution], *extra: TermOrigin) -> list[TermOrigin]:
    """Every origin of ``contributions`` then ``extra``, deduplicated in
    first-appearance order."""
    out: list[TermOrigin] = []
    for origin in [o for c in contributions for o in c.origins] + list(extra):
        if origin not in out:
            out.append(origin)
    return out


def _fold_contributions(contributions: list[Contribution]) -> Expr:
    """The right-hand side a contribution list stands for: the LEFT fold of the
    contribution expressions under binary ``+`` (esm-libraries-spec §4.7.5, the
    provenance invariant). A literal-zero operand is dropped from the tree, as
    :func:`_add_exprs` always has; its contribution stays recorded."""
    rhs = contributions[0].expr
    for contribution in contributions[1:]:
        rhs = _add_exprs(rhs, contribution.expr)
    return rhs


@dataclass
class FlattenedEquation:
    """An equation in the flattened system, with namespaced Expr trees.

    ``contributions`` is the equation's per-term provenance (esm-libraries-spec
    §4.7.5): the ordered summands of the right-hand side, each with the
    component or coupling entry that authored it. ``body`` (``rhs``, or the
    ``faq`` body when the pointwise lift wrapped the equation) is the left fold
    of their expressions. Flatten fills it at every step; an equation built
    without it gets one contribution with no origins, which says "provenance
    unknown" rather than inventing an author.

    ``source_system`` is the equation's SLOT OWNER — the component whose
    equation list it sits in, which decides what a later ``operator_compose``
    entry can see (§4.7.1 step 4). It is not provenance: a composed equation has
    one slot owner and several authors.

    ``lifted`` is True when the pointwise lift (esm-spec §10.5) wrapped the
    equation in an ``faq`` over the grid; ``body`` is then ``rhs.expr``.
    """

    lhs: Expr
    rhs: Expr
    source_system: str
    contributions: list[Contribution] = field(default_factory=list)
    lifted: bool = False

    def __post_init__(self) -> None:
        if not self.contributions:
            self.contributions = [Contribution(self.body, [])]

    @property
    def body(self) -> Expr:
        """The sum the contributions stand for: ``rhs``, or the ``faq`` body of
        a lifted equation."""
        if self.lifted and isinstance(self.rhs, ExprNode):
            return self.rhs.expr
        return self.rhs


def _authoritative_contributions(eq: FlattenedEquation) -> list[Contribution]:
    """``eq.contributions`` if they still fold to ``eq.body``, else ONE
    contribution holding the current body with the union of the list's origins.

    ``rhs`` is public and mutable, so a caller may edit it after flatten
    (``eq.rhs = ...`` or ``dataclasses.replace(eq, rhs=...)``) and leave the
    list stale. ``rhs`` is authoritative (esm-libraries-spec §4.7.5): any pass
    that rebuilds an equation from its contributions on a caller-supplied
    system reads them through here, so the caller's edit is never reverted. A
    spurious mismatch only costs granularity; collapsing is always sound."""
    contributions = eq.contributions
    if not contributions:
        return [Contribution(eq.body, [])]
    if _fold_contributions(contributions) == eq.body:
        return contributions
    return [Contribution(eq.body, _union_origins(contributions))]


def _equation_from(
    eq: FlattenedEquation,
    contributions: list[Contribution],
    lhs: Expr | None = None,
) -> FlattenedEquation:
    """``eq`` with a new contribution list, its right-hand side REBUILT from that
    list (left fold, re-wrapped in the lift's ``faq`` when ``eq`` is lifted).

    Every flatten pass that rewrites an equation goes through here, so the rhs is
    never edited apart from its contributions and no term moves across a
    contribution boundary (esm-libraries-spec §4.7.5)."""
    body = _fold_contributions(contributions)
    rhs = replace(eq.rhs, expr=body) if eq.lifted else body
    return FlattenedEquation(
        lhs=eq.lhs if lhs is None else lhs,
        rhs=rhs,
        source_system=eq.source_system,
        contributions=contributions,
        lifted=eq.lifted,
    )


def _map_contributions(eq: FlattenedEquation, fn, lhs: Expr | None = None) -> FlattenedEquation:
    """``eq`` with ``fn`` applied inside every contribution, origins unchanged."""
    return _equation_from(
        eq, [Contribution(fn(c.expr), c.origins) for c in eq.contributions], lhs=lhs
    )


@dataclass
class FlattenMetadata:
    """Provenance metadata for a FlattenedSystem."""

    source_systems: list[str] = field(default_factory=list)
    coupling_rules: list[str] = field(default_factory=list)
    operator_applies: list[str] = field(default_factory=list)
    callbacks: list[str] = field(default_factory=list)
    # Every state spelling an ``operator_compose`` renaming match DELETED,
    # mapped onto the survivor it was folded into (issue #230). The flattener's
    # own retarget reaches equation ASTs; this is the map a CONSUMER that
    # addresses a state by name needs -- a ``parameter_overrides`` /
    # ``initial_conditions`` key, an output selection -- to resolve a spelling
    # the merge moved out from under it. Empty for a document with no renaming
    # merge, which is the overwhelming majority.
    merged_variable_renames: dict[str, str] = field(default_factory=dict)
    # Every `variable_map` whose `lifting` esm-spec §10.5 reserves (`mean`,
    # `integral`), as `(from, to, lifting)` in coupling order after
    # `coupling_import` expansion. Flatten leaves such an edge's source
    # unreduced, so a build refuses the system (problem.py
    # `_refuse_reserved_lifting`); carried here so a build from a flattened
    # system refuses it too. Not part of the interchange form.
    reserved_liftings: list[tuple[str, str, str]] = field(default_factory=list)
    # Each intermediate of an operator model that depends on ``_var``, by its
    # authored flattened name, with its instances in the order of the matched
    # states (esm-spec §6.4). An intermediate with ONE instance is also in
    # ``merged_variable_renames``: there the authored name names the instance.
    # Not part of the interchange form.
    placeholder_instances: dict[str, list[str]] = field(default_factory=dict)
    # Each scalar state that an operator model with a declared ``_var`` is
    # composed onto, as ``(operator, state, declared index sets)``: the grid it
    # is lifted onto must have them (esm-spec §6.4). Not part of the interchange form.
    placeholder_scalar_states: list[tuple[str, str, list[str]]] = field(default_factory=list)


#: The ``lifting`` kinds esm-spec §10.5 reserves: no binding evaluates their
#: reduction yet, so a build refuses them.
_RESERVED_LIFTINGS = ("mean", "integral")


def _reserved_liftings(coupling: list[Any]) -> list[tuple[str, str, str]]:
    """Every ``variable_map`` in ``coupling`` whose ``lifting`` esm-spec §10.5
    reserves, as ``(from, to, lifting)`` in coupling order."""
    return [
        (c.from_var, c.to_var, c.lifting)
        for c in coupling
        if isinstance(c, VariableMapCoupling) and getattr(c, "lifting", None) in _RESERVED_LIFTINGS
    ]


@dataclass
class FlattenedSystem:
    """The result of flattening an EsmFile per spec §4.7.5.

    Fields
    ------
    independent_variables:
        Independent variables of the flattened system. Always contains ``"t"``
        for temporal evolution; spatial independent variables (``"x"``, ``"y"``,
        ``"z"``) appear only when the equations contain an unlowered spatial
        differential (a ``D`` with a spatial ``wrt``, or a node naming an axis in
        its ``dim`` field).
    state_variables:
        The SOLVED-FOR VECTOR, keyed by dot-namespaced name: the differential
        unknowns, PLUS ``algebraic_variables``, PLUS any arrayed observed that
        materializes into a buffer (esm-libraries-spec §4.7.5 step 4).
    parameters:
        Dot-namespaced parameters, keyed by their namespaced name.
        Parameters promoted to variables by ``variable_map`` are removed.
    observed_variables:
        The dot-namespaced unknowns an equation DEFINES, at either LHS spelling
        (esm-spec §6.3.1). NOT disjoint from ``state_variables``: a scalar
        observed is eliminated by substitution and is in this map alone, while
        an arrayed one materializes into a buffer and is in both.
    equations:
        Flattened equations as Expr trees.
    continuous_events:
        Continuous events, with variable references rewritten to dot-namespaced
        form.
    discrete_events:
        Discrete events, similarly namespaced.
    domain:
        The file's ``domain`` section, if any (passed through unchanged).
    metadata:
        Provenance about which systems were flattened and which rules applied.

    Backwards-compatibility helpers (``variables`` dict and string-keyed
    helpers) are exposed via properties so existing call sites continue to work.
    """

    independent_variables: list[str] = field(default_factory=lambda: ["t"])
    state_variables: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    parameters: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    observed_variables: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    equations: list[FlattenedEquation] = field(default_factory=list)
    continuous_events: list[ContinuousEvent] = field(default_factory=list)
    discrete_events: list[DiscreteEvent] = field(default_factory=list)
    domain: Domain | None = None
    metadata: FlattenMetadata = field(default_factory=FlattenMetadata)
    # Document-scoped index-set registry (RFC semiring-faq-unified-ir §5.2),
    # copied from the top-level document registry, plus any
    # ``_liftdim<d>_<extent>`` interval the pointwise lift adds. Threaded to the evaluator so
    # it can resolve aggregate range references of the form {"from": <name>}.
    index_sets: dict[str, Any] = field(default_factory=dict)
    # Data-loader variables lowered to observed arrays (RFC pure-io-data-loaders
    # §4.3). Each is an external input the simulator executes at the loader's
    # cadence and binds into the RHS as a read-only array (see LoaderField).
    # Empty ⇒ the system has no data-loader subsystems, so solve() behaves
    # exactly as before (no injection path).
    loader_fields: list[LoaderField] = field(default_factory=list)
    # Every component's `guesses` (esm-spec §6.2), namespaced: the starting
    # point of an unknown of the initialization system (esm-spec §11.4.3).
    guesses: dict[str, Expr] = field(default_factory=dict)
    # Concrete integer grid shapes assigned by the pointwise spatial lift
    # (esm-spec §10.5) to each lifted state variable, e.g.
    # ``{"Chemistry.O3": (4, 2)}``. The state's ``shape`` names the index sets
    # of these extents, each a key of ``index_sets`` (esm-libraries-spec
    # §4.7.5, "Pointwise lift: index sets"). The simulator's shape resolution prefers
    # these over index-use inference (a lifted species' own operator makearray
    # reads offset cells like ``index(sp, i+1, j)`` that would otherwise widen
    # the inferred extent). Empty ⇒ no lift ran.
    lifted_shapes: dict[str, tuple[int, ...]] = field(default_factory=dict)
    # Memoized result of :func:`infer_variable_shapes` (a pure function of the
    # state variables + equations, both fixed for a run). Declared here so the
    # cache is a real field rather than a monkey-patched attribute. Excluded from
    # equality/repr so it never affects comparisons or debugging output.
    _infer_shapes_cache: dict[str, tuple[int, ...]] | None = field(
        default=None, compare=False, repr=False
    )
    # ---- The remaining canonical fields of esm-libraries-spec §4.7.5 step 4 ----
    #
    # `algebraic_variables`, `brownian_parameters` and `discrete_parameters` are
    # the §6.3.1 classification of the FLATTENED system, re-derived through
    # :mod:`.classification` (never re-implemented here) and re-ordered into
    # document order. Each is a SUBSET of the map it classifies, not a sibling
    # bucket: §6.3.1 says the four parameter sets "partition the parameters", so
    # a wiener-updated entry appears in BOTH `parameters` and
    # `brownian_parameters`. Dropping it from `parameters` would make the
    # parameter vector's LENGTH depend on whether the model is stochastic, and
    # leave the four sets partitioning nothing.
    #
    # Unknowns constrained only by an expression-LHS equation (`H*H*SO4 ~ Ksp`).
    # A SUBSET of `state_variables`: an algebraic unknown is solved for, so it
    # rides in the unknown vector the simulator assembles, and this map says
    # which members of that vector carry no defining equation.
    algebraic_variables: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    # Parameters whose `update.kind` is "wiener" — the SDE noise sources. A
    # SUBSET of `parameters` (see above). Non-empty is exactly the condition
    # `system_kind` tests FIRST, so carrying it is what keeps the flattened form
    # able to report "sde".
    brownian_parameters: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    # Parameters carrying any OTHER update — piecewise-constant between
    # refreshes. A SUBSET of `parameters`.
    discrete_parameters: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    # The MERGED expression-template registry (esm-spec §9.6.4 rule 7, §10.7;
    # esm-libraries-spec §4.7.5 step 4): the union of the component registries
    # with their bodies component-scoped first, deep-equal same-name entries
    # deduplicated at first occurrence, and non-deep-equal collisions renamed to
    # `<ComponentPath>.<name>` along the reference DAG. See
    # :func:`_merged_template_registry`.
    template_registry: dict[str, Any] = field(default_factory=dict)
    # Deferred scoped-reference / array `ic` equations (esm-spec §11.4.1) as
    # ordered `(target_state, rhs)` pairs. These are INITIAL CONDITIONS, not
    # dynamics: a consumer folds them into `u0` rather than integrating them.
    #
    # They are classified OUT of `equations` and appear ONLY here, matching Rust.
    # `equations` is then directly usable as a right-hand side without filtering,
    # and its length is comparable across bindings.
    field_ics: list[tuple[str, Expr]] = field(default_factory=list)
    # Every initialization equation (esm-spec §11.4.3: an equation that
    # mentions `ic`) that is NOT an explicit initial condition, in document
    # order, namespaced and rewritten as `equations` are (esm-libraries-spec
    # §4.7.5 step 4, esm 2.5.0). These are the equations of the initialization
    # system; like `field_ics` they are classified OUT of `equations`.
    initialization_equations: list[FlattenedEquation] = field(default_factory=list)

    @property
    def system_kind(self) -> str:
        """The flattened system's derived MTK system kind (esm-spec §6.3.1),
        computed by :func:`classification.system_kind` over the flattened
        variables and equations — "sde" / "nonlinear" / "ode", tested in
        that order.

        Available on the flattened form precisely because `brownian_parameters`
        survives flattening: the derivation's first row is "any parameter in
        `brownian_parameters`", so a FlattenedSystem that dropped the bucket
        could not report `"sde"` and a consumer would integrate a stochastic
        system as a deterministic one.
        """
        from .classification import system_kind as _system_kind

        return _system_kind(_classification_view(self))

    @property
    def variables(self) -> dict[str, str]:
        """Type label by namespaced name (compat with the old FlattenedSystem)."""
        out: dict[str, str] = {}
        for name, var in self.state_variables.items():
            out[name] = var.type
        for name, var in self.parameters.items():
            out[name] = var.type
        for name, var in self.observed_variables.items():
            out[name] = var.type
        return out


def _integrated_state_names(flat: FlattenedSystem) -> list[str]:
    """The `state_variables` entries a solver ADVANCES, in document order.

    esm-libraries-spec §4.7.5 step 4 files a materialized arrayed observed in
    `state_variables` as well as `observed_variables`: the solver must allocate
    its buffer, so it is part of the solved-for system. It is not part of the
    INTEGRATED vector, though — its defining equation writes the buffer, exactly
    as it writes an eliminable observed's value — so a `u` layout built from the
    whole map would reserve a slot nothing ever advances and read zeros out of
    it. The unknowns to lay out are therefore the map minus the names
    `observed_variables` also holds.
    """
    return [n for n in flat.state_variables if n not in flat.observed_variables]


# ============================================================================
# Expression helpers
# ============================================================================


# The canonical array-op set lives in esm_types (shared with
# numpy_interpreter.expr_contains_array_op); keep the module-local alias for
# existing references.
_ARRAY_OPS = ARRAY_OPS


def _is_number(x: Any) -> bool:
    return isinstance(x, (int, float)) and not isinstance(x, bool)


def _namespace_join(
    join: list[dict[str, Any]],
    binders: set[str],
    prefix: str,
    locals_: set[str],
) -> list[dict[str, Any]]:
    """Prefix the plain-string references a ``join`` clause carries.

    CONFORMANCE_SPEC §5.5.6. A ``join`` names its references as STRINGS rather
    than as child expressions — an ``on`` key column, and an ``overlap``
    clause's ``src_env`` / ``tgt_env`` envelope factors — so ``map_children``
    never sees them. That is an encoding choice, not a scoping one: the
    value-invention materializer resolves each against the variable registry
    (``value_invention._vi_join_index_sym`` -> ``ctx.variables``,
    ``broad_phase.envelope_vectors`` -> ``ctx.const_arrays``), which after
    flattening is the NAMESPACED registry.

    The gate is ``locals_`` — the component's own declared variable names plus
    its subsystem keys — applying exactly the rule a bare ``Expr`` string gets.
    This is what lets the pass tell a model-local buffer (``rg_src_bin``) from a
    document-scoped index set (``sourceType``) or a loop symbol (``src``)
    without an index-set registry: neither of the latter is a declared local
    variable, so both pass through untouched. Mirrors Julia
    ``namespacing.jl::_namespace_join`` and Rust
    ``flatten.rs::namespace_join_names``.

    ``binders`` are the loop symbols THIS node binds (``output_idx`` entries and
    ``ranges`` keys) and they win over ``locals_``: an index symbol is local to
    the enclosing ``faq`` and shadows any coincident variable name
    (esm-spec §4.3.1), and an ``on`` key column is resolved against this node's
    own ranges (``value_invention._vi_join_index_sym``,
    ``numpy_interpreter._join_sym_for_key``) — so prefixing a shadowed symbol
    makes it resolve to nothing. Without this the gate mis-fires on the legal
    case of a model that declares a variable named like one of its loop symbols.
    """

    def ns(name: Any) -> Any:
        if not isinstance(name, str):
            return name
        if name in binders:
            return name
        if "." in name:
            return f"{prefix}.{name}" if name.split(".", 1)[0] in locals_ else name
        return f"{prefix}.{name}" if name in locals_ else name

    out: list[dict[str, Any]] = []
    for clause in join:
        if not isinstance(clause, dict):
            out.append(clause)
            continue
        new = dict(clause)
        if isinstance(clause.get("on"), list):
            new["on"] = [
                [ns(c) for c in pair] if isinstance(pair, list) else pair for pair in clause["on"]
            ]
        ov = clause.get("overlap")
        if isinstance(ov, dict):
            new_ov = dict(ov)
            for side in ("src_env", "tgt_env"):
                if isinstance(ov.get(side), list):
                    new_ov[side] = [ns(f) for f in ov[side]]
            new["overlap"] = new_ov
        out.append(new)
    return out


def _stencil_loops(expr: Expr, locals_: set[str]) -> frozenset[str]:
    """The loop symbols of the operator ``makearray`` nodes in ``expr``: the
    names their values read in a subscript, which the pointwise lift binds later
    (esm-libraries-spec §4.7.5 step 2). A name in ``locals_`` is a variable, so
    it is never one of these."""
    return frozenset(
        leaf
        for node in walk_once(expr)
        if isinstance(node, ExprNode) and node.op == "makearray" and not node.output_idx
        for gather in walk_once(node)
        if isinstance(gather, ExprNode) and gather.op == "index"
        for subscript in gather.args[1:]
        for leaf in walk(subscript)
        if isinstance(leaf, str) and "." not in leaf and leaf not in locals_
    )


def _namespace_expr(
    expr: Expr,
    prefix: str,
    leave_alone: set[str] | None = None,
    subsystem_keys: set[str] | None = None,
    locals_: set[str] | None = None,
    bound: frozenset[str] = frozenset(),
    renames: dict[str, str] | None = None,
    memo: dict[tuple[int, frozenset[str]], Expr] | None = None,
) -> Expr:
    """Recursively prefix every variable reference in ``expr`` with ``prefix.``.

    A bare reference (no dot) is prefixed. A dotted reference is normally left
    alone (already fully namespaced), or skipped if it appears in ``leave_alone``
    (independent vars like ``t``, ``x``) — EXCEPT when its head segment is a key
    in ``subsystem_keys`` (a subsystem mounted on the model being namespaced,
    e.g. a data loader mounted under ``raw``). Such a reference is subsystem-
    LOCAL (``raw.fuel_model``) and must be qualified with the owner
    (``LANDFIRE.raw.fuel_model``) so it matches the lowered LoaderField /
    subsystem variable name; the bare "contains a dot ⇒ leave alone" rule cannot
    tell a subsystem-local reference from an already-absolute one.

    ``bound`` holds the loop symbols the enclosing nodes bind (esm-spec §4.3,
    "Shadowing"). A bare bound name is the loop index and is left alone; a
    dotted name is never a loop index, so its head is still checked against
    ``subsystem_keys``. Index-set names and loop symbols a node reads without
    binding them stay as written too.

    Event namespacing supplies ``renames`` for the free references, including
    names displaced by coupling. Unmapped names are kept as written.

    With ``memo``, a node object that occurs again under the same bound names
    becomes the same object. Every call given one ``memo`` must be over trees
    that stay alive meanwhile, with the other arguments the same.
    """
    if locals_ is not None:
        # The lift's loop goes around the whole expression, so a stencil's loop
        # symbol is one outside the stencil too.
        bound = bound | _stencil_loops(expr, locals_)
    return _namespace_bound(
        expr, prefix, leave_alone or set(), subsystem_keys, locals_, bound, renames, memo
    )


def _namespace_bound(
    expr: Expr,
    prefix: str,
    leave_alone: set[str],
    subsystem_keys: set[str] | None,
    locals_: set[str] | None,
    bound: frozenset[str],
    renames: dict[str, str] | None,
    memo: dict[tuple[int, frozenset[str]], Expr] | None,
) -> Expr:
    """:func:`_namespace_expr` below a node, where ``bound`` is complete."""
    if expr is None or _is_number(expr):
        return expr
    if isinstance(expr, str):
        if expr in leave_alone or expr in bound:
            return expr
        if renames is not None:
            renamed = renames.get(expr, expr)
        elif "." in expr:
            head = expr.split(".", 1)[0]
            if head in leave_alone or not subsystem_keys or head not in subsystem_keys:
                return expr  # already fully namespaced -> leave alone
            renamed = f"{prefix}.{expr}"  # subsystem-local reference -> qualify
        else:
            renamed = f"{prefix}.{expr}"
        return expr.carry_to(renamed) if isinstance(expr, AppliedName) else renamed
    if isinstance(expr, ExprNode):
        if memo is not None:
            done = memo.get((id(expr), bound))
            if done is not None:
                return done
        # A node's loop symbols — its ``output_idx`` entries, ``ranges`` keys
        # and an ``integral``'s ``var``, whatever its ``op`` (``faq``,
        # ``integral``, …) — are local to
        # its children and must not be namespaced. They are binder NAMES, not
        # child expressions — expr_walk never visits them — so the only special
        # handling needed is adding them to ``bound`` for the children that may
        # reference them.
        syms = [sym for sym in (expr.output_idx or ()) if isinstance(sym, str)]
        syms.extend((expr.ranges or {}).keys())
        if expr.var is not None:
            syms.append(expr.var)
        if locals_ is not None and expr.op == "faq":
            # The index sets it lists in ``args`` (esm-libraries-spec §4.7.5).
            syms.extend(
                a for a in expr.args if isinstance(a, str) and "." not in a and a not in locals_
            )
        child_bound = bound.union(syms) if syms else bound
        # Aggregate filter / key sub-nodes reference the SAME model-local
        # variables the body does (a sliver ``filter rg_A[a,o] > rg_atol``, a
        # ``distinct`` ``key``), so they must be namespaced identically — otherwise the
        # area matrix / bin key a downstream aggregate reads stays bare and
        # cannot be resolved after flatten (RFC §5.3). Range symbols stay local
        # via ``child_bound``.
        #
        # ``join`` carries its references as plain STRINGS (``on`` key columns,
        # an ``overlap``'s ``src_env`` / ``tgt_env``), so ``map_children`` never
        # visits them — but they resolve against the same registry every other
        # reference does, and after flattening that registry is namespaced
        # (§5.5.6). ``_namespace_join`` applies the same rule under the
        # declared-local gate, which is what distinguishes a model-local
        # value-invention buffer (``rg_src_bin``) from a document-scoped index
        # set (``sourceType``) or a loop symbol without needing an index-set
        # registry. This pass used to leave ``join`` alone for exactly that
        # reason; the gate removes the need to.
        #
        # ``map_children`` rebuilds via ``replace`` so closed-function metadata
        # (``name``, ``value``, ``handler_id``, ``table``, ``output``) is
        # preserved automatically. Hand-listing fields silently drops any new
        # ExprNode attribute and cost the SymPy bridge ``fn``-op support
        # before this fix (esm-6ka).
        out = map_children(
            expr,
            lambda c: _namespace_bound(
                c, prefix, leave_alone, subsystem_keys, locals_, child_bound, renames, memo
            ),
        )
        if locals_ and getattr(expr, "join", None):
            # THIS node's own loop symbols, not ``child_bound`` (which also holds
            # enclosing nodes'). A join column resolves against this node's
            # ``ranges``, so its own binders are the exact shadowing set — and a
            # node-local set is what lets every binding implement one rule.
            binders = set(expr.output_idx or ()) | set((expr.ranges or {}).keys())
            out = replace(out, join=_namespace_join(expr.join, binders, prefix, locals_))
        if memo is not None:
            memo[id(expr), bound] = out
        return out
    return expr


def _lhs_dependent_var(lhs: Expr) -> str | None:
    """The variable an equation's left-hand side defines or differentiates: ``x``
    for ``x`` and ``D(x, t)``, an element ``x[k]`` or ``D(x[k], t)`` of either, and
    either written per element, ``faq{k}(…)``. None for any other form (e.g. an
    algebraic constraint)."""
    while isinstance(lhs, ExprNode):
        if lhs.op == "faq":
            lhs = lhs.expr
        elif lhs.op in ("D", "index") and lhs.args:
            lhs = lhs.args[0]
        else:
            return None
    return lhs if isinstance(lhs, str) else None


def _derivative_node(lhs: Expr) -> ExprNode | None:
    """The ``D`` of a derivative equation's left-hand side ``D(x)``, or of its
    per-cell form ``faq{k}(D(x[k]))``; None for any other left-hand side."""
    if isinstance(lhs, ExprNode) and lhs.op == "faq":
        return _derivative_node(lhs.expr)
    return lhs if isinstance(lhs, ExprNode) and lhs.op == "D" else None


def _has_array_op(expr: Expr) -> bool:
    """Return True if ``expr`` contains any array op node."""
    return any(isinstance(node, ExprNode) and node.op in _ARRAY_OPS for node in walk_once(expr))


def _spatial_dims_in_expr(expr: Expr) -> list[str]:
    """Return the set of spatial dimension labels named by an unlowered spatial
    differential in ``expr``.

    Harvested STRUCTURALLY from every node's ``dim`` axis field (esm-spec §4.9.1),
    NOT from a list of op names: open-tier ops (``integral``, ``curl``, user ops)
    carry no spatial-detection privilege, so the signal is the ordinary
    axis-naming ``dim`` scalar field (which only an undiscretized differential
    node carries — no evaluable-core op uses it). A discretized system has already
    folded its spatial axes into array dimensions and carries no ``dim`` node, so
    it yields the empty set and stays a pure ODE (``independent_variables ==
    ["t"]``), exactly as before.
    """
    # ORDER-PRESERVING, deduplicated by first encounter. This used to be a
    # `set`, which destroyed the order the document declares its axes in and was
    # then re-imposed as `sorted()` by the caller -- so `full_coupled.esm`, whose
    # equations name lon, lat, lev in that order, came out lat, lev, lon.
    # esm-libraries-spec §4.7.5 step 4 makes ordering document order, and §4.7.6
    # says to add "each referenced spatial dimension" as the scan encounters it.
    # For a PDE the axis order is not cosmetic: it is the order a downstream
    # array layout follows.
    out: list[str] = []
    for node in walk_once(expr):
        if not isinstance(node, ExprNode):
            continue
        if node.dim:
            if node.dim not in out:
                out.append(node.dim)
        # `wrt` is the OTHER axis-naming scalar field, and a differential taken
        # with respect to anything but time names a spatial axis exactly as
        # `dim` does. §4.7.6 step 2: "`D` with `wrt != "t"`".
        #
        # This is not a return to op-name matching -- the docstring's argument
        # stands, and `wrt` is a structural field test, not a name test. It was
        # lost when the op-name list was removed, and losing it is not cosmetic:
        # a pure 1-D vertical-diffusion model written only with `D(c)/Dz` came
        # out with `independent_variables == ["t"]` and classified as an ODE.
        # Found by the Rust arm, which had a spec-citing test pinning the
        # correct behaviour and correctly refused to delete it to match a corpus.
        wrt = getattr(node, "wrt", None)
        if isinstance(wrt, str) and wrt and wrt != TIME_VAR:
            if wrt not in out:
                out.append(wrt)
    return out


# ============================================================================
# Coupling rule descriptions (kept compatible with the previous module)
# ============================================================================


def _describe_coupling(entry: CouplingEntry) -> str:
    if isinstance(entry, OperatorComposeCoupling):
        systems = " + ".join(entry.systems)
        rule = f"operator_compose({systems})"
        if entry.translate:

            def _tr(v: object) -> str:
                # Same leak as the transform above, latent: an object-valued
                # translate entry would otherwise render as a Python dict repr.
                #
                # The factor is coerced to float rather than interpolated as
                # authored. This text is NORMATIVE cross-language corpus content,
                # and interpolating the raw JSON value makes it depend on the
                # value's JSON TYPE: a factor written `2` would render "2" while
                # `2.0` renders "2.0", for the same number. Every other binding
                # renders a float. No fixture in the tree authors an integer
                # factor today, so this is a no-op on the current corpus and a
                # landmine removed rather than a change.
                if isinstance(v, dict):
                    target = v.get("to") or v.get("target") or v.get("var") or "?"
                    factor = v.get("factor")
                    if factor is None:
                        return f"{target}"
                    try:
                        factor = float(factor)
                    except (TypeError, ValueError):
                        pass  # a non-numeric factor is a validation error, not ours
                    return f"{target}*{factor}"
                return str(v)

            rule += (
                " [translate: "
                + ", ".join(f"{k}->{_tr(v)}" for k, v in entry.translate.items())
                + "]"
            )
        return rule
    if isinstance(entry, CouplingCouple):
        systems = " <-> ".join(entry.systems)
        return f"couple({systems})"
    if isinstance(entry, VariableMapCoupling):
        # A §10.4 Expression transform is an ExprNode, and interpolating it here
        # emits the DATACLASS REPR -- ~900 characters naming forty None-valued
        # optional fields of a Python implementation detail. That string then got
        # pinned in the shared corpus as normative cross-language text, which no
        # other binding can reproduce and which changes whenever the dataclass
        # gains a field. Julia, TypeScript and Go all render the word
        # `expression` here; match them.
        transform = entry.transform if is_named_transform(entry.transform) else "expression"
        rule = f"variable_map({entry.from_var} -> {entry.to_var}, transform={transform})"
        if entry.factor is not None:
            rule += f" [factor={entry.factor}]"
        return rule
    if isinstance(entry, OperatorApplyCoupling):
        return f"operator_apply({entry.operator})"
    if isinstance(entry, CallbackCoupling):
        return f"callback({entry.callback_id})"
    if isinstance(entry, EventCoupling):
        return f"event({entry.name or 'unnamed'}, {entry.event_type})"
    return f"unknown({type(entry).__name__})"


# ============================================================================
# Coupling preflight checks (spec §4.7.6)
# ============================================================================
#
# Port of EarthSciAST.jl/src/coupling_apply.jl ``_check_variable_map_units`` +
# ``_lookup_variable_units`` (called from flatten.jl Step 0b). The check is the
# only §4.7.6 preflight the Core tier implements.


def _lookup_model_units(model: Model, name: str) -> str | None:
    """Resolve a (possibly dotted, subsystem-nested) variable's declared units
    within ``model``. Returns None when the variable is missing or carries no
    declared units. Only Model subsystems are recursed into (mirrors Julia's
    Model-only method dispatch)."""
    var = model.variables.get(name)
    if var is not None:
        return var.units
    # Recurse into subsystems for nested names like "Inner.T".
    dot = name.find(".")
    if dot != -1:
        head, rest = name[:dot], name[dot + 1 :]
        sub = model.subsystems.get(head)
        if isinstance(sub, Model):
            return _lookup_model_units(sub, rest)
    return None


def _lookup_rsys_units(rs: ReactionSystem, name: str) -> str | None:
    """Resolve a species' or parameter's declared units within ``rs`` (recursing
    into subsystems for dotted names). Returns None when missing / unit-less."""
    for sp in rs.species:
        if sp.name == name:
            return sp.units
    for p in rs.parameters:
        if p.name == name:
            return p.units
    dot = name.find(".")
    if dot != -1:
        head, rest = name[:dot], name[dot + 1 :]
        sub = rs.subsystems.get(head)
        if sub is not None:
            return _lookup_rsys_units(sub, rest)
    return None


def _lookup_variable_units(esm_file: EsmFile, qualified: str) -> str | None:
    """Look up a dot-qualified variable's declared units across models,
    subsystems, and reaction systems (species + parameters). Returns None when
    the variable is missing or carries no declared units."""
    parts = qualified.split(".")
    if len(parts) < 2:
        return None
    root = parts[0]
    tail = ".".join(parts[1:])
    model = esm_file.models.get(root)
    if model is not None:
        return _lookup_model_units(model, tail)
    rs = esm_file.reaction_systems.get(root)
    if rs is not None:
        return _lookup_rsys_units(rs, tail)
    return None


def _check_variable_map_units(esm_file: EsmFile, coupling_entries: list[CouplingEntry]) -> None:
    """Raise :class:`DomainUnitMismatchError` for any ``identity``-transform
    ``variable_map`` whose ``from``/``to`` variables carry declared, non-empty,
    and DIFFERENT units (spec §4.7.6).

    Port of EarthSciAST.jl's ``_check_variable_map_units``. ``param_to_var`` and
    ``conversion_factor`` transforms are exempt: ``conversion_factor`` declares
    the conversion explicitly; ``param_to_var`` does not imply unit equivalence
    at the mapping site. An expression transform (ExprNode) is likewise not
    ``"identity"`` and is skipped. No error is raised when either unit is
    absent/empty or when the two units match.
    """
    for entry in coupling_entries:
        if not isinstance(entry, VariableMapCoupling):
            continue
        if entry.transform != "identity" or not is_named_transform(entry.transform):
            continue
        src_units = _lookup_variable_units(esm_file, entry.from_var or "")
        tgt_units = _lookup_variable_units(esm_file, entry.to_var or "")
        if not src_units or not tgt_units:
            continue
        if src_units != tgt_units:
            raise DomainUnitMismatchError(
                f"variable {entry.from_var!r} has units {src_units!r} on source "
                f"and {tgt_units!r} on target"
            )


# ============================================================================
# Per-system collection (model + reaction systems lowered to ODEs)
# ============================================================================


@dataclass
class _ComponentSystem:
    """Internal representation of one system before merging."""

    name: str
    state_vars: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    parameters: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    observed: OrderedDict[str, FlattenedVariable] = field(default_factory=OrderedDict)
    declaration_order: list[str] = field(default_factory=list)
    equations: list[FlattenedEquation] = field(default_factory=list)
    loader_fields: list[LoaderField] = field(default_factory=list)
    guesses: dict[str, Expr] = field(default_factory=dict)

    def merge(self, other: _ComponentSystem) -> None:
        """Fold ``other``'s tables into this component (last-writer-wins for the
        variable dicts, order-preserving append for equations/loader fields).

        The single place the five per-system tables are combined — used to pull
        a subsystem into its parent and, in ``_assemble_system``, to fold every
        component into one bag. Centralizing it removes the "add a sixth field,
        forget a merge site" hazard the hand-enumerated versions carried.
        """
        self.state_vars.update(other.state_vars)
        self.parameters.update(other.parameters)
        self.observed.update(other.observed)
        self.declaration_order.extend(other.declaration_order)
        self.equations.extend(other.equations)
        self.loader_fields.extend(other.loader_fields)
        self.guesses.update(other.guesses)

    def in_declaration_order(
        self, table: OrderedDict[str, FlattenedVariable]
    ) -> OrderedDict[str, FlattenedVariable]:
        """``table`` with the declared names first, in the order they are declared."""
        ordered = OrderedDict((v, table[v]) for v in self.declaration_order if v in table)
        for var, value in table.items():
            ordered.setdefault(var, value)
        return ordered

    def make_state(self, name: str) -> None:
        """File an observed as a state: a merge gave its definition a derivative."""
        new = name not in self.state_vars
        self.state_vars[name] = replace(self.observed.pop(name), type="state")
        if new:
            self.state_vars = self.in_declaration_order(self.state_vars)


def _namespace_variable_update(
    update: Any,
    prefix: str,
    leave_alone: set[str],
    subsystem_keys: set[str],
    locals_: set[str],
) -> Any:
    """Namespace the expression-bearing slots of a variable's ``update`` rules.

    The conversion's file variable denotes the incoming data.
    """

    def ns(expr: Expr, bound: frozenset[str]) -> Expr:
        return _namespace_expr(expr, prefix, leave_alone, subsystem_keys, locals_, bound)

    return _map_update_expressions(update, ns)


def _map_update_expressions(update: Any, transform: Callable[[Expr, frozenset[str]], Expr]):
    """Map component references in triggers, values and source conversions."""
    if update is None:
        return update
    rules = update if isinstance(update, list) else [update]
    empty: frozenset[str] = frozenset()
    out = []
    changed = False
    for rule in rules:
        when = getattr(rule, "when", None)
        expression = getattr(rule, "expression", None)
        source = getattr(rule, "from_source", None)
        new_when = transform(when, empty) if when is not None else None
        new_expression = transform(expression, empty) if expression is not None else None
        new_source = source
        if source is not None and source.unit_conversion is not None:
            conversion = transform(source.unit_conversion, frozenset({source.file_variable}))
            if conversion is not source.unit_conversion:
                new_source = replace(source, unit_conversion=conversion)
        if new_when is not when or new_expression is not expression or new_source is not source:
            changed = True
            rule = replace(rule, when=new_when, expression=new_expression, from_source=new_source)
        out.append(rule)
    if not changed:
        return update
    return out if isinstance(update, list) else out[0]


def _namespace_lhs(lhs: Expr, rhs: Expr, namespace: Callable[..., Expr]) -> Expr:
    """Namespace an equation's left-hand side.

    In a bare-index definition ``index(V, k…) ~ faq{k…}(…)`` the right-hand
    side's ``output_idx`` binds the subscripts (esm-spec §6.3.1), so they are
    loop symbols and stay as written; ``V`` is a variable whatever its name.
    """
    if not (isinstance(lhs, ExprNode) and lhs.op == "index" and lhs.args):
        return namespace(lhs)
    symbols = rhs.output_idx if isinstance(rhs, ExprNode) and rhs.op == "faq" else None
    bound = frozenset(s for s in symbols or () if isinstance(s, str))
    operand, *subscripts = lhs.args
    return replace(
        lhs,
        args=[_namespace_lhs(operand, rhs, namespace)]
        + [namespace(s, bound=bound) for s in subscripts],
    )


#: The coordinate names an initialization equation may read undeclared
#: (esm-spec §4.9.1 clause (iii)).
_CONVENTIONAL_COORDINATES = frozenset({"x", "y", "z", "lon", "lat", "lev"})


def _document_coordinates(esm_file: EsmFile) -> frozenset[str]:
    """The coordinate names in scope in every equation of the document
    (esm-spec §4.9.1): (i) each key of ``index_sets`` and (ii) each axis an
    expression node names."""
    names = set(esm_file.index_sets or {})
    components: list[Any] = [*esm_file.models.values(), *esm_file.reaction_systems.values()]
    while components:
        component = components.pop()
        components.extend(component.subsystems.values())
        # A model's equations, or a reaction system's constraints.
        for eq in getattr(component, "equations", None) or getattr(
            component, "constraint_equations", ()
        ):
            names.update(_spatial_dims_in_expr(eq.lhs), _spatial_dims_in_expr(eq.rhs))
    return frozenset(names)


def _namespace_equations(
    equations: list,
    component: _ComponentSystem,
    prefix: str,
    leave_alone: set[str],
    subsystem_keys: set[str] | None = None,
    locals_: set[str] | None = None,
    coordinates: frozenset[str] = frozenset(),
) -> None:
    """Namespace both sides of each equation and append it to ``component``.

    Factored out of the model / reaction-system collectors, which otherwise each
    repeat the "namespace lhs, namespace rhs, append a FlattenedEquation tagged
    with the system prefix" wire verbatim. ``prefix`` is the full dotted path, so
    it is both the slot owner and the one origin of the equation's contribution.

    A coordinate stays as written (esm-spec §4.9.1): a name of ``coordinates``,
    or in an initialization equation a conventional one, that the component
    does not declare.
    """
    declared = locals_ or set()
    ordinary = leave_alone | (coordinates - declared)
    initialization = ordinary | (_CONVENTIONAL_COORDINATES - declared)

    def scope(names: set[str]) -> Callable[..., Expr]:
        return partial(
            _namespace_expr,
            prefix=prefix,
            leave_alone=names,
            subsystem_keys=subsystem_keys,
            locals_=locals_,
            memo={} if sharing_is_on() else None,
        )

    in_ordinary, in_initialization = scope(ordinary), scope(initialization)
    for eq in equations:
        namespace = in_initialization if is_initial_condition(eq) else in_ordinary
        lhs = _namespace_lhs(eq.lhs, eq.rhs, namespace)
        # Written out in its loops (esm-libraries-spec §4.7.5 step 2), so that a
        # later step may move it to another equation.
        rhs = in_left_hand_frame(lhs, namespace(eq.rhs, bound=faq_loop_symbols(eq.lhs)))
        component.equations.append(
            FlattenedEquation(
                lhs=lhs,
                rhs=rhs,
                source_system=prefix,
                # §4.7.5 steps 1-2: one contribution, authored by this component
                # (a reaction system's derived ODEs included).
                contributions=[Contribution(rhs, [TermOrigin(component=prefix)])],
            )
        )


def _data_source_fields(
    parameters: Iterable[tuple[str, Any]],
    full_prefix: str,
    data_sources: dict[str, DataSource] | None,
) -> list[LoaderField]:
    """Every data-fed parameter of one component, as a :class:`LoaderField`.

    ``parameters`` yields ``(local name, declaration)`` pairs in declaration
    order: a model's ``parameter`` variables or a reaction system's
    ``parameters`` (esm-libraries-spec §4.7.5 step 4 counts both).

    A parameter whose ``update`` is ``kind: "data"`` reads one ``file_variable``
    of the named document-scoped source (esm-spec §8.5). Its cadence follows the
    SOURCE, not its own declaration (CONFORMANCE_SPEC §5.7.2): a source WITH a
    ``temporal`` block refreshes per record (``discrete``); one without is read
    once (``const``). An unresolvable source keeps the ``discrete`` seed —
    `data_source_undefined` is the validator's finding, not flatten's.
    """
    sources = data_sources or {}
    fields: list[LoaderField] = []
    for var_name, var in parameters:
        if var.update is None:
            continue
        rules = var.update if isinstance(var.update, list) else [var.update]
        for rule in rules:
            if rule.kind != "data" or rule.from_source is None:
                continue
            source = sources.get(rule.source)
            if source is None:
                continue
            fields.append(
                LoaderField(
                    name=f"{full_prefix}.{var_name}",
                    owner=full_prefix,
                    subkey=rule.source,
                    var=rule.from_source.file_variable,
                    data_source=source,
                    cadence="discrete" if source.temporal is not None else "const",
                    unit_conversion=rule.from_source.unit_conversion,
                )
            )
    return fields


def _frame_symbol_occurs_free(
    expr: Expr, syms: Set[str], without: set[tuple[int, frozenset[str]]] | None = None
) -> bool:
    """Does any of ``syms`` occur as a bare reference not rebound by an aggregate?

    The discriminator for :func:`normalize_indexed_definitions`: a right-hand
    side that mentions the LHS frame's own index symbols is a PER-CELL body and
    needs the frame wrapped around it; one that does not (a literal, a whole-array
    expression, or an aggregate that binds those symbols itself) is already the
    whole array. Mirrors Julia's use of ``free_variables``, which subtracts
    aggregate binders — :func:`earthsci_ast.expression.free_variables` does not,
    so the binder-aware walk lives here. ``without`` holds the nodes found to
    have none of some symbols free, with those symbols.
    """
    if isinstance(expr, str):
        return expr in syms
    if not isinstance(expr, ExprNode):
        return False
    without = set() if without is None else without
    key = (id(expr), frozenset(syms))
    if key in without:
        return False
    inner = key[1]
    if is_aggregate_op(expr.op):
        inner = inner.difference(expr.output_idx or (), expr.ranges or ())
    if inner and any(
        _frame_symbol_occurs_free(child, inner, without) for child in iter_children(expr)
    ):
        return True
    without.add(key)
    return False


def _indexed_definition_frame(
    lhs: Expr, variables: Mapping[str, Any], states: Container[str]
) -> tuple[str, list[str]] | None:
    """``(y, frame)`` when ``lhs`` is the shell ``faq{k}(y[k])`` that defines the
    whole array ``y`` (esm-spec §6.3.1), else None.

    Recognition is deliberately narrow: the shell must carry no
    ``filter`` / ``join`` / ``key`` / ``distinct``; its ``output_idx`` must be
    non-empty (a scalar reduction is no frame); its ``ranges`` must bind exactly
    those symbols; the gather must be the IDENTITY on the frame; and the
    addressed variable must be one of ``variables`` that is not in ``states``
    and whose declared ``shape`` has the frame's rank.

    Only the ``faq`` shell is recognized. The bare ``index(V, i)`` spelling
    §6.3.1's worked example uses is run by
    :func:`earthsci_ast.system_resolution._bare_index_definition_rhs`.
    """
    if not (isinstance(lhs, ExprNode) and is_aggregate_op(lhs.op)):
        return None
    if any(getattr(lhs, f, None) is not None for f in ("filter", "join", "key")):
        return None
    # ``distinct`` is a BOOLEAN whose absence MEANS false ("Absent => false
    # (ordinary array-producing reduction), exactly as today" -- esm-schema
    # ExpressionNode.distinct), so only a TRUE one is the set-semantics shell
    # that computes rather than addresses. Julia's
    # ``_rewrite_indexed_observed_lhs`` tests ``distinct !== true``.
    if getattr(lhs, "distinct", None):
        return None
    frame = [s for s in (lhs.output_idx or []) if isinstance(s, str)]
    if not frame or len(frame) != len(lhs.output_idx or []):
        return None
    ranges = lhs.ranges if isinstance(lhs.ranges, dict) else {}
    if set(ranges) != set(frame):
        return None
    body = lhs.expr
    if not (isinstance(body, ExprNode) and body.op == "index" and body.args):
        return None
    head = body.args[0]
    if not isinstance(head, str) or list(body.args[1:]) != frame:
        return None
    var = variables.get(head)
    if var is None or head in states or len(var.shape or []) != len(frame):
        return None
    return head, frame


def _equations_per_target(equations: Iterable[Any]) -> Counter[str]:
    """How many of ``equations`` write each unknown."""
    return Counter(name for eq in equations for name in lhs_targets(eq.lhs))


def _refuse_indexed_extent_mismatch(model: Model, index_sets: dict[str, Any] | None) -> None:
    """``array_shape_mismatch`` for an indexed definition that is the only equation
    of its array and does not range over the declared extents (esm-spec §6.3.1)."""
    states = set(ode_states(model))
    unknowns = {n: v for n, v in model.variables.items() if v.type == "unknown"}
    writing = _equations_per_target(model.equations)
    for eq in model.equations:
        found = _indexed_definition_frame(eq.lhs, unknowns, states)
        if found is None or writing[found[0]] > 1:
            continue
        shape = unknowns[found[0]].shape
        mismatch = indexed_observed_extent_mismatch(found[0], shape, eq.lhs, index_sets)
        if mismatch is not None:
            raise FlattenError(mismatch)


def normalize_indexed_definitions(flat: FlattenedSystem) -> FlattenedSystem:
    """``flat`` with each INDEXED array definition rewritten to the bare one.

    esm-spec §6.3.1 admits two LHS spellings for the equation that DEFINES an
    unknown — bare (``y ~ f(…)``) and indexed (``y[k] ~ f(…)``, "which defines the
    whole array ``y``") — and the flattened system keeps the one the document
    wrote. This binding's array build runs the bare one only: its algebraic
    elimination substitutes indexed reads, and a per-cell right-hand side under
    an indexed left-hand side matches no driver case. The build rewrites the
    spelling once, before any of its passes look, so both spellings give one
    answer (issue #232). An equation that writes some of the array's cells, or
    visits them in another order, keeps its left-hand side, and so does one whose
    right-hand side reads the frame inside an array: the balance check reads its
    region (§4.9.4), and
    :func:`earthsci_ast.piecewise_definitions.combine_piecewise_definitions`
    writes the whole definition. Returns ``flat`` itself when nothing matches.
    """
    from .piecewise_definitions import cell_expression
    from .region_cover import declared_space

    index_sets = flat.index_sets or {}
    writing = _equations_per_target(flat.equations)
    unknowns = {**flat.state_variables, **flat.observed_variables}
    states = _integrated_state_names(flat)
    equations: list[FlattenedEquation] = []
    changed = False
    for eq in flat.equations:
        found = _indexed_definition_frame(eq.lhs, unknowns, states)
        if found is not None and (
            writing[found[0]] > 1
            or cell_expression(eq.lhs, eq.rhs) is not None
            or any(
                isinstance(r, (list, tuple)) and len(r) == 3 and r[1] != 1
                for r in eq.lhs.ranges.values()
            )
            or None
            not in (
                region := lhs_region(eq.lhs, index_sets),
                space := declared_space(unknowns[found[0]].shape, index_sets),
            )
            and region != space
        ):
            found = None
        if found is not None:
            head, frame = found
            shell = eq.lhs

            # A per-cell body takes the LHS's own frame, so the definition
            # denotes the whole array exactly as the bare spelling would.
            def whole(rhs: Expr, shell=shell, frame=frame) -> Expr:
                if not _frame_symbol_occurs_free(rhs, set(frame)):
                    return rhs
                return replace(shell, args=[], expr=rhs)

            eq = replace(
                eq,
                lhs=head,
                rhs=whole(eq.rhs),
                contributions=[Contribution(whole(eq.rhs), _union_origins(eq.contributions))],
            )
            changed = True
        equations.append(eq)
    return replace(flat, equations=equations) if changed else flat


def _collect_model(
    name: str,
    model: Model,
    prefix: str | None = None,
    data_sources: dict[str, DataSource] | None = None,
    index_sets: dict[str, Any] | None = None,
    coordinates: frozenset[str] = frozenset(),
    dotted: DottedTargets = DottedTargets(),
) -> _ComponentSystem:
    """Collect a Model (recursively, including subsystems) into a _ComponentSystem.
    ``dotted`` holds the unknowns the document's equations target by a dotted name."""
    full_prefix = prefix or name
    component = _ComponentSystem(name=full_prefix)

    # The two §6.3.1 sets the buckets below need.
    # `observed` is every unknown an equation defines at either spelling, and
    # `inlined_unknowns` is the narrower strict `y ~ f(…)` set §6.3.1 sanctions
    # for INLINING specifically, so their difference is exactly the arrayed
    # observeds that materialize into a buffer instead of being substituted away.
    with reading_unchanged_models():
        observed = set(observed_unknowns(model))
        inlined = set(inlined_unknowns(model))
        states = set(ode_states(model))
        _refuse_indexed_extent_mismatch(model, index_sets)
    for var_name in model.variables:
        full_name = f"{full_prefix}.{var_name}"
        if full_name in dotted.differentiated:
            observed.discard(var_name)
        elif full_name in dotted.defined and var_name not in states:
            observed.add(var_name)
            if full_name in dotted.bare:
                inlined.add(var_name)
    materialized = observed - inlined

    # The namespacing scope, hoisted ABOVE the variable loop because a
    # parameter's `update` expressions are namespaced inside it (they are
    # ordinary references in this component's scope). Otherwise exactly the
    # scope `_namespace_equations` uses below.
    #
    # `_var` is a placeholder used by operator_compose; never namespace it.
    leave_alone = {"t", PLACEHOLDER_VAR}
    # Subsystem keys mounted on this model (nested models): references rooted at
    # one of these are subsystem-LOCAL and must be qualified with the model
    # prefix to match the lowered subsystem name (see _namespace_expr).
    sub_keys = set(model.subsystems.keys())
    # The component's own declared names — the gate for namespacing the
    # plain-string references a ``join`` clause carries (§5.5.6). Mirrors Julia
    # ``_collect_model!``'s ``local_names`` and Rust ``build_model_block``'s
    # ``locals``.
    locals_ = set(model.variables.keys()) | sub_keys

    for var_name, var in model.variables.items():
        namespaced = f"{full_prefix}.{var_name}"
        component.declaration_order.append(namespaced)
        if var.type == "parameter":
            role = "parameter"
        elif var.type != "unknown":
            # Fail closed on a retired 0.x type rather than silently filing it
            # with the unknowns: `state` / `observed` / `brownian` / `discrete`
            # are gone (esm-spec §6.3), and a document still carrying one is a
            # document this binding must not pretend to understand.
            raise FlattenError(
                f"variable '{full_prefix}.{var_name}' declares type "
                f"'{var.type}', which esm 1.0.0 removed; the declared types are "
                f"'unknown' and 'parameter' (esm-spec §6.3)"
            )
        elif var_name in observed:
            role = "observed"
        else:
            role = "state"
        flat_var = FlattenedVariable(
            name=namespaced,
            type=role,
            units=var.units,
            default=var.default,
            description=var.description,
            source_system=full_prefix,
            shape=list(var.shape) if var.shape is not None else None,
            # A parameter's `update` rules carry EXPRESSIONS — the `when`
            # trigger and the value `expression` — whose free names are
            # ordinary references in this component's scope, so they namespace
            # exactly like an equation side. Julia's
            # `namespacing.jl::_namespace_variable_update` has always done
            # this; passing them through bare left this binding out of step
            # with the reference implementation, and left the names beyond the
            # reach of every later rewrite that keys on the namespaced form.
            update=_namespace_variable_update(
                var.update, full_prefix, leave_alone, sub_keys, locals_
            ),
            distribution=var.distribution,
            element_type=var.element_type,
            lb=var.lb,
            ub=var.ub,
        )
        # A reference bound is namespaced in the scope the equations below are.
        flat_var = _map_bounds(
            flat_var,
            lambda ref: _namespace_expr(ref, full_prefix, leave_alone, sub_keys, locals_),
        )
        # esm-libraries-spec §4.7.5 step 4: the two maps are NOT a partition.
        # `observed_variables` is the CLASSIFICATION — every unknown an equation
        # defines, at either LHS spelling — while `state_variables` is the
        # SOLVED-FOR VECTOR. A scalar observed is eliminated by substitution and
        # is in the first only; an arrayed observed materializes into a buffer
        # the solver must allocate and is in BOTH, exactly as an algebraic
        # unknown is in `state_variables` and `algebraic_variables` at once.
        if role == "parameter":
            component.parameters[namespaced] = flat_var
        elif role == "observed":
            component.observed[namespaced] = flat_var
            if var_name in materialized:
                component.state_vars[namespaced] = flat_var
        else:
            component.state_vars[namespaced] = flat_var

    # An observed unknown's defining relation is now an ORDINARY equation with a
    # bare-variable LHS, so the separate `variables[v].expression` lowering that
    # used to run here is gone: `_namespace_equations` below carries it.
    _namespace_equations(
        model.equations,
        component,
        full_prefix,
        leave_alone,
        subsystem_keys=sub_keys,
        locals_=locals_,
        coordinates=coordinates,
    )

    # A deprecated `initialization_equations` block on a model built in code
    # (a loaded document's was rewritten at the wire boundary, esm-spec
    # §11.4.4): read as the loader reads it.
    legacy, legacy_guesses = _legacy_initialization_equations(model)
    # The model's `guesses` (esm-spec §6.2), namespaced: starting points of
    # the initialization system's unknowns (§11.4.3).
    guesses = {**legacy_guesses, **(getattr(model, "guesses", None) or {})}
    for gname, gexpr in guesses.items():
        component.guesses[
            _namespace_expr(
                gname,
                full_prefix,
                leave_alone=leave_alone,
                subsystem_keys=sub_keys,
                locals_=locals_,
            )
        ] = _namespace_expr(
            gexpr, full_prefix, leave_alone=leave_alone, subsystem_keys=sub_keys, locals_=locals_
        )

    if legacy:
        _namespace_equations(
            legacy,
            component,
            full_prefix,
            leave_alone,
            subsystem_keys=sub_keys,
            locals_=locals_,
            coordinates=coordinates,
        )

    # Data-fed parameters (esm-spec §8.5): the simulator executes each source at
    # its cadence and binds the array under the parameter's namespaced name.
    model_parameters = ((n, v) for n, v in model.variables.items() if v.type == "parameter")
    component.loader_fields.extend(_data_source_fields(model_parameters, full_prefix, data_sources))

    for sub_name, sub_model in model.subsystems.items():
        sub_prefix = f"{full_prefix}.{sub_name}"
        sub_component = _collect_model(
            sub_name, sub_model, sub_prefix, data_sources, index_sets, coordinates, dotted
        )
        component.merge(sub_component)

    return component


def _collect_reaction_system(
    name: str,
    rs: ReactionSystem,
    prefix: str | None = None,
    data_sources: dict[str, DataSource] | None = None,
    coordinates: frozenset[str] = frozenset(),
) -> _ComponentSystem:
    """Collect a ReactionSystem (lowered through derive_odes) into a _ComponentSystem.

    Species become state variables; reaction parameters become parameters;
    rate laws are converted to dN_i/dt equations via mass-action kinetics.
    Constraint equations are passed through.

    EXCEPT a reservoir species (``constant: true``, §7.4), which becomes a
    PARAMETER: the spec holds its concentration fixed and emits no ODE for it
    (``derive_odes``/``lower_reactions_to_equations`` already skip its
    equation), so it is not a state. Its ``default`` carries over as the
    parameter's fixed value, so it still reads as a concentration in every rate
    law. Mirrors the Julia reference (namespacing.jl
    ``_collect_reaction_system!``, ``target = sp.constant === true ? params :
    states``).
    """
    full_prefix = prefix or name
    component = _ComponentSystem(name=full_prefix)

    has_reactions = bool(rs.reactions)
    derived: Model | None = None
    if has_reactions:
        derived = derive_odes(rs)

    leave_alone = {"t", PLACEHOLDER_VAR}

    for species in rs.species:
        namespaced = f"{full_prefix}.{species.name}"
        component.declaration_order.append(namespaced)
        if species.constant is True:
            # Reservoir species: held fixed, no ODE — lower to a parameter whose
            # value is the species' default (see docstring). It still resolves
            # as a concentration factor wherever a rate law references it.
            component.parameters[namespaced] = FlattenedVariable(
                name=namespaced,
                type="parameter",
                units=species.units,
                default=species.default,
                description=species.description,
                source_system=full_prefix,
            )
        else:
            component.state_vars[namespaced] = FlattenedVariable(
                name=namespaced,
                type="species",
                units=species.units,
                default=species.default,
                description=species.description,
                source_system=full_prefix,
            )

    for param in rs.parameters:
        namespaced = f"{full_prefix}.{param.name}"
        default_value: Any = None
        if isinstance(param.value, (int, float)):
            default_value = param.value
        # The §6.3 value model travels with the parameter, exactly as it does
        # out of `_collect_model`. ``update`` above all: it is the only channel
        # binding a parameter to a data source (esm-spec §5.4), so dropping it
        # here would flatten a data-driven parameter into a constant — and
        # `update` is the sole seed of the DISCRETE cadence class
        # (CONFORMANCE_SPEC §5.7.2). Mirrors the Julia reference
        # (namespacing.jl `_collect_reaction_system!`).
        component.parameters[namespaced] = FlattenedVariable(
            name=namespaced,
            type="parameter",
            units=param.units,
            default=default_value,
            description=param.description,
            source_system=full_prefix,
            shape=param.shape,
            update=param.update,
            distribution=param.distribution,
        )

    # Data-fed parameters (esm-spec §8.5), after the models' and in the
    # reaction system's declaration order.
    component.loader_fields.extend(
        _data_source_fields(((p.name, p) for p in rs.parameters), full_prefix, data_sources)
    )

    # Declared local names for the §5.5.6 `join` gate: a reaction system's
    # species and parameters (mirrors Julia `_collect_reaction_system!`).
    rs_locals = {sp.name for sp in rs.species} | {p.name for p in rs.parameters}

    if derived is not None:
        _namespace_equations(
            derived.equations,
            component,
            full_prefix,
            leave_alone,
            locals_=rs_locals,
            coordinates=coordinates,
        )

    _namespace_equations(
        rs.constraint_equations,
        component,
        full_prefix,
        leave_alone,
        locals_=rs_locals,
        coordinates=coordinates,
    )

    for sub_name, sub_rs in rs.subsystems.items():
        sub_prefix = f"{full_prefix}.{sub_name}"
        sub_component = _collect_reaction_system(
            sub_name, sub_rs, sub_prefix, data_sources, coordinates
        )
        component.merge(sub_component)

    return component


# ============================================================================
# Coupling resolution
# ============================================================================


def _qualify_translate_endpoint(name: str, system: str) -> str:
    """Put one ``translate`` endpoint into the namespaced form the matcher uses.

    ``translate`` endpoints are authored in either form -- bare (``"O3"``) or
    fully namespaced (``"ChemistrySystem.O3"``) -- but matching runs against the
    NAMESPACED dependent variable of a flattened equation. An endpoint left bare
    can therefore never match, which is why a correctly spelled bare map was a
    silent no-op: the lookup missed, and the bare-name fallback then searched A
    for the wrong short name (B's spelling, not A's) and missed too.

    A bare endpoint is qualified with the system it belongs to, per §10.2's
    direction rule: a KEY belongs to ``systems[0]``, a VALUE to ``systems[1]``.
    An endpoint that already carries a dot is left ALONE -- it is either already
    namespaced or names a subsystem path, and re-prefixing it would break it.

    Only the BARE ``_var`` is exempt from namespacing: it is a GLOBAL sentinel
    (esm-spec §6.4). The placeholder spellings of a translate VALUE are exactly
    ``_var`` and ``"B._var"`` (B is ``systems[1]``). Any other ``X._var``
    (``A._var``, ``Other._var``) is an ordinary dotted name, returned unchanged
    like every dotted name; since ``_var`` is reserved it names nothing, so it
    matches nothing. ``"B._var"`` is the redundant spelling §10.2 requires to
    stay harmless, and it does: placeholder expansion runs BEFORE translate
    matching (esm-libraries-spec §4.7.1), so that equation is already a DIRECT
    match, which takes precedence over this map.
    """
    if not name or name == PLACEHOLDER_VAR:
        return name
    if "." in name or not system:
        return name
    return f"{system}.{name}"


def _translate_pairs(
    systems: list[str] | None, translate: dict[str, Any] | None
) -> Iterator[tuple[str, str | None, float]]:
    """Each ``translate`` entry as ``(A endpoint, B endpoint, factor)``, both
    endpoints qualified by :func:`_qualify_translate_endpoint` (a key against
    ``systems[0]``, a value against ``systems[1]``). The B endpoint is ``None``
    when an object value names no variable."""
    systems = list(systems or [])
    a_sys = systems[0] if len(systems) > 0 else ""
    b_sys = systems[1] if len(systems) > 1 else ""
    for a_name, v in (translate or {}).items():
        a_q = _qualify_translate_endpoint(a_name, a_sys)
        if isinstance(v, dict):
            b_name = v.get("to") or v.get("target") or v.get("var")
            b_q = _qualify_translate_endpoint(b_name, b_sys) if isinstance(b_name, str) else None
            yield a_q, b_q, float(v.get("factor", 1.0))
        elif isinstance(v, str):
            yield a_q, _qualify_translate_endpoint(v, b_sys), 1.0


def unresolved_translate_endpoints(
    systems: list[str] | None,
    translate: dict[str, Any] | None,
    declared: Container[str],
    mounts: Iterable[str] = (),
) -> list[str]:
    """The qualified ``translate`` endpoints that name no declared variable.

    esm-spec §10.2 "Every endpoint names a variable": once qualified, every key
    and every value names a variable some component declares (``declared``, the
    keys of :func:`declared_scoped_members`). The only exemption is a VALUE of
    ``_var`` or ``"<systems[1]>._var"``, the placeholder. An endpoint beneath a
    mount not yet resolved (``mounts``) is deferred, as every other scoped
    reference is.
    """
    systems = list(systems or [])
    b_sys = systems[1] if len(systems) > 1 else ""
    placeholders = {PLACEHOLDER_VAR, f"{b_sys}.{PLACEHOLDER_VAR}"}
    mount_prefixes = tuple(f"{m}." for m in mounts)
    out: list[str] = []
    reported: set[str] = set()
    for a_q, b_q, _factor in _translate_pairs(systems, translate):
        for name, is_value in ((a_q, False), (b_q, True)):
            if name is None or (is_value and name in placeholders):
                continue
            if name in declared or name.startswith(mount_prefixes) or name in reported:
                continue
            reported.add(name)
            out.append(name)
    return out


def _build_translate_map(
    entry: OperatorComposeCoupling,
) -> dict[str, tuple[str, float]]:
    """Normalize the operator_compose ``translate`` dict, INVERTED for matching.

    The authored direction is normative and is not symmetric (esm-spec §10.2,
    esm-libraries-spec §4.7.1 step 2): for ``"systems": [A, B]`` every KEY names
    a variable of ``A`` and every VALUE names a variable of ``B``.

    The matching loop in :func:`_apply_operator_compose` walks *B's* equations,
    so it needs the map the other way round. This returns the INVERSE:
    ``{b_name: (a_name, factor)}``. Indexing the authored (A-keyed) map by B's
    dependent variable is the bug this function exists to prevent -- it makes a
    correctly spelled ``translate`` map match nothing at all.

    Both endpoints are put into namespaced form first; see
    :func:`_qualify_translate_endpoint`.
    """
    return {
        b_q: (a_q, factor)
        for a_q, b_q, factor in _translate_pairs(entry.systems, entry.translate)
        if b_q
    }


def _compose_renames(acc: dict[str, str], new: dict[str, str]) -> None:
    """Fold a merge's fresh rename map into the running document-wide one.

    Renames CHAIN. If an earlier ``operator_compose`` merged ``B.x`` onto
    ``A.x`` and a later one merges ``A.x`` onto ``C.x``, a document that still
    names ``B.x`` must land on ``C.x`` — so the accumulated map's VALUES are
    retargeted through the new map before the new pairs are added.
    """
    for gone, survivor in acc.items():
        acc[gone] = new.get(survivor, survivor)
    acc.update(new)


def _retarget_translate_map(
    translate: dict[str, tuple[str, float]],
    renames: dict[str, str],
) -> dict[str, tuple[str, float]]:
    """Rewrite a built ``translate`` map off names an earlier merge deleted.

    Both endpoints are rewritten: an earlier entry may have consumed either the
    A-side or the B-side spelling this entry names (issue #230).
    """
    if not renames:
        return translate
    return {
        renames.get(b_name, b_name): (renames.get(a_name, a_name), factor)
        for b_name, (a_name, factor) in translate.items()
    }


def _retarget_pending_entry(entry: CouplingEntry, renames: dict[str, str]) -> CouplingEntry:
    """Rewrite a not-yet-applied coupling entry's BY-NAME endpoints (issue #230).

    ``operator_compose`` runs before ``couple`` and ``variable_map`` (§4.7.5
    step 3 ordering), and a renaming merge DELETES the spelling it consumed.
    The document-wide retarget (:func:`_retarget_merged_names`) reaches equation
    ASTs only — a connector's ``from``/``to`` and a ``variable_map``'s
    ``from``/``to`` are plain scoped-reference STRINGS carried on the entry, so
    an entry that has not run yet can still name a state that has moved.
    Resolve those endpoints onto the surviving spelling rather than let them
    dangle. The entry is COPIED: the source document keeps what its author
    wrote, so the round-trip is unaffected.
    """
    if not renames:
        return entry
    if isinstance(entry, CouplingCouple):
        if not entry.connector or not entry.connector.equations:
            return entry
        eqs = [
            replace(
                ceq,
                from_var=renames.get(ceq.from_var, ceq.from_var),
                to_var=renames.get(ceq.to_var, ceq.to_var),
                expression=(
                    rename_names(ceq.expression, renames) if ceq.expression is not None else None
                ),
            )
            for ceq in entry.connector.equations
        ]
        return replace(entry, connector=Connector(equations=eqs))
    if isinstance(entry, VariableMapCoupling):
        transform = entry.transform
        if transform is not None and not is_named_transform(transform):
            transform = rename_names(transform, renames)
        return replace(
            entry,
            from_var=renames.get(entry.from_var, entry.from_var),
            to_var=renames.get(entry.to_var, entry.to_var),
            transform=transform,
        )
    return entry


def _apply_operator_compose(
    components: OrderedDict[str, _ComponentSystem],
    entry: OperatorComposeCoupling,
    renames: dict[str, str] | None = None,
    index_sets: dict[str, Any] | None = None,
    instances: Container[str] = frozenset(),
) -> dict[str, str]:
    """Merge B's equations into A by matching dependent variables.

    Per spec §4.7.1: for each B equation with LHS ``D(x, t)``, find A's
    equation with LHS ``D(x, t)`` (translation-aware) and sum their RHS into
    a single equation. Unmatched B equations are appended unchanged. A definition
    ``x ~ …``, and either form written for elements of ``x``, is matched by ``x``
    too, onto the equation of A that writes the same elements; when A has
    equations for ``x`` but none of them does, the entry is refused.

    Two things step 5 used to leave silent are reported here (§4.7.1 step 5):
    an entry that merges NOTHING and an entry that merges only SOME of the
    equations B authored. Preserving the unmatched equations is still correct --
    an operator may legitimately contribute states of its own -- but preserving
    them *quietly* makes "merged everything" and "merged nothing" the same
    observable outcome, which is the one outcome a coupling mis-specification
    must not have. ``require_match: true`` promotes either to a hard refusal.

    The bare-name fallback resolves its surviving spelling by OWNERSHIP rather
    than by ``systems[0]``; see :func:`_bare_name_owner`.

    ``renames`` is the running document-wide merge map of the entries applied so
    far; this entry's ``translate`` endpoints are resolved through it, and the
    renames this entry itself makes are RETURNED so the caller can extend it
    (issue #230).

    ``instances`` names the instances of operator models' intermediates. They
    take no part in the matching, on either side, and are not counted (esm-spec
    §6.4, point 6).
    """
    if not entry.systems or len(entry.systems) < 2:
        return {}
    a_name, b_name = entry.systems[0], entry.systems[1]
    if a_name not in components or b_name not in components:
        return {}
    a = components[a_name]
    b = components[b_name]

    translate = _retarget_translate_map(_build_translate_map(entry), renames or {})

    # Index A's equations by namespaced dependent variable. A variable written
    # region by region has several.
    a_index: dict[str, list[int]] = {}
    for i, eq in enumerate(a.equations):
        dep = _lhs_dependent_var(eq.lhs)
        if dep is not None and dep not in instances:
            a_index.setdefault(dep, []).append(i)

    # Only narrow the search when every A side has a known box. Whole
    # variables and unresolved loops still need the full same_cells check.
    by_region: dict[str, dict[Box, list[int]]] = {}
    for dep, positions in a_index.items():
        if len(positions) < 2:
            continue
        buckets: dict[Box, list[int]] = {}
        for i in positions:
            eq = a.equations[i]
            region = lhs_region(with_own_loops(eq.lhs, eq.rhs), index_sets or {})
            if not isinstance(region, tuple):
                break
            buckets.setdefault(region, []).append(i)
        else:
            by_region[dep] = buckets

    surviving_b: list[FlattenedEquation] = []
    # b_dep -> target_dep for every match that RENAMED the dependent variable.
    merged_away: dict[str, str] = {}
    # The subset of `merged_away` produced by the BARE-NAME fallback, whose
    # surviving spelling is decided by ownership below rather than by which side
    # happened to be `systems[0]`.
    bare_matches: dict[str, str] = {}
    # Positions in `a.equations` this entry merged INTO, for the reattribution
    # below. Collected rather than acted on in place because `a_index` indexes
    # `a.equations` positionally and stays live until the last B equation has
    # been matched -- relocating an equation mid-loop would invalidate it.
    merged_positions: set[int] = set()
    # §4.7.1 step 5's merge tally. `authored` counts the B equations that COULD
    # match (one with no extractable dependent variable is not a contribution and
    # is exempt by construction); `unmatched` records the ones that did not, in
    # document order, because naming them is what turns the diagnostic into a fix.
    authored = 0
    unmatched: list[str] = []

    for b_eq in b.equations:
        b_dep = _lhs_dependent_var(b_eq.lhs)
        if b_dep is None or b_dep in instances:
            surviving_b.append(b_eq)
            continue
        authored += 1

        # Determine the A target for this dependent variable. Spec §4.7.1 step 3
        # lists the match kinds in precedence order: DIRECT first, then
        # TRANSLATION, then the bare-name fallback. Direct-first is load-bearing,
        # not cosmetic: placeholder expansion has already rewritten `_var` to A's
        # own variable name, so an expanded equation IS a direct match. Consulting
        # `translate` first would let a map keyed by A's names hit spuriously on
        # that rewritten name and redirect the match to a target that does not
        # exist -- turning a working composition into an over-determination error
        # (the `translate: {"A.x": "B._var"}` redundancy invariant, §10.2).
        target_dep = b_dep
        factor = 1.0
        is_bare_match = False
        if b_dep in a_index:
            pass  # direct match; `target_dep` is already right
        elif b_dep in translate:
            target_dep, factor = translate[b_dep]
        else:
            # Try mapping bare names from B back to A's equivalent.
            short = b_dep.split(".", 1)[1] if "." in b_dep else b_dep
            for ad in a_index:
                if ad.endswith("." + short):
                    target_dep = ad
                    is_bare_match = True
                    break

        if target_dep in a_index:
            shape = _declared_shape(components, target_dep)
            b_lhs = with_own_loops(substitute(b_eq.lhs, {b_dep: target_dep}), b_eq.rhs)
            positions = a_index[target_dep]
            if target_dep in by_region:
                region = lhs_region(b_lhs, index_sets or {})
                if isinstance(region, tuple) and all(lo <= hi for lo, hi, _ in region):
                    positions = by_region[target_dep].get(region, [])
            sides = _sides_writing_the_same_cells(
                a.equations,
                positions,
                b_lhs,
                shape,
                index_sets or {},
            )
            if sides is None:
                raise ConflictingDerivativeError(
                    f"operator_compose({a_name} + {b_name}): the equations of {a_name} and "
                    f"{b_name} for {target_dep!r} are over different index ranges, so their "
                    "right-hand sides cannot be added cell by cell (esm-libraries-spec §4.7.1). "
                    "Write both over the same ranges, in the same axis order."
                )
            i, a_lhs, b_lhs = sides
            a_eq = a.equations[i]
            # B's contributions are APPENDED to A's, in order, origins unchanged
            # (esm-libraries-spec §4.7.5 provenance table). A `translate` factor
            # scales B's one contribution; when B already carries several, they
            # collapse into ONE `factor * (b1 + b2 + ...)` whose origins are the
            # union: indivisible, because distributing the factor would change
            # the arithmetic.
            b_contribs = [
                Contribution(substitute(c.expr, {b_dep: target_dep}), c.origins)
                for c in b_eq.contributions
            ]
            if factor != 1.0:
                b_contribs = [
                    Contribution(
                        ExprNode(op="*", args=[factor, _fold_contributions(b_contribs)]),
                        _union_origins(b_contribs),
                    )
                ]
            # Step 4: "the final equation for variable x has the original LHS:
            # D(x, t)", spelled in A's name (the ownership rule below may still
            # retarget it).
            a.equations[i] = _equation_from(
                a_eq,
                a_eq.contributions + b_contribs,
                lhs=_merged_lhs(a_lhs, b_lhs, target_dep, shape),
            )
            merged_positions.add(i)
            if target_dep != b_dep:
                merged_away[b_dep] = target_dep
                if is_bare_match:
                    bare_matches[b_dep] = target_dep
        else:
            unmatched.append(b_dep)
            surviving_b.append(b_eq)

    b.equations = surviving_b

    _report_operator_compose_merge(entry, a_name, b_name, authored, unmatched)

    # §4.7.1 step 3, the bare-name fallback's OWNERSHIP rule. A bare-name match
    # asserts that A's `x` and B's `x` are one quantity under two spellings, and
    # the merge has to delete one of them. When BOTH are states the document has
    # not said which INITIAL CONDITION survives -- so that is refused rather than
    # decided here. When only one is a state, that one is the owner and the merge
    # renames onto it, in either argument order.
    inverted: dict[str, str] = {}
    for b_dep, target_dep in bare_matches.items():
        owner = _bare_name_owner(components, entry, a_name, b_name, b_dep, target_dep)
        if owner == b_dep:
            inverted[target_dep] = b_dep
            merged_away.pop(b_dep, None)
    if inverted:
        # Retarget BEFORE the reattribution: the reattribution reads each merged
        # equation's dependent variable to decide whose bag it belongs in, and
        # after this rewrite that variable is the owner's spelling. Running it
        # first would file the merged tendency under the component whose name
        # just went away.
        _retarget_merged_names(components, inverted)
        for gone in inverted:
            owner = components.get(gone.split(".", 1)[0])
            if owner is not None:
                owner.state_vars.pop(gone, None)
                owner.observed.pop(gone, None)

    # `a is b` is a self-compose (`"systems": ["X", "X"]`), which nothing rejects
    # and which has just rebound the one shared list out from under
    # `merged_positions`. The reattribution would be the identity there anyway --
    # A and the variable owner are the same component -- so skip it rather than
    # index a list the positions no longer describe.
    if a is not b:
        _reattribute_merged_equations(components, a_name, merged_positions)

    # A renaming match CONSUMES B's defining equation, so B's declaration of that
    # name is left with nothing to constrain it -- an algebraic unknown with no
    # equation, which is exactly the structurally singular system step 4 exists
    # to prevent. §10.2 says the pair names ONE quantity, so the name does not
    # survive the merge: every remaining reference to it is retargeted at A's
    # spelling and the stranded declaration is dropped.
    #
    # The retarget is document-wide, not B-local: a third system is free to
    # reference `B.x` by its scoped name, and pruning the declaration while
    # leaving that reference dangling would trade one broken system for another.
    if merged_away:
        _retarget_merged_names(components, merged_away)
        for gone in merged_away:
            b.state_vars.pop(gone, None)
            b.observed.pop(gone, None)

    # Everything this entry deleted, in one map, for the caller's running
    # document-wide rename (issue #230). `inverted` is the same operation
    # pointed the other way -- the loser of an ownership decision is merged away
    # exactly like the loser of a translation match -- so it rides along.
    return {**merged_away, **inverted}


def _is_state(components: OrderedDict[str, _ComponentSystem], dep: str) -> bool:
    """Is ``dep`` a STATE variable of the (partly flattened) component tables?

    A state is the thing that carries an initial condition, which is the whole of
    what a bare-name match decides between. An observed carries none, one that
    materializes and so is in both tables included.
    """
    comp = components.get(dep.split(".", 1)[0])
    return comp is not None and dep in comp.state_vars and dep not in comp.observed


def _bare_name_owner(
    components: OrderedDict[str, _ComponentSystem],
    entry: OperatorComposeCoupling,
    a_name: str,
    b_name: str,
    b_dep: str,
    target_dep: str,
) -> str:
    """Which spelling owns the quantity a bare-name match unified (§4.7.1 step 3)?

    A DIRECT match needs no decision (the two names are equal) and a ``translate``
    match is the author naming the surviving spelling explicitly. The BARE-NAME
    fallback is the one that has to choose, and choosing ``systems[0]`` -- what
    this binding did before -- makes an ``operator_compose`` entry mean different
    things in its two argument orders: flipping ``systems`` silently swapped which
    state name, and which INITIAL CONDITION, came out the far side.

    Ownership follows the variable's own namespace, the direction step 4's
    merged-equation reattribution already reaches in. The merge deletes one of the
    two names, so the question is which of them the flattened system keeps:

    * **Both are STATES** -- each carries its own initial condition, and nothing
      in the document says which one the merged tendency should integrate from.
      Refused (:class:`OperatorComposeAmbiguousBareNameError`), because deciding
      it here is exactly the silent choice issue #195 is about. The author says
      what they mean with ``translate``, which names the surviving spelling
      outright, or with ``require_match``.
    * **Exactly one is a state** -- the other carries no initial condition, so
      there is nothing to lose by renaming onto the state. That one is the owner,
      in either argument order.
    * **Neither is** -- no initial condition is at stake either way; the incumbent
      (``systems[0]``'s spelling) stands, as before.
    """
    b_state = _is_state(components, b_dep)
    a_state = _is_state(components, target_dep)
    if b_state and a_state:
        raise OperatorComposeAmbiguousBareNameError(
            f"operator_compose_ambiguous_bare_name: operator_compose({a_name} + "
            f"{b_name}) matched {b_dep!r} to {target_dep!r} on their shared local "
            f"name alone, but BOTH are state variables and the merge keeps only "
            f"one. Each carries its own initial condition, so the choice decides "
            f"which the flattened system integrates from, and the document does "
            f"not express it. Name the surviving spelling with a `translate` "
            f"entry ({{{target_dep!r}: {b_dep!r}}}), or rename one of them."
        )
    if b_state:
        return b_dep
    return target_dep


def _sides_writing_the_same_cells(
    a_equations: list[FlattenedEquation],
    positions: list[int],
    b_lhs: Expr | None,
    shape: list[str] | None,
    index_sets: dict[str, Any],
) -> tuple[int, Expr, Expr] | None:
    """The one of A's equations at ``positions``, all for the variable of
    ``b_lhs``, that B's equation is added to (esm-libraries-spec §4.7.1 step 3):
    the last that writes the same elements in the same loops. Its position and the
    two left-hand sides, each with its own loops, or None."""
    for i in reversed(positions):
        a_lhs = with_own_loops(a_equations[i].lhs, a_equations[i].rhs)
        if None not in (a_lhs, b_lhs) and same_cells(a_lhs, b_lhs, shape, index_sets):
            return i, a_lhs, b_lhs
    return None


def _merged_lhs(a_lhs: Expr, b_lhs: Expr, target: str, shape: list[str] | None) -> Expr:
    """The left-hand side of two merged equations for ``target``
    (esm-libraries-spec §4.7.1 step 4): the derivative one if there is one, A's
    when both or neither are. When one of them is for a whole variable that
    declares a ``shape``, so is the merged one, ``D(target)`` or ``target``: the
    other covers the same elements."""
    lhs = a_lhs if _derivative_node(a_lhs) or not _derivative_node(b_lhs) else b_lhs
    if not shape or not any(_is_whole_variable(side) for side in (a_lhs, b_lhs)):
        return lhs
    derivative = _derivative_node(lhs)
    return target if derivative is None else replace(derivative, args=[target])


def _is_whole_variable(lhs: Expr) -> bool:
    """``x`` or ``D(x)``, not an element or a per-cell form."""
    node = _derivative_node(lhs)
    return isinstance(lhs, str) or (lhs is node and isinstance(node.args[0], str))


def _declared_shape(components: OrderedDict[str, _ComponentSystem], name: str) -> list[str] | None:
    for comp in components.values():
        for table in (comp.state_vars, comp.observed, comp.parameters):
            if name in table:
                return table[name].shape
    return None


def _report_operator_compose_merge(
    entry: OperatorComposeCoupling,
    a_name: str,
    b_name: str,
    authored: int,
    unmatched: list[str],
) -> None:
    """Report an ``operator_compose`` entry that merged nothing, or only some.

    esm-libraries-spec §4.7.1 step 5. Step 5 preserves an unmatched equation, and
    preserving it SILENTLY is what left "merged everything" and "merged nothing"
    indistinguishable -- both wrong outcomes reachable from a document that is
    spec-valid and loads clean.

    ``require_match`` is TRI-STATE, and the three states are three different
    things an author can mean:

    ============== ================================ ==========================
    ``require_match``  zero equations merged            some but not all merged
    ============== ================================ ==========================
    absent          ``operator_compose_no_merge``     ``operator_compose_partial_merge``
                    -- **error**                      -- warning
    ``true``        ``operator_compose_require_match_unmatched`` -- error (both cases)
    ``false``       permitted, silently               permitted, silently
    ============== ================================ ==========================

    ZERO merged is an error by default because such an entry is indistinguishable
    from an entry that is not there: the operator integrates a private decoupled
    system from its own defaults and the mechanism gets nothing. PARTIAL stays a
    warning because an operator may legitimately contribute states of its own
    alongside the ones it does merge, and the format cannot tell the two apart.

    ``require_match: false`` is the explicit opt-out -- the author declaring a
    standalone-contributing operator. It is a DECLARATION, not a default: an
    absent flag means "I have not said", which is why it is the case that errors.
    """
    if authored == 0 or not unmatched:
        return
    require_match = getattr(entry, "require_match", None)
    if require_match is False:
        # The author has declared a standalone-contributing operator. Nothing to
        # report: an unmatched equation is what they said to expect.
        return
    where = f"operator_compose({a_name} + {b_name})"
    merged = authored - len(unmatched)
    names = ", ".join(unmatched)
    if require_match is True:
        raise OperatorComposeRequireMatchError(
            f"operator_compose_require_match_unmatched: {where} declares "
            f"`require_match` and merged {merged} of {authored} equations "
            f"{b_name!r} authored; no equation of {a_name!r} matches: {names}"
        )
    if merged == 0:
        raise OperatorComposeNoMergeError(
            f"operator_compose_no_merge: {where} merged NONE of the {authored} "
            f"equations {b_name!r} authored; no equation of {a_name!r} matches: "
            f"{names}. The entry is indistinguishable from one that is not there "
            f"-- {b_name!r} would integrate decoupled from its own defaults and "
            f"{a_name!r} would receive no contribution. If {b_name!r} really does "
            f"contribute only states of its own, declare it with "
            f"`require_match: false` on this entry."
        )
    warnings.warn(
        f"operator_compose_partial_merge: {where} merged {merged} of {authored} "
        f"equations {b_name!r} authored; unmatched dependent variable(s): {names}. "
        f"The unmatched equations are preserved unchanged (esm-libraries-spec "
        f"§4.7.1 step 5), so they integrate DECOUPLED from {a_name!r}. Set "
        f"`require_match: true` if they were meant to be contributions, or "
        f"`require_match: false` if they were not.",
        UserWarning,
        stacklevel=2,
    )


def _reattribute_merged_equations(
    components: OrderedDict[str, _ComponentSystem],
    a_name: str,
    merged_positions: set[int],
) -> None:
    """Move each freshly merged equation into its dependent variable's component.

    A composed tendency is no longer any single author's contribution, so
    esm-libraries-spec §4.7.1 step 4 attributes it to the system that OWNS its
    dependent variable rather than to the ``systems[0]`` that happened to carry
    the surviving equation. Where A already is that system -- the ordinary
    ``["Chemistry", "Advection"]`` spelling, and every fixture in the shared tree
    before this one -- the move is the identity and nothing changes.

    Where it is NOT the identity is a document that CHAINS compose entries over
    one state with the OPERATOR as A::

        {"type": "operator_compose", "systems": ["Sink", "Chem"]}
        {"type": "operator_compose", "systems": ["Src",  "Chem"]}
        {"type": "operator_compose", "systems": ["Chem", "Adv"], ...}

    with ``Sink`` and ``Src`` authoring ``D(Chem.X, t) = ...`` directly. §4.7.1
    permits it and ``reseact.esm`` is built on it (deposition, then emission,
    then the transport lift). Entry 1 consumes Chem's own equation and leaves
    the sum in ``components["Sink"].equations``; entry 2 then walks
    ``components["Src"]`` and ``components["Chem"]`` and cannot see it. Both the
    composed tendency and Src's un-merged contribution reach
    :func:`_assemble_system`, which raises ``ConflictingDerivativeError`` for
    ``Chem.O3`` -- loud rather than corrupt, but the document is spec-valid and
    must flatten. Relocating the merge to ``components["Chem"]`` is what puts it
    back where the next entry looks for it, in either role.

    The component bag is the Python analogue of the reference implementation's
    per-equation owner (Julia ``coupling_apply.jl``, the ``new_owners[j] =
    _component_root(dep)`` line): membership in ``components[X].equations`` is
    the only record of who authored an equation, and after namespacing an
    operator's equation for a chemistry species is textually indistinguishable
    from the chemistry component's own.

    POSITION. §4.7.5 step 4 makes document order normative, and a relocated
    equation is APPENDED to the owner's list rather than inserted at the slot of
    the B equation it consumed. Appending is what reproduces the reference
    order: each merge trails the ones before it, so a species whose chain ends at
    a later entry ends up after one whose chain ended earlier -- ``Chem.NO``
    (last merged by entry 1) ahead of ``Chem.O3`` (last merged by entry 2) in the
    document above. Inserting at the consumed equation's slot instead would
    freeze both at Chem's original declaration order and disagree with every
    other binding.

    An equation whose dependent variable names no component of this document
    stays where it is; there is no bag to move it to.
    """
    if not merged_positions:
        return
    a = components[a_name]
    kept: list[FlattenedEquation] = []
    moved: list[tuple[str, FlattenedEquation]] = []
    for i, eq in enumerate(a.equations):
        owner: str | None = None
        if i in merged_positions:
            dep = _lhs_dependent_var(eq.lhs)
            if dep is not None:
                owner = dep.split(".", 1)[0]
                component = components.get(owner)
                if component and dep in component.observed and _derivative_node(eq.lhs):
                    component.make_state(dep)
        if owner is None or owner == a_name or owner not in components:
            kept.append(eq)
        else:
            moved.append((owner, eq))
    if not moved:
        return
    a.equations = kept
    for owner, eq in moved:
        components[owner].equations.append(eq)


def rename_names(expr: Expr, renames: dict[str, str]) -> Expr:
    """:func:`~.substitute.substitute`, extended to a ``join``'s plain strings.

    A relational ``join`` names its references as STRINGS rather than as child
    expressions — an ``on`` key column, and an ``overlap`` clause's ``src_env`` /
    ``tgt_env`` envelope factors — so :func:`~.expr_walk.map_children` preserves
    them verbatim and ``substitute`` alone never sees them. §4.7.5 step 2
    namespaces those strings like any other reference
    (:func:`_namespace_join`, CONFORMANCE_SPEC §5.5.6), so a rename that deletes
    a name has to reach them like any other reference, or the join keeps
    pointing at a variable the flattened system no longer declares
    (CONFORMANCE_SPEC §5.35).

    This is the walker every merged-away retarget uses. ``substitute`` itself is
    left alone: it is the general binding-substitution primitive and a
    ``join`` string cannot hold the arbitrary EXPRESSION a binding may supply.
    """
    if not renames or expr is None:
        return expr
    return _rename_join_names(substitute(expr, renames), renames)


def _retarget_merged_names(
    components: OrderedDict[str, _ComponentSystem],
    renames: dict[str, str],
) -> None:
    """Rewrite every reference to a merged-away dependent variable, everywhere.

    Applied after an ``operator_compose`` translation match folds ``B.x`` into
    ``A.y``: the two spellings named one quantity, only ``A.y`` still exists, so
    every equation side in the whole document is rewritten off the dead name.
    An observed variable's defining expression is one of those equations (it is
    not carried on :class:`FlattenedVariable`), so this covers it too.

    A variable's ``update`` rules and reference bounds are NOT equations and
    are carried on the variable itself, so they are rewritten here beside them:
    a parameter that refreshes from ``B.x``, or a bound naming it, reads a state
    the flattened system no longer declares (CONFORMANCE_SPEC §5.35).
    """
    for comp in components.values():
        for i, eq in enumerate(comp.equations):
            comp.equations[i] = _map_contributions(
                eq, lambda e: rename_names(e, renames), lhs=rename_names(eq.lhs, renames)
            )
        for table in (comp.state_vars, comp.parameters, comp.observed):
            for name, var in table.items():
                updated = _map_bounds(
                    _rename_variable_updates(var, renames),
                    lambda ref: rename_names(ref, renames),
                )
                if updated is not var:
                    table[name] = updated


def _rename_variable_updates(var: FlattenedVariable, renames: dict[str, str]):
    """A variable's ``update`` rules, off the names a merge deleted."""
    if not renames or var.update is None:
        return var

    def rename(expr: Expr, bound: frozenset[str]) -> Expr:
        if any(name in renames for name in bound):
            return rename_names(expr, {k: v for k, v in renames.items() if k not in bound})
        return rename_names(expr, renames)

    update = _map_update_expressions(var.update, rename)
    return var if update is var.update else replace(var, update=update)


def _add_exprs(left: Expr, right: Expr) -> Expr:
    """Sum two expressions, normalizing trivial cases."""
    if _is_number(left) and left == 0:
        return right
    if _is_number(right) and right == 0:
        return left
    return ExprNode(op="+", args=[left, right])


def _multiply_exprs(left: Expr, right: Expr) -> Expr:
    if _is_number(left) and left == 1:
        return right
    if _is_number(right) and right == 1:
        return left
    if (_is_number(left) and left == 0) or (_is_number(right) and right == 0):
        return 0
    return ExprNode(op="*", args=[left, right])


#: The left-hand-side ops that make an equation explicit for the ``replacement``
#: refusal (esm-spec §10.3): a tendency, an initial condition, an indexed
#: element, and a ``faq`` definition. A bare name is the fifth explicit form.
_EXPLICIT_LHS_OPS = frozenset({"D", "ic", "index", "faq"})


def _is_implicit_equation(eq: FlattenedEquation) -> bool:
    """Whether ``eq`` is implicit in the sense of esm-spec §10.3.

    Its left-hand side is none of: a bare name, ``D(…)`` (any argument),
    ``ic(…)``, an ``index(…)`` element or a ``faq`` definition. So ``0 ~ f(x)``
    and ``a - b ~ c`` are implicit. Which unknown such an equation determines
    cannot be read from its syntax.
    """
    if isinstance(eq.lhs, str):
        return False
    return not (isinstance(eq.lhs, ExprNode) and eq.lhs.op in _EXPLICIT_LHS_OPS)


def _apply_couple(
    components: OrderedDict[str, _ComponentSystem],
    entry: CouplingCouple,
    index: int,
    independent_variable: str,
    promoted_components: set[str],
) -> None:
    """Resolve a ``couple`` connector by injecting source/sink terms.

    Each connector equation maps ``from_var`` (already a scoped reference like
    ``A.x``) to ``to_var`` with one of three transforms (``additive``,
    ``multiplicative``, ``replacement``). The expression is appended to (or
    multiplied with, or replaces) the target variable's equation.

    ``index`` is the entry's position in the expanded coupling sequence: the
    expression a connector writes is authored by the entry, so its contribution
    carries ``{"coupling": index}`` (esm-libraries-spec §4.7.5 provenance
    table). ``additive`` appends that contribution; ``multiplicative`` collapses
    the existing list and the factor into one contribution whose origins are the
    union; ``replacement`` replaces the list.

    ``additive`` and ``multiplicative`` act on the LAST ``D(to)`` equation and
    are refused when there is none; ``replacement`` turns the LAST equation
    that defines ``to``, bare or indexed (§6.3.1), into ``to ~ expression`` (or adds ``to ~ expression`` to the owner of an unknown
    with no defining equation) and is refused when ``to`` has a ``D(to)``
    equation, is a parameter, names nothing, or occurs anywhere in an implicit
    equation of the pool as it stands when the connector applies (§10.3,
    §4.7.2).
    """
    if not entry.connector or not entry.connector.equations:
        return

    # The last TENDENCY (`D(x)`) of each target and its last definition
    # (`x ~ g`, or the indexed `x[i] ~ g`). `additive` and `multiplicative` are defined against the ODE RHS
    # (§10.3, §4.7.2), so they read the first map even when a bare `x ~ g`
    # comes later; `replacement` reads the second.
    tendencies: dict[str, tuple[str, int]] = {}
    definitions: dict[str, tuple[str, int]] = {}
    replacements = any(ceq.transform == "replacement" for ceq in entry.connector.equations)
    owners: dict[str, _ComponentSystem] = {}
    implicit_reads: set[str] = set()
    for sys_name, comp in components.items():
        if replacements:
            for name in chain(comp.state_vars, comp.observed):
                owners.setdefault(name, comp)
        for i, eq in enumerate(comp.equations):
            targets = _derivative_targets(eq.lhs)
            defined = _base_name(eq.lhs)
            if targets:
                for target in targets:
                    tendencies[target] = (sys_name, i)
            elif defined is not None:
                definitions[defined] = (sys_name, i)
            elif replacements and _is_implicit_equation(eq):
                implicit_reads.update(iter_free_names(eq.lhs), iter_free_names(eq.rhs))

    for j, ceq in enumerate(entry.connector.equations):
        if ceq.expression is not None:
            _require_scoped_names(
                ceq.expression,
                f"/coupling/{index}/connector/equations/{j}/expression",
                f"couple connector expression for '{ceq.to_var}'",
                independent_variable,
            )
        target = ceq.to_var
        if not target:
            continue
        transform = ceq.transform or "additive"
        expression: Expr = ceq.expression if ceq.expression is not None else ceq.from_var
        authored = Contribution(expression, [TermOrigin(coupling=index)])
        if transform == "replacement":
            # The component that declares `to` as an unknown (a state or an
            # observed); a parameter or an undeclared name has none.
            owner = owners.get(target)
            if target in tendencies or owner is None:
                raise CoupleReplacementNotAlgebraicError(
                    f"couple connector 'replacement' transform targets {target!r}, "
                    f"which is not an unknown without a tendency, so it has no algebraic "
                    f"value to replace (esm-spec §10.3)."
                )
            if target in implicit_reads:
                raise CoupleReplacementNotAlgebraicError(
                    f"couple connector 'replacement' transform targets {target!r}, "
                    f"which occurs in an implicit equation that may be the one "
                    f"determining it, so a replacement could define it twice "
                    f"(esm-spec §10.3)."
                )
            # The bare LHS the replacement writes is inlined even if the variable
            # is shaped.
            var = owner.state_vars.pop(target, None)
            if var is not None:
                owner.observed[target] = replace(var, type="observed")
                promoted_components.add(owner.name)
            if target not in definitions:
                owner.equations.append(
                    FlattenedEquation(
                        lhs=target,
                        rhs=expression,
                        source_system=owner.name,
                        contributions=[authored],
                    )
                )
                definitions[target] = (owner.name, len(owner.equations) - 1)
                continue
            sys_name, i = definitions[target]
            comp = components[sys_name]
            comp.equations[i] = _equation_from(comp.equations[i], [authored], lhs=target)
            continue
        if target not in tendencies:
            error = (
                CoupleMultiplicativeNoTendencyError
                if transform == "multiplicative"
                else CoupleAdditiveNoTendencyError
            )
            raise error(
                f"couple connector {transform!r} transform targets {target!r}, "
                f"which has no tendency (D({target})) to change (esm-spec §10.3). "
                f"To set a parameter from another system, use a variable_map "
                f"entry (esm-spec §10.4) instead."
            )
        sys_name, i = tendencies[target]
        comp = components[sys_name]
        existing = comp.equations[i]
        if transform == "multiplicative":
            contributions = [
                Contribution(
                    _multiply_exprs(existing.body, expression),
                    _union_origins(existing.contributions, TermOrigin(coupling=index)),
                )
            ]
        else:
            contributions = existing.contributions + [authored]
        comp.equations[i] = _equation_from(existing, contributions)


def _contains_join(expr: Expr) -> bool:
    """True iff any node in ``expr`` carries a non-empty ``join``."""
    return any(isinstance(node, ExprNode) and bool(node.join) for node in walk_once(expr))


def _rename_join_names(expr: Expr, renames: dict[str, str]) -> Expr:
    """Apply a rename MAP to every plain-string ``join`` name.

    The join-side companion of the ``variable_map`` substitution
    (CONFORMANCE_SPEC §5.5.6). ``substitute`` walks expression CHILDREN, so it
    cannot see an ``on`` key column or an ``overlap``'s ``src_env`` /
    ``tgt_env`` — but those are references in the same namespaced scope as
    everything else. A ``param_to_var`` / ``conversion_factor`` map REMOVES
    ``to_var`` from the flattened parameter list, so a join still naming it
    points at a variable the system no longer declares and materialisation dies
    with ``join references unknown variable``. Mirrors Julia
    ``coupling_apply.jl::_rename_join_names`` and Rust
    ``flatten.rs::rename_join_names``.

    Taken as a MAP rather than a single pair, because the same hazard
    reaches a join from two directions: a ``variable_map`` deleting its
    consumer parameter (one pair), and an ``operator_compose`` renaming
    match deleting a dependent variable (a whole map, §4.7.1 step 4 /
    CONFORMANCE_SPEC §5.35).
    """
    # Scan BEFORE the rebuild: ``map_children`` copies, and this runs over every
    # equation of every component for every ``variable_map`` entry. Almost no
    # model carries a join, and those must not pay a whole-tree copy on top of
    # the substitution's. The scan is once per tree, not per node — the
    # recursion below is the unguarded ``_rename_join_names_in``.
    if not renames or not isinstance(expr, ExprNode) or not _contains_join(expr):
        return expr
    return _rename_join_names_in(expr, renames)


def _rename_join_names_in(expr: Expr, renames: dict[str, str]) -> Expr:
    """The unguarded recursion behind :func:`_rename_join_names`."""
    if not isinstance(expr, ExprNode):
        return expr

    def ren(name: Any) -> Any:
        return renames.get(name, name) if isinstance(name, str) else name

    out = map_children(expr, lambda c: _rename_join_names_in(c, renames))
    if not getattr(expr, "join", None):
        return out
    clauses: list[dict[str, Any]] = []
    for clause in expr.join:
        if not isinstance(clause, dict):
            clauses.append(clause)
            continue
        new = dict(clause)
        if isinstance(clause.get("on"), list):
            new["on"] = [
                [ren(c) for c in pair] if isinstance(pair, list) else pair for pair in clause["on"]
            ]
        ov = clause.get("overlap")
        if isinstance(ov, dict):
            new_ov = dict(ov)
            for side in ("src_env", "tgt_env"):
                if isinstance(ov.get(side), list):
                    new_ov[side] = [ren(f) for f in ov[side]]
            new["overlap"] = new_ov
        clauses.append(new)
    return replace(out, join=clauses)


def _apply_variable_map(
    components: OrderedDict[str, _ComponentSystem],
    entry: VariableMapCoupling,
    index: int,
    shapeless: frozenset[str],
    replaced: dict[str, tuple[str, Expr]],
    independent_variable: str,
) -> None:
    """Substitute the target parameter with the source variable.

    A named transform removes the target when the source has another name.
    A data-fed source may inherit the target's shape for ``param_to_var``,
    ``conversion_factor``, or the empty/absent transform (esm-libraries-spec
    §4.7.3). The source keeps its other declaration fields.
    """
    if not entry.from_var or not entry.to_var:
        return
    if isinstance(entry.transform, (ExprNode, AppliedName)):
        _apply_variable_map_expression(components, entry, index, independent_variable)
        return
    factor = entry.factor if entry.factor is not None else 1.0
    if entry.from_var == entry.to_var and factor == 1.0:
        return

    # A later mapping can read a parameter removed by an earlier one. Follow
    # that binding and preserve the nesting of its scale operations.
    source = entry.from_var
    src: Expr = source
    while source in replaced:
        next_source, replacement = replaced[source]
        src = substitute(src, {source: replacement})
        source = next_source
    if source == entry.to_var and entry.from_var != entry.to_var:
        raise FlattenError(f"variable_map: cyclic chain through {source!r} has no surviving source")
    if factor != 1.0:
        src = ExprNode(op="*", args=[factor, src])

    bindings = {entry.to_var: src}
    join_renames = {entry.to_var: source}

    def rewrite(expr: Expr) -> Expr:
        return _rename_join_names(substitute(expr, bindings), join_renames)

    # A substitution changes an INPUT of a term, not its author: it applies
    # inside each contribution and adds no origin (esm-libraries-spec §4.7.5).
    for comp in components.values():
        comp.equations = [
            _map_contributions(eq, rewrite, lhs=substitute(eq.lhs, bindings))
            for eq in comp.equations
        ]
        # A bound naming the target follows the replacement too (esm-libraries-
        # spec §4.7.5): the source's name, or the scaled source Expression.
        for table in (comp.state_vars, comp.parameters, comp.observed):
            for name, var in table.items():
                table[name] = _map_bounds(var, lambda ref: substitute(ref, bindings))

    if entry.from_var == entry.to_var:
        return
    transform = entry.transform.lower() if isinstance(entry.transform, str) else ""
    for comp in components.values():
        to_var = comp.parameters.pop(entry.to_var, None)
        if to_var is None:
            continue
        replaced[entry.to_var] = (source, src)
        if transform in ("param_to_var", "conversion_factor", ""):
            _carry_data_fed_source_shape(
                components, replace(entry, from_var=source), to_var, shapeless
            )


def _carry_data_fed_source_shape(
    components: OrderedDict[str, _ComponentSystem],
    entry: VariableMapCoupling,
    target: FlattenedVariable,
    shapeless: frozenset[str],
) -> None:
    """Give a shapeless data-fed source its shaped target's shape, or refuse
    a source whose shape is not the target's (esm-libraries-spec §4.7.3).

    The source survives the edge as its own declaration -- units, default,
    ``update``. When the removed ``target`` is shaped and the source is a
    data-fed parameter, the rewritten equations index the source with the
    target's indices:

    * a source that DECLARES NO ``shape`` (``shapeless`` holds its scoped name)
      takes the target's. Every further edge from it must name a target of
      that same shape, so one shapeless source feeding two targets of different
      shapes is refused whichever entry comes first;
    * a source that declares a ``shape`` -- ``[]``, a scalar buffer, included --
      keeps it, and it must equal the target's.
    """
    if not target.shape:
        return
    target_shape = list(target.shape)
    for comp in components.values():
        source = comp.parameters.get(entry.from_var)
        if source is None:
            continue
        if not is_data_fed(source):
            return
        source_shape = list(source.shape or [])
        if entry.from_var in shapeless and not source_shape:
            comp.parameters[entry.from_var] = replace(source, shape=target_shape)
            return
        if source_shape == target_shape:
            return
        if entry.from_var in shapeless:
            why = (
                f"declares no shape and took {source_shape} from an earlier "
                f"param_to_var target, but this target declares {target_shape}. "
                f"A shapeless data-fed source takes its shape from the targets "
                f"it replaces, so they must all declare the same one"
            )
        else:
            why = (
                f"declares shape {source_shape}, but the target it replaces "
                f"declares {target_shape}. The source survives with its own "
                f"declaration and the rewritten equations index it the way the "
                f"target was declared, so the two must be equal; declare "
                f"'{entry.from_var}' with shape {target_shape}, or with no "
                f"shape to take the target's"
            )
        raise VariableMapShapeConflictError(
            f"variable_map({entry.from_var} -> {entry.to_var}): the data-fed source "
            f"'{entry.from_var}' {why} (esm-libraries-spec §4.7.3)."
        )
    return


def _data_fed_without_shape(esm_file: EsmFile) -> frozenset[str]:
    """The scoped names of every data-fed parameter that declares no ``shape``.

    Absent and ``[]`` differ here, and only here: ``[]`` declares a scalar
    buffer, while an absent ``shape`` takes that of the ``param_to_var`` target
    the parameter replaces (esm-libraries-spec §4.7.3, esm-spec §8.5.1). The
    flattened tables do not keep the difference, so it is read off the
    declarations, with every ref mounted.
    """
    names: set[str] = set()

    def data_fed(update: Any) -> bool:
        rules = update if isinstance(update, list) else [update]
        return any(
            getattr(r, "kind", None) == "data" and getattr(r, "from_source", None) is not None
            for r in rules
            if r is not None
        )

    def walk(model: Model, scope: str) -> None:
        for vname, var in model.variables.items():
            if var.type == "parameter" and var.shape is None and data_fed(var.update):
                names.add(f"{scope}.{vname}")
        for sname, sub in model.subsystems.items():
            if isinstance(sub, Model):
                walk(sub, f"{scope}.{sname}")

    for mname, model in esm_file.models.items():
        if isinstance(model, Model):
            walk(model, mname)
    for rname, rs in esm_file.reaction_systems.items():
        for param in getattr(rs, "parameters", None) or []:
            if param.shape is None and data_fed(param.update):
                names.add(f"{rname}.{param.name}")
    return frozenset(names)


def _expr_references_var(expr: Expr, name: str) -> bool:
    """True iff ``name`` occurs as a string leaf in any variable-reference
    position of ``expr``.

    Recursively walks every Expression-valued slot of the AST — ``args``,
    integral bounds (``lower``/``upper``), aggregate body/``filter``/``key``,
    and ``makearray`` values (the canonical
    :mod:`.expr_walk` child set). ``ranges`` (integer index-range / index-set
    specs) are NOT variable references and are excluded, as are scalar
    metadata fields (``wrt``, ``dim``, ``fn``, …).
    """
    return any(isinstance(node, str) and node == name for node in walk_once(expr))


def _require_scoped_names(expr: Expr, pointer: str, what: str, independent_variable: str) -> None:
    """Refuse a bare name in a coupling-authored expression (esm-spec §10.3, §10.4).

    A ``variable_map`` Expression transform and a ``couple`` connector
    expression read the coupled systems by fully-scoped reference; only a loop
    symbol the expression binds and the independent variable may be bare.
    Any other bare name would survive into the
    flattened system naming nothing, so it is ``undefined_variable`` at the
    expression's pointer -- the code and pointer validation reports.
    """
    for name in iter_free_names(expr):
        if "." not in name and name != independent_variable:
            raise VariableMapTransformError(
                pointer,
                f"{what} reads '{name}', which is not fully scoped (`System.var`), "
                f"not a loop symbol the expression binds, and not the independent "
                f"variable '{independent_variable}' (esm-spec §10.3, §10.4)",
                ErrorCode.UNDEFINED_VARIABLE.value,
            )


def _apply_variable_map_expression(
    components: OrderedDict[str, _ComponentSystem],
    entry: VariableMapCoupling,
    index: int,
    independent_variable: str,
) -> None:
    """Resolve a ``variable_map`` whose ``transform`` is an Expression
    (in-progress-0.8.0 widening, esm-spec §10.4/§10.5).

    The expression transform behaves like ``param_to_var`` for promotion — the
    target parameter ``to_var`` is removed from the flattened parameters — but
    references to ``to_var`` in consumer equations are NOT substituted. Instead
    the target becomes an OBSERVED variable named exactly ``to_var`` whose
    defining equation is the transform expression VERBATIM: by contract every
    variable reference inside an expression transform is already a fully-scoped
    reference, so no namespacing is applied. The net effect is structurally
    identical to the author declaring the target as an observed with that
    expression. ``factor`` never combines with an expression transform (parse
    rejects the pairing).

    The coupling entry authored that definition, so its one contribution carries
    ``{"coupling": index}``, ``index`` being the entry's position in the
    expanded coupling sequence.
    """
    pointer = f"/coupling/{index}/transform"
    if not _expr_references_var(entry.transform, entry.from_var):
        raise VariableMapTransformError(
            pointer,
            f"variable_map expression transform mapping '{entry.from_var}' -> "
            f"'{entry.to_var}' does not reference its source variable "
            f"'{entry.from_var}' (esm-spec §10.4)",
            VARIABLE_MAP_TRANSFORM_MISSING_FROM,
        )
    _require_scoped_names(
        entry.transform,
        pointer,
        f"variable_map expression transform mapping '{entry.from_var}' -> '{entry.to_var}'",
        independent_variable,
    )

    # Same removal/promotion mechanics as param_to_var: pop the target
    # parameter wherever it is declared; the (first) owning component receives
    # the observed. If no component declared it (variable_map may introduce a
    # new target var), fall back to the receiving component named by the
    # target's scope prefix.
    target_comp: _ComponentSystem | None = None
    removed: FlattenedVariable | None = None
    for comp in components.values():
        popped = comp.parameters.pop(entry.to_var, None)
        if popped is not None and removed is None:
            removed = popped
            target_comp = comp
    if target_comp is None:
        target_comp = components.get(entry.to_var.split(".", 1)[0])
    if target_comp is None:
        return

    # Carry the removed parameter's units/shape/description metadata onto the
    # observed; its value is computed, so no default is carried. The variable
    # stays in the flattened system under its own name, so its bounds stay
    # with it (esm-spec §6.3.2).
    target_comp.observed[entry.to_var] = FlattenedVariable(
        name=entry.to_var,
        type="observed",
        units=removed.units if removed else None,
        description=removed.description if removed else None,
        source_system=removed.source_system if removed else target_comp.name,
        shape=list(removed.shape) if removed and removed.shape is not None else None,
        lb=removed.lb if removed else None,
        ub=removed.ub if removed else None,
    )
    target_comp.equations.append(
        FlattenedEquation(
            lhs=entry.to_var,
            rhs=entry.transform,
            source_system=target_comp.name,
            contributions=[Contribution(entry.transform, [TermOrigin(coupling=index)])],
        )
    )


# ============================================================================
# Event namespacing
# ============================================================================


def _namespace_event_affects(affects: list, system_var_names: dict[str, str]) -> list:
    """Rewrite AffectEquation.lhs/rhs to dot-namespaced form when possible."""
    out = []
    for affect in affects:
        if isinstance(affect, AffectEquation):
            ns_lhs = system_var_names.get(affect.lhs, affect.lhs)
            ns_rhs = _namespace_expr(affect.rhs, "", renames=system_var_names)
            out.append(AffectEquation(lhs=ns_lhs, rhs=ns_rhs))
        else:
            out.append(affect)
    return out


# ============================================================================
# Public API
# ============================================================================


def _collect_components(
    esm_file: EsmFile,
) -> tuple[OrderedDict[str, _ComponentSystem], list[str]]:
    """Collect every component system into a per-system bag of variables and
    (already-namespaced) equations.

    Returns the components map (keyed by source-system name, insertion-ordered)
    and the parallel list of source-system names.
    """
    components: OrderedDict[str, _ComponentSystem] = OrderedDict()
    source_systems: list[str] = []
    # The document-scoped ingest registry (esm-spec §8), threaded down so a
    # data-fed parameter's `update.source` resolves and its cadence follows the
    # SOURCE's `temporal` block.
    doc_data_sources = getattr(esm_file, "data_sources", None) or {}
    coordinates = _document_coordinates(esm_file)
    dotted = dotted_targets(esm_file.models)
    for name, model in esm_file.models.items():
        components[name] = _collect_model(
            name,
            model,
            data_sources=doc_data_sources,
            index_sets=esm_file.index_sets,
            coordinates=coordinates,
            dotted=dotted,
        )
        source_systems.append(name)
    for name, rs in esm_file.reaction_systems.items():
        components[name] = _collect_reaction_system(
            name, rs, data_sources=doc_data_sources, coordinates=coordinates
        )
        source_systems.append(name)
    return components, source_systems


def _check_variable_map_endpoints(
    esm_file: EsmFile,
    components: OrderedDict[str, _ComponentSystem],
    coupling_entries: list[CouplingEntry],
    in_instance_scope: Callable[[str], bool],
) -> None:
    """Preflight: every ``variable_map`` endpoint must name a state, parameter
    or observed the collected system carries, under its FULL dot path. One
    ``in_instance_scope`` can be read only after the ``operator_compose`` entries
    made the instances (:func:`_check_instance_references`).

    This is the resolution half of the entry, and until it existed both halves
    failed silently: :func:`_apply_variable_map` substitutes ``to`` -> ``from``
    whether or not either name binds, and its promotion step ``pop``s ``to``
    with a ``None`` default that was then discarded. An endpoint resolving to
    nothing therefore produced a flattened system indistinguishable from one
    where the coupling had been applied and had simply had no effect.

    No exemption for a ``from`` whose owner is a ``data_sources`` key: a data
    source is not a coupling endpoint (esm-spec §8), so a field it serves is
    reached through the data-fed parameter that names it in ``update.from``.

    Deliberately NOT checked: whether a promoting transform's ``to`` is a
    PARAMETER rather than an unknown. ``tests/valid/scoped_refs_coupling.esm``
    maps ``param_to_var`` onto a declared unknown, and tightening that is a
    separate question from whether the endpoint resolves at all.
    """
    declared: set[str] = set()
    for comp in components.values():
        declared |= set(comp.state_vars) | set(comp.parameters) | set(comp.observed)
    for entry in coupling_entries:
        if not isinstance(entry, VariableMapCoupling):
            continue
        for side, endpoint in (("from", entry.from_var), ("to", entry.to_var)):
            if not endpoint or endpoint in declared or in_instance_scope(endpoint):
                continue
            raise _unresolved_endpoint(entry, side, endpoint)


def _unresolved_endpoint(
    entry: VariableMapCoupling, side: str, endpoint: str
) -> VariableMapUnresolvedEndpointError:
    return VariableMapUnresolvedEndpointError(
        f"variable_map({entry.from_var} -> {entry.to_var}): the "
        f"'{side}' endpoint '{endpoint}' resolves to no variable, "
        f"parameter or observed in the flattened system (esm-spec "
        f"§4.6, §10.4). A scoped reference walks EVERY dot-separated "
        f"segment, so a subsystem endpoint is spelled "
        f"'<Model>.<Subsystem>.<name>'."
    )


def _apply_couplings(
    esm_file: EsmFile,
    components: OrderedDict[str, _ComponentSystem],
    metadata: FlattenMetadata,
    coupling_entries: list[CouplingEntry],
) -> None:
    """Apply the file's coupling entries to ``components`` in place.

    ``coupling_entries`` is the effective coupling list AFTER ``coupling_import``
    expansion (esm-spec §10.10.3) — walked in array order. ``operator_compose``
    runs first so its placeholder-expansion / merge happens before any
    ``variable_map`` substitution rewrites the dependent variable names out from
    under us. Provenance (operator applies, callbacks, coupling-rule
    descriptions) is recorded into ``metadata``.
    """
    # Endpoint preflight, against the PRE-coupling tables: an `operator_compose`
    # `translate` merge (§10.2) legitimately consumes one of two spellings of a
    # quantity, so checking after it ran would flag a well-formed endpoint.
    operators = _OperatorModels(esm_file, components, coupling_entries)
    in_instance_scope = _instance_scope_test(esm_file, components, operators.dependent)
    _check_variable_map_endpoints(esm_file, components, coupling_entries, in_instance_scope)

    operator_compose_entries: list[OperatorComposeCoupling] = []
    # `couple` and `variable_map` entries keep their position in the expanded
    # sequence: it is the `{"coupling": k}` origin of every expression they
    # author (esm-libraries-spec §4.7.5 provenance table).
    couple_entries: list[tuple[int, CouplingCouple]] = []
    var_map_entries: list[tuple[int, VariableMapCoupling]] = []
    for index, entry in enumerate(coupling_entries):
        if isinstance(entry, OperatorComposeCoupling):
            operator_compose_entries.append(entry)
        elif isinstance(entry, CouplingCouple):
            couple_entries.append((index, entry))
        elif isinstance(entry, VariableMapCoupling):
            var_map_entries.append((index, entry))
        elif isinstance(entry, OperatorApplyCoupling):
            metadata.operator_applies.append(entry.operator or "?")
        elif isinstance(entry, CallbackCoupling):
            metadata.callbacks.append(entry.callback_id or "?")
        metadata.coupling_rules.append(_describe_coupling(entry))

    # The document-wide merge map: every state spelling an `operator_compose`
    # renaming match has DELETED, mapped onto the survivor (issue #230). It
    # accumulates across the `operator_compose` pass and is applied to the
    # by-name endpoints of every entry that has not run yet, so an entry naming
    # a merged-away spelling resolves to the survivor instead of dangling.
    merged_renames: dict[str, str] = {}

    # An edge from one operator model's intermediate into a parameter of another
    # composed onto the same system is read per state, like a read by name
    # (esm-spec §6.4), so it is applied before there are instances.
    independent = (esm_file.domain.independent_variable if esm_file.domain else None) or "t"
    shapeless = _data_fed_without_shape(esm_file)
    replaced: dict[str, tuple[str, Expr]] = {}
    while pending := [(i, vm) for i, vm in var_map_entries if operators.joins(vm)]:
        for index, vm in pending:
            _apply_variable_map(components, vm, index, shapeless, replaced, independent)
            b = components[vm.to_var.split(".", 1)[0]]
            b.observed = b.in_declaration_order(b.observed)
        var_map_entries = [item for item in var_map_entries if item not in pending]
        operators.find_dependent()
    dependent = operators.dependent

    # The instances of operator models' intermediates (esm-spec §6.4). Neither
    # they nor the authored unknowns they replace are matched, by any entry.
    instances = metadata.placeholder_instances
    unmatched = {n for names in dependent.values() for n in names if not _is_single(components, n)}
    for oc in operator_compose_entries:
        _refuse_translated_unknown(oc, chain.from_iterable(dependent.values()))
    expanded: set[str] = set()
    for oc in operator_compose_entries:
        made = _expand_operator_compose_placeholders(operators, metadata, oc, expanded)
        instances.update(made)
        unmatched.update(chain.from_iterable(made.values()))
        merged = _apply_operator_compose(
            components, oc, merged_renames, esm_file.index_sets, unmatched
        )
        _compose_renames(merged_renames, merged)
        moved = _rename_instance_scopes(operators, instances, merged)
        unmatched.update(moved.values())
        _compose_renames(merged_renames, moved)
    # What no entry found a state for exists zero times. It goes only now: until
    # here it takes part in the matching, whose report names `_var`, and a later
    # entry may still find it a state.
    for oc in operator_compose_entries:
        if (pair := _composed_pair(components, oc)) is not None and pair[1].name not in expanded:
            expanded.add(pair[1].name)
            instances.update(_expand_onto_states(operators, metadata, *pair, []))
    # The authored name names the instance when there is exactly one.
    only = {name: names[0] for name, names in instances.items() if len(names) == 1}
    _rename_instances(components, only)
    _compose_renames(merged_renames, only)

    metadata.merged_variable_renames.update(merged_renames)
    applied = {id(vm) for vm in coupling_entries if isinstance(vm, VariableMapCoupling)}
    applied -= {id(vm) for _, vm in var_map_entries}
    in_instance_scope = _instance_scope_test(esm_file, components, dependent)
    _check_instance_references(
        esm_file,
        components,
        coupling_entries,
        applied,
        instances,
        merged_renames,
        in_instance_scope,
    )

    promoted_components: set[str] = set()
    for index, cp in couple_entries:
        _apply_couple(
            components,
            _retarget_pending_entry(cp, merged_renames),
            index,
            independent,
            promoted_components,
        )

    # Restore declaration order once per component after all replacements.
    for name in promoted_components:
        comp = components[name]
        comp.observed = comp.in_declaration_order(comp.observed)

    for index, vm in var_map_entries:
        resolved = _retarget_pending_entry(vm, merged_renames)
        _apply_variable_map(components, resolved, index, shapeless, replaced, independent)


def _same_expression_key(expr: Expr) -> str:
    """A key equal for two expressions exactly when they state the same math.

    The canonical JSON of ``expr`` (:func:`~earthsci_ast._show.canonical_key`)
    after two normalizations: a ``D`` node with no ``wrt`` takes ``wrt: "t"``,
    which an absent ``wrt`` means (esm-spec §4.2); and the two node annotations
    that change no value are dropped — ``id`` (a node address, RFC §6.1) and
    ``expect_cadence`` (an author assertion the cadence pass checks). Every
    other field takes part, ``attrs`` included: it holds an open op's scheme
    parameters, so two nodes differing there are different math.
    """

    def normalize(e: Expr) -> Expr:
        if not isinstance(e, ExprNode):
            return e
        out = map_children(e, normalize)
        return replace(
            out,
            wrt=TIME_VAR if out.op == "D" and out.wrt is None else out.wrt,
            id=None,
            expect_cadence=None,
        )

    return canonical_key(normalize(expr))


def _assemble_system(
    esm_file: EsmFile,
    components: OrderedDict[str, _ComponentSystem],
    metadata: FlattenMetadata,
) -> FlattenedSystem:
    """Assemble the final FlattenedSystem from the per-component pieces."""
    flat = FlattenedSystem(metadata=metadata)
    # Thread the document-scoped index-set registry (RFC §5.2) so the evaluator
    # can resolve {"from": <name>} range references at simulation time. As of
    # v0.8.0 the registry is a single top-level field on the document, shared by
    # every model, rather than a per-Model field.
    doc_index_sets = getattr(esm_file, "index_sets", None)
    if doc_index_sets:
        flat.index_sets.update(doc_index_sets)
    # Fold every component into one bag via the shared merge (same last-writer /
    # order-preserving semantics as the previous per-field loops), then copy its
    # variable tables into the FlattenedSystem's (differently named) fields.
    combined = _ComponentSystem(name="")
    for comp in components.values():
        combined.merge(comp)
    for name, var in combined.state_vars.items():
        flat.state_variables[name] = var
    for name, var in combined.parameters.items():
        flat.parameters[name] = var
    for name, var in combined.observed.items():
        flat.observed_variables[name] = var
    flat.loader_fields.extend(combined.loader_fields)
    flat.guesses.update(combined.guesses)

    seen_lhs: dict[str, FlattenedEquation] = {}
    seen_sources: set[tuple[str, str]] = set()
    for eq in combined.equations:
        dep = _lhs_dependent_var(eq.lhs)
        # Equations that use array ops may legitimately define different
        # index subsets of the same state variable (stencil interior + BCs,
        # block-assembled makearray, etc.). Skip the scalar-only dedup check
        # in that case — the array simulation path resolves per-element.
        is_array_eq = _has_array_op(eq.lhs) or _has_array_op(eq.rhs)
        if dep is not None and not is_array_eq:
            existing = seen_lhs.get(dep)
            authored_by = (dep, eq.source_system)
            same_source = authored_by in seen_sources
            seen_sources.add(authored_by)
            # Keep every equation authored by one system. The simulation tier
            # classifies duplicate definitions and algebraic constraints.
            if existing is not None and existing.source_system != eq.source_system:
                # A coupling can identify one scalar equation across systems.
                # Coalesce equivalent copies and report conflicting definitions.
                if _same_expression_key(existing.rhs) != _same_expression_key(eq.rhs):
                    raise ConflictingDerivativeError(
                        f"Two systems define non-additive equations for "
                        f"variable {dep!r}: "
                        f"{existing.source_system} vs {eq.source_system}"
                    )
                if not same_source:
                    continue
            seen_lhs[dep] = eq
        flat.equations.append(eq)
    return flat


def _namespace_events(esm_file: EsmFile, flat: FlattenedSystem) -> None:
    """Collect events from components and their resolved subsystems in order."""
    # An instance is addressed by its full name, or by the authored one (esm-spec
    # §6.4), never by the last segment that all instances share.
    made = flat.metadata.placeholder_instances
    several = _several_instances(made)
    in_instance_scope = _instance_scope_test(
        esm_file, flat.metadata.source_systems, {name.split(".", 1)[0] for name in made}
    )
    instance_names = set(chain.from_iterable(flat.metadata.placeholder_instances.values()))
    var_to_namespaced: dict[str, str] = {}
    for name in list(flat.state_variables) + list(flat.parameters):
        if name in instance_names:
            continue
        bare = name.rsplit(".", 1)[-1]
        var_to_namespaced.setdefault(bare, name)

    # An `operator_compose` renaming match DELETED spellings before this ran
    # (§4.7.1 step 4), and the tables above no longer carry them — so an event
    # naming a merged-away state matches nothing here and is left holding a
    # reference to a variable the flattened system does not declare. Seed both
    # spellings an author could have written: the FULLY-QUALIFIED dead name, and
    # its bare local name.
    #
    # The bare half is not redundant. Where the survivor carries a DIFFERENT
    # local name — a `translate` folding `Sink.O3` onto `Chem.ozone` — nothing
    # in the flattened system is spelled `O3` any more, so the bare reference
    # the author wrote inside `Sink` resolves to nothing without it. Where the
    # two locals agree, the loop above already bound the bare name to the
    # survivor and `setdefault` leaves it alone: a LIVE variable always wins
    # over a dead alias, which is the precedence every other name-keyed surface
    # uses — resolution must never shadow a variable the system really has
    # (CONFORMANCE_SPEC §5.35).
    for gone, survivor in (flat.metadata.merged_variable_renames or {}).items():
        var_to_namespaced.setdefault(gone, survivor)
        var_to_namespaced.setdefault(gone.rsplit(".", 1)[-1], survivor)

    # Keep authored names without a unique instance in scope for diagnostics.
    nonunique = [name for name, targets in made.items() if len(targets) != 1]
    for name in nonunique:
        var_to_namespaced.setdefault(name.rsplit(".", 1)[-1], name)

    scope_names = [
        name
        for name in (*flat.state_variables, *flat.parameters, *flat.observed_variables, *nonunique)
        if name not in instance_names
    ]
    merged = flat.metadata.merged_variable_renames or {}
    owned: set[int] = set()

    def component_events(component, path):
        if not isinstance(component, (Model, ReactionSystem)):
            return
        events = (*component.discrete_events, *component.continuous_events)
        if events:
            prefix = path + "."
            local = dict(var_to_namespaced)
            for gone, survivor in merged.items():
                if gone.startswith(prefix):
                    local[gone[len(prefix) :]] = survivor
            for name in scope_names:
                if name.startswith(prefix):
                    local[name[len(prefix) :]] = name
            for event in events:
                owned.add(id(event))
                yield event, local, path
        for key, child in component.subsystems.items():
            yield from component_events(child, path + "." + key)

    def events_with_scope():
        for table in (esm_file.models, esm_file.reaction_systems):
            for name, component in (table or {}).items():
                yield from component_events(component, name)
        for event in esm_file.events:
            if id(event) not in owned:
                yield event, var_to_namespaced, ""

    for event, scope, path in events_with_scope():
        if made:
            names = _event_names(event, scope)
            _refuse_reader(names, path, f"the event {event.name!r}", several)
            for name in sorted(n for n in names if n in made or in_instance_scope(n)):
                if name not in instance_names and name not in merged:
                    raise _unresolved_instance(name, f"the event {event.name!r}")
        if isinstance(event, ContinuousEvent):
            new_conditions = [_namespace_expr(c, "", renames=scope) for c in event.conditions]
            new_affects = _namespace_event_affects(event.affects, scope)
            new_affect_neg = (
                _namespace_event_affects(event.affect_neg, scope)
                if event.affect_neg is not None
                else None
            )
            flat.continuous_events.append(
                ContinuousEvent(
                    name=event.name,
                    conditions=new_conditions,
                    affects=new_affects,
                    affect_neg=new_affect_neg,
                    root_find=event.root_find,
                    reinitialize=event.reinitialize,
                    priority=event.priority,
                    description=event.description,
                )
            )
        elif isinstance(event, DiscreteEvent):
            new_affects = _namespace_event_affects(event.affects, scope)
            flat.discrete_events.append(
                DiscreteEvent(
                    name=event.name,
                    trigger=_namespace_event_trigger(event.trigger, scope),
                    affects=new_affects,
                    priority=event.priority,
                )
            )


def _namespace_event_trigger(trigger: Any, system_var_names: dict[str, str]) -> Any:
    """A ``condition`` trigger's ``value`` is an EXPRESSION, so it names
    variables and is rewritten like an affect's RHS. The other two kinds carry a
    time or a list of times and are pure data.
    """
    if getattr(trigger, "type", None) != "condition":
        return trigger
    value = getattr(trigger, "value", None)
    if isinstance(value, (str, ExprNode)):
        return replace(trigger, value=_namespace_expr(value, "", renames=system_var_names))
    return trigger


def _apply_domain(esm_file: EsmFile, flat: FlattenedSystem) -> None:
    """Pass the file's ``domain`` section through unchanged.

    The Python tier does not currently apply dimension-promotion rules from
    §4.7.6 — only the spatial-rejection check in esm_problem() distinguishes
    discretized systems (time-only) from an undiscretized spatial operator that
    survived into the flattened system.
    """
    if esm_file.domain is not None:
        # Single shared domain (v0.8.0): pass it through unchanged.
        flat.domain = esm_file.domain


def _derive_independent_vars(flat: FlattenedSystem) -> None:
    """Derive independent variables from the equation set.

    Time is always present; a spatial dimension is added when an UNDISCRETIZED
    spatial differential still names it. That signal is derived STRUCTURALLY from
    the ``dim`` axis field carried by such a node (esm-spec §4.9.1) — never from a
    hardcoded op-name list — so no open-tier op is privileged over a custom
    rewrite-target op. A discretized (array) system carries no such ``dim`` node
    and correctly stays a pure ODE (``independent_variables == ["t"]``).
    """
    independent: list[str] = ["t"]
    for eq in flat.equations:
        for dim in (*_spatial_dims_in_expr(eq.lhs), *_spatial_dims_in_expr(eq.rhs)):
            if dim not in independent:
                independent.append(dim)
    flat.independent_variables = independent


# ============================================================================
# The canonical §4.7.5-step-4 fields derived from the assembled system
# ============================================================================


def _classification_var(var: FlattenedVariable, declared: str) -> dict[str, Any]:
    """One flattened variable as the two-type DECLARED view esm-spec §6.3.1's
    classification functions read.

    ``FlattenedVariable.type`` is already a DERIVED role ("state" / "observed" /
    "species" / "parameter"), and §6.3.1 is explicit that reading a derived role
    to answer a derived question is exactly what 1.0.0 removes. So the view hands
    the classifier the two declared types and the raw ``update`` /
    ``distribution`` metadata, and lets it derive everything else from the
    flattened equations — the same code path, and therefore the same answers, as
    the per-model accessors.
    """
    return {
        "type": declared,
        "units": var.units,
        "default": var.default,
        "shape": var.shape,
        "update": var.update,
        "distribution": var.distribution,
    }


def _classification_view(flat: FlattenedSystem) -> dict[str, Any]:
    """A model-shaped view of ``flat`` that :mod:`.classification` accepts.

    Classification is re-run over the FLATTENED system rather than per component
    because flattening moves the ground under it: ``operator_compose`` merges two
    RHSs into one equation, ``variable_map`` deletes a parameter and promotes a
    variable in its place, and the pointwise lift rewrites a scalar state ODE
    into an ``faq``. A per-component answer namespaced after the fact would
    describe the document, not the system that was produced from it.
    """
    variables: dict[str, Any] = {}
    for name, var in flat.state_variables.items():
        variables[name] = _classification_var(var, "unknown")
    for name, var in flat.observed_variables.items():
        variables.setdefault(name, _classification_var(var, "unknown"))
    for name, var in flat.parameters.items():
        variables.setdefault(name, _classification_var(var, "parameter"))
    return {"variables": variables, "equations": flat.equations}


def _in_document_order(
    names: set[str], *maps: OrderedDict[str, FlattenedVariable]
) -> OrderedDict[str, FlattenedVariable]:
    """Select ``names`` out of ``maps``, keeping each map's insertion order.

    The classification accessors return SORTED name lists — a set-valued answer
    spelled as a list. esm-libraries-spec §4.7.5 step 4 requires DOCUMENT order
    of every map on the FlattenedSystem, so membership comes from the accessor
    and position comes from the already-document-ordered map being filtered.
    Sorting here instead would be observable: a parameter vector is positional.
    """
    out: OrderedDict[str, FlattenedVariable] = OrderedDict()
    for m in maps:
        for name, var in m.items():
            if name in names and name not in out:
                out[name] = var
    return out


def _classify_flattened(flat: FlattenedSystem) -> None:
    """Fill the §6.3.1 SUBSET maps — `algebraic_variables`,
    `brownian_parameters`, `discrete_parameters` — on ``flat``.

    Delegates every membership decision to :mod:`.classification`, the binding's
    only sanctioned answer to these questions (esm-spec §6.3.1), and does nothing
    here but re-impose document order. In particular there is no local
    ``update.kind == "wiener"`` test: one derivation serving flatten, validation
    and the conformance corpus is the whole point of that module.

    Each map is a SUBSET of the map it classifies and the classified map keeps
    every member: `brownian_parameters` ⊆ `parameters`, `discrete_parameters` ⊆
    `parameters`, `algebraic_variables` ⊆ `state_variables`.
    """
    from .classification import algebraic_unknowns, brownian_parameters, discrete_parameters

    view = _classification_view(flat)
    flat.algebraic_variables = _in_document_order(
        set(algebraic_unknowns(view)), flat.state_variables, flat.observed_variables
    )
    flat.brownian_parameters = _in_document_order(set(brownian_parameters(view)), flat.parameters)
    flat.discrete_parameters = _in_document_order(set(discrete_parameters(view)), flat.parameters)


def _collect_field_ics(flat: FlattenedSystem, extents: dict[str, int]) -> None:
    """Split the initialization equations (every equation that mentions ``ic``,
    esm-spec §11.4.3) out of ``flat.equations``: the EXPLICIT initial
    conditions go to ``flat.field_ics`` as ordered ``(target, value)`` pairs,
    and every other one to ``flat.initialization_equations``.

    An explicit initial condition is ``ic(u) ~ e`` or ``e ~ ic(u)`` with ``e``
    mentioning no ``ic`` and ``u`` not an observed
    (:func:`~.classification.explicit_initial_condition`); ``ic(y) ~ e`` of an
    observed ``y`` constrains the starting values ``y`` reads and is an
    equation of the system. Neither kind is an equation of motion, so both
    leave ``equations`` (esm-libraries-spec §4.7.5 step 4) and the main balance.

    Two explicit initial conditions that set the same cell of one unknown are a
    conflict, ``conflicting_derivative``; two ``faq`` values over disjoint
    cells are not. Runs LAST, after the pointwise lift and the
    independent-variable derivation, so every intermediate pass sees the
    equation list it always did."""
    observed = set(flat.observed_variables)

    def not_observed(u: str) -> bool:
        return u not in observed

    ics: list[tuple[str, Expr]] = []
    system: list[FlattenedEquation] = []
    remaining: list[FlattenedEquation] = []
    for eq in flat.equations:
        if not is_initial_condition(eq):
            remaining.append(eq)
            continue
        explicit = explicit_initial_condition(eq.lhs, eq.rhs, not_observed)
        if explicit is not None:
            ics.append((explicit[0], _place_initial_value(flat, extents, *explicit)))
        else:
            system.append(_place_solved_form(flat, extents, eq))
    _refuse_conflicting_initial_conditions(flat, ics)
    flat.field_ics = ics
    flat.initialization_equations = system
    flat.equations = remaining


def _place_initial_value(
    flat: FlattenedSystem, extents: dict[str, int], name: str, value: Expr
) -> Expr:
    """The value of an initial condition of ``name`` with its aggregations in
    ``name``'s frame (esm-spec §11.4.3, §4.3.4 rule 1): on the axes their index
    sets name, and repeated along the others and along singletons, as in an
    equation's right-hand side. An array written out in place that is shorter
    than ``name`` becomes an aggregation over the cells it sets. Done here, so
    that every reader of the flattened system sees one box per axis."""
    from .shape_cover import cells_set

    var = flat.state_variables.get(name) or flat.observed_variables.get(name)
    shape = list(getattr(var, "shape", None) or [])
    if not shape or not all(isinstance(axis, str) for axis in shape):
        return value
    return _place_for_unknown(
        cells_set(value, shape, extents), name, shape, "the initial condition of"
    )


def _place_for_unknown(value: Expr, name: str, shape: list[str], site: str) -> Expr:
    from .shape_cover import ForeignSetError, place_in_frame

    try:
        return place_in_frame(value, shape)
    except ForeignSetError as e:
        raise ShapeCoverError(
            ARRAY_SHAPE_MISMATCH,
            f"{site} '{name}' holds an aggregation over "
            f"[{', '.join(e.sets)}], and '{name}', declared over [{', '.join(shape)}], has no "
            f"index set '{e.foreign}' (esm-spec §4.3.4)",
            {"variable": name, "result_shape": shape, "missing_index_set": e.foreign},
        ) from None


def _place_solved_form(
    flat: FlattenedSystem, extents: dict[str, int], eq: FlattenedEquation
) -> FlattenedEquation:
    """An equation of the initialization system, the other side of a solved
    form (``ic(u) ~ e``, ``e`` reading starting values) in ``u``'s frame too."""
    for side, other in (("rhs", eq.lhs), ("lhs", eq.rhs)):
        name = ic_target(other)
        if name is not None:
            value = getattr(eq, side)
            placed = _place_initial_value(flat, extents, name, value)
            return eq if placed is value else replace(eq, **{side: placed})
    return eq


def _refuse_conflicting_initial_conditions(
    flat: FlattenedSystem, ics: list[tuple[str, Expr]]
) -> None:
    """``conflicting_derivative`` for two explicit initial conditions that set
    one cell (esm-spec §11.4.3): an authored ``ic(x)`` and an operator's
    ``ic(_var)`` expanded onto ``x``, ``ic(u) ~ 1`` and ``2 ~ ic(u)``, or two
    ``faq`` values over overlapping ranges. A target whose cells cannot be
    counted statically is read as all of them."""
    set_by: dict[str, set[int] | None] = {}
    clashes: list[str] = []
    times_set = Counter(target for target, _ in ics)
    for target, value in ics:
        if times_set[target] == 1:
            continue
        cells: set[int] | None = None
        var = flat.state_variables.get(target)
        extents = [
            index_set_extent((flat.index_sets or {}).get(ax, {}))
            for ax in (getattr(var, "shape", None) or [])
        ]
        if var is not None and None not in extents:
            try:
                cells = set(cells_set(value, tuple(extents), flat.index_sets))  # type: ignore[arg-type]
            except ValueError:
                cells = None
        if target in set_by:
            before = set_by[target]
            if before is None or cells is None or before & cells:
                if target not in clashes:
                    clashes.append(target)
            set_by[target] = None if before is None or cells is None else before | cells
        else:
            set_by[target] = cells
    if clashes:
        raise ConflictingDerivativeError(
            f"{CONFLICTING_DERIVATIVE}: more than one explicit initial condition sets the same "
            f"cell of {', '.join(clashes)} (esm-spec §11.4.3: an authored `ic(x)` and an "
            "operator's `ic(_var)` expanded onto it, a mirrored `e ~ ic(x)`, or two `faq` "
            "values over overlapping ranges)"
        )


def _legacy_initialization_equations(model: Model) -> tuple[list[Equation], dict[str, Expr]]:
    """A code-built model's deprecated ``initialization_equations`` read
    exactly as the loader reads them (esm-spec §11.4.4,
    :func:`~.ic_migration.migrate_initialization_equations`): the ``ic``
    equations it appends to the model's equations, and the ``guesses`` entries
    it adds for a model with no time derivative. A loaded document's block was
    rewritten at the wire boundary and never reaches here."""
    if not getattr(model, "initialization_equations", None):
        return [], {}
    from .ic_migration import migrate_initialization_equations
    from .parse import _parse_equation, _parse_expression
    from .serialize import _serialize_model

    raw = _serialize_model(model)
    before = len(raw.get("equations") or [])
    had = set(raw.get("guesses") or {})
    migrate_initialization_equations({"models": {"model": raw}})
    equations = [_parse_equation(e) for e in (raw.get("equations") or [])[before:]]
    guesses = {
        name: (float(g) if isinstance(g, (int, float)) else _parse_expression(g))
        for name, g in (raw.get("guesses") or {}).items()
        if name not in had
    }
    return equations, guesses


def _merged_template_registry(esm_file: EsmFile) -> dict[str, Any]:
    """The MERGED expression-template registry of the flattened representation
    (esm-spec §9.6.4 rule 7, §10.7; esm-libraries-spec §4.7.5 step 4).

    1. **Close, then union.** A body's free names are read at each reference's
       site, in the scope of the (sub)system that owns the reference (esm-spec
       §9.6.4 rules 1-2), and one definition may serve several scopes (a leaf
       mounted twice, a component's template referenced from one of its
       subsystems). So every component's carried block, models and reaction
       systems alike, is first CLOSED
       (:func:`~.lower_expression_templates.tpl_explicit_free`): each body's
       free names become trailing ``params``, sorted by UTF-8 bytes, and a
       nested reference binds its callee's added parameters to the same names.
       The dedup below compares closed bodies.
    2. **Merge** (:func:`~.lower_expression_templates._merge_flat_registry`):
       deep-equal same-name entries dedupe at first occurrence; on a collision
       each distinct definition is renamed ``<ComponentPath>.<name>`` after its
       first owner, and the collision propagates along the reference DAG.

    ``match`` rules are excluded: only match-less templates are referenceable
    (§9.6.2), so only they can be merged.

    Components are walked in DOCUMENT order (models in file order, then reaction
    systems), which is what step 4's ordering rule requires.

    Python's typed path expands every reference at load (esm-spec §9.6.4 rule 2),
    so no equation reaching here carries an ``apply_expression_template`` node:
    there are no reference sites left to bind the added parameters at or to
    rename (step 4's "Applicability" paragraph). The registry is still carried,
    closed, because the field is normative and a consumer must be able to
    reconstitute the reference-preserving document from the flattened form.
    """
    from .lower_expression_templates import (
        _matchless,
        _merge_flat_registry,
        tpl_explicit_free,
    )

    component_templates = getattr(esm_file, "component_templates", None) or {}
    if not component_templates:
        return {}

    # Document order: models as the file declares them, then reaction systems.
    ordered_keys = [f"models.{n}" for n in esm_file.models] + [
        f"reaction_systems.{n}" for n in esm_file.reaction_systems
    ]
    for key in component_templates:  # a component the typed file no longer holds
        if key not in ordered_keys:
            ordered_keys.append(key)

    blocks: list[tuple[str, Any]] = []
    for compkey in ordered_keys:
        block = component_templates.get(compkey)
        if not isinstance(block, dict):
            continue
        _section, _, cname = compkey.partition(".")
        closed, _added = tpl_explicit_free(_matchless(block))
        blocks.append((cname, closed))
    merged, _rename = _merge_flat_registry(blocks)
    return merged


def flatten(esm_file: EsmFile, base_path: str = ".", load_ref=None) -> FlattenedSystem:
    """Flatten a coupled multi-system EsmFile per spec §4.7.5.

    The result is the canonical intermediate representation: dot-namespaced
    variables, equations as Expr trees, coupling rules resolved into the
    equation set, and metadata recording what happened.

    ``base_path`` / ``load_ref`` are only consulted when the file carries a
    ``coupling_import`` coupling entry (esm-spec §10.10): each such entry loads
    the referenced coupling-library file (via ``load_ref(ref, base_path)``,
    defaulting to a disk reader relative to ``base_path``) and expands into
    concrete edges spliced in its position, before the coupling-rule step.

    Raises
    ------
    ValueError
        If the file has no models, no reaction systems, and nothing to flatten.
    ConflictingDerivativeError
        If two source systems define non-additive equations for the same
        dependent variable.
    DomainUnitMismatchError
        If an ``identity``-transform ``variable_map`` bridges two variables whose
        declared, non-empty units differ (spec §4.7.6).
    ExpressionTemplateError
        For any esm-spec §10.11 coupling-import / coupling-library diagnostic.
    EquationCountMismatchError
        If the composed system's equations do not balance its unknowns
        (esm-spec §4.9.4 layer 2, :func:`_check_flat_balance`).
    """
    return _flatten_composed(esm_file, base_path, load_ref, check_balance=True)


def conflicting_derivative_species(
    esm_file: EsmFile, coupling_entries: Iterable[CouplingEntry]
) -> list[str]:
    """The species, sorted by qualified name, that an explicit ``D(X)`` equation
    of a model and a reaction both determine (esm-libraries-spec §4.7.5,
    "Conflict detection"). A species is exempt when one ``operator_compose``
    entry names both the top-level component that holds the equation and the
    species' top-level reaction system: that entry sums the two right-hand sides.
    """
    explicit: set[tuple[str, str]] = set()
    reacting: set[str] = set()

    def walk(component: Any, prefix: str, top: str) -> None:
        if isinstance(component, Model):
            for eq in component.equations:
                name = _d_target(eq.lhs)
                if name is not None:
                    explicit.add((name if "." in name else f"{prefix}.{name}", top))
        elif isinstance(component, ReactionSystem):
            for reaction in component.reactions:
                reacting.update(f"{prefix}.{s}" for s in (*reaction.reactants, *reaction.products))
        else:
            return  # an unresolved mount
        for key, child in component.subsystems.items():
            walk(child, f"{prefix}.{key}", top)

    for name, component in (*esm_file.models.items(), *esm_file.reaction_systems.items()):
        walk(component, name, name)
    composed = [set(e.systems) for e in coupling_entries if isinstance(e, OperatorComposeCoupling)]
    return sorted(
        {
            species
            for species, top in explicit
            if species in reacting
            and not any({top, _top_component(species)} <= systems for systems in composed)
        }
    )


def _flatten_composed(
    esm_file: EsmFile, base_path: str, load_ref, *, check_balance: bool = False
) -> FlattenedSystem:
    """Allow ``esm_problem`` to defer balance until after its more specific refusals."""

    if not esm_file.models and not esm_file.reaction_systems:
        raise ValueError("Cannot flatten an EsmFile with no models or reaction systems")

    unwalkable = unwalkable_name_findings(esm_file)
    if unwalkable:
        code, pointer, message, _details = unwalkable[0]
        raise DeclarationNameError(pointer, message, code)
    shared = duplicate_component_key_findings(esm_file.models, esm_file.reaction_systems)
    if shared:
        pointer, message, _details = shared[0]
        raise DuplicateComponentKeyError(pointer, message)
    _check_local_scoped_refs(esm_file)
    _check_subsystem_bare_names(esm_file)

    # Expand `coupling_import` entries (esm-spec §10.10.3) into concrete edges
    # BEFORE any coupling processing. A file with no coupling_import entries
    # yields its `coupling` list verbatim and needs no options.
    from .coupling_imports import expand_coupling_imports

    coupling_entries = expand_coupling_imports(esm_file, base_path=base_path, load_ref=load_ref)

    # Step 0a: a data-fed parameter with no `shape` takes its record shape
    # from its `param_to_var` targets, and only the expanded coupling list
    # holds them all (esm-spec §8.5.1). Re-check the record-axis rules and
    # learn how many records each data-fed parameter receives.
    record_counts = _check_record_shapes(esm_file, coupling_entries)

    # Step 0b: coupling preflight — reject an `identity` variable_map that bridges
    # two variables with declared, non-empty, different units (spec §4.7.6). Runs
    # over the expanded coupling list so imported edges are checked too.
    _check_variable_map_units(esm_file, coupling_entries)
    conflicting = conflicting_derivative_species(esm_file, coupling_entries)
    if conflicting:
        raise ConflictingDerivativeError(
            "species with both an explicit derivative equation and a reaction contribution: "
            f"{', '.join(conflicting)} (esm-libraries-spec §4.7.5)"
        )

    # Step 0c: every `translate` endpoint names a declared variable (esm-spec
    # §10.2), imported edges included.
    _check_translate_endpoints(esm_file, coupling_entries)

    # Step 1: collect every component system into a per-system bag of variables.
    components, source_systems = _collect_components(esm_file)
    metadata = FlattenMetadata(
        source_systems=list(source_systems),
        reserved_liftings=_reserved_liftings(coupling_entries),
    )

    # Step 2: resolve coupling entries into the per-component equation sets. The
    # expanded coupling list (post coupling_import) drives the coupling walk.
    _apply_couplings(esm_file, components, metadata, coupling_entries)

    # Step 3: assemble the final FlattenedSystem from the per-component pieces.
    flat = _assemble_system(esm_file, components, metadata)
    for lf in flat.loader_fields:
        lf.records_per_sample = record_counts.get(lf.name, 1)

    # Step 4: collect and namespace events.
    _namespace_events(esm_file, flat)

    # Step 4b: pointwise spatial lift (esm-spec §10.5) over the expanded couplings.
    _apply_pointwise_lift(flat, coupling_entries)
    _check_lifted_axes(flat)

    # Step 4c (esm-libraries-spec §4.7.5 step 3a): resolve a right-hand-side
    # STRUCTURAL time derivative of an ODE unknown to the tendency this system
    # defines for it. Runs after the lift so it sees the equations the lift
    # produced, and after component collection so a reaction network's
    # mass-action tendency (§7.4) is available to a sibling model's scoped
    # `D(Chem.O3, t)`.
    _resolve_rhs_time_derivatives(flat)

    # Step 5: domain pass-through.
    _apply_domain(esm_file, flat)

    # Step 6: derive independent variables from the equation set.
    _derive_independent_vars(flat)

    # Step 7: the remaining canonical §4.7.5-step-4 fields. All three run LAST,
    # over the finished system, so they see the equations coupling and the
    # pointwise lift actually produced rather than the ones the document
    # declared.
    #
    # The §6.3.1 subsets (`algebraic_variables`, `brownian_parameters`,
    # `discrete_parameters`), re-derived through `classification`.
    _classify_flattened(flat)
    # The deferred `ic` equations (esm-spec §11.4.1) as (state, expr) pairs.
    extents = _index_set_extents(flat)
    _collect_field_ics(flat, extents)
    # The merged expression-template registry (esm-spec §9.6.4 rule 7, §10.7).
    flat.template_registry = _merged_template_registry(esm_file)

    # Step 8: bring a scaled ANGLE argument of `sin`/`cos`/`tan` to radians
    # (esm-spec §4.8.3, issue #409). See `_normalize_angle_arguments`.
    _normalize_angle_arguments(flat)

    # Step 9: write the elementwise lift (esm-spec §9.6.11) into the equations.
    from .elementwise_lift import write_elementwise_lift

    write_elementwise_lift(flat)
    if check_balance:
        _check_flat_balance(flat, extents)
    return flat


def _check_translate_endpoints(esm_file: EsmFile, coupling_entries: list[Any]) -> None:
    """Refuse the first ``operator_compose`` ``translate`` endpoint that names
    no declared variable (esm-spec §10.2), with
    :class:`OperatorComposeUnresolvedTranslateError`."""
    entries = [
        (i, e)
        for i, e in enumerate(coupling_entries)
        if isinstance(e, OperatorComposeCoupling) and e.translate
    ]
    if not entries:
        return
    mounts: set[str] = set()
    declared = declared_scoped_members(esm_file, mounts=mounts)
    for i, entry in entries:
        missing = unresolved_translate_endpoints(entry.systems, entry.translate, declared, mounts)
        if missing:
            raise OperatorComposeUnresolvedTranslateError(
                f"coupling[{i}]: operator_compose translate endpoint {missing[0]!r} names "
                f"no declared variable (esm-spec §10.2)."
            )


def _check_record_shapes(esm_file: EsmFile, coupling_entries: list[Any]) -> dict[str, int]:
    """Re-check esm-spec §8.5.1 rules 2 and 3 and the ``records_per_sample``
    agreement rule with every ``coupling_import`` expanded and every ref
    mounted, so with the index sets of mounted files in view, raising
    :class:`RecordAxisError` (or :class:`RecordsPerSampleInvalidError`) under
    the code and rule pointer validation would use. Returns the number of
    records each data-fed parameter receives, keyed by its flattened name.

    The record shape is the parameter's own ``shape`` when it declares one
    (``[]`` included: a scalar buffer); else the declared shapes of the
    ``param_to_var`` targets of the EXPANDED coupling sequence; with none, the
    record shape is empty. A target that names no declaration is the coupling
    walk's to report (:class:`VariableMapUnresolvedEndpointError`), not this
    check's.
    """
    targets: dict[str, list[str]] = {}
    for entry in coupling_entries:
        if (
            isinstance(entry, VariableMapCoupling)
            and entry.transform == "param_to_var"
            and isinstance(entry.from_var, str)
            and isinstance(entry.to_var, str)
        ):
            targets.setdefault(entry.from_var, []).append(entry.to_var)

    sources = esm_file.data_sources or {}
    index_sets = esm_file.index_sets or {}
    counts: dict[str, int] = {}

    def declared_shape(scoped: str) -> list[Any] | None:
        *path, vname = scoped.split(".")
        if not path:
            return None
        if path[0] in esm_file.models:
            node: Any = esm_file.models.get(path[0])
            for seg in path[1:]:
                node = node.subsystems.get(seg) if isinstance(node, Model) else None
            if not isinstance(node, Model) or vname not in node.variables:
                return None
            return list(node.variables[vname].shape or [])
        rs: Any = esm_file.reaction_systems.get(path[0])
        for seg in path[1:]:
            rs = rs.subsystems.get(seg) if isinstance(rs, ReactionSystem) else None
        if not isinstance(rs, ReactionSystem):
            return None
        param = next((p for p in rs.parameters if p.name == vname), None)
        return None if param is None else list(param.shape or [])

    def check(vname: str, var: Any, scope: str, pointer: str) -> None:
        if var.update is None:
            return
        rules = (
            [(f"/{i}", r) for i, r in enumerate(var.update)]
            if isinstance(var.update, list)
            else [("", var.update)]
        )
        for suffix, rule in rules:
            if rule.kind != "data" or rule.from_source is None:
                continue
            source = sources.get(rule.source)
            if source is None:
                continue  # validation reports data_source_undefined
            scoped = f"{scope}.{vname}"
            if var.shape is not None:
                shapes = [list(var.shape)]
            else:
                tos = targets.get(scoped, [])
                resolved = [declared_shape(to) for to in tos]
                shapes = [shape for shape in resolved if shape is not None] if tos else [[]]
            misplaced, count = judge_record_shapes(index_sets, shapes, undeclared_is_plain=True)
            written, _where = written_records_per_sample(rule.from_source, source)
            findings = record_shape_findings(
                vname, scoped, rule.source, source, shapes, misplaced, count, written
            )
            if findings:
                code, message, _details = findings[0]
                at = f"{pointer}/{pointer_token(vname)}/update{suffix}"
                if code == "records_per_sample_invalid":
                    raise RecordsPerSampleInvalidError(at, message)
                raise RecordAxisError(at, message, code)
            counts[scoped] = count if count is not None else 1

    def walk(model: Model, scope: str, pointer: str) -> None:
        for vname, var in model.variables.items():
            check(vname, var, scope, f"{pointer}/variables")
        for sname, sub in model.subsystems.items():
            if isinstance(sub, Model):
                walk(sub, f"{scope}.{sname}", f"{pointer}/subsystems/{pointer_token(sname)}")

    def walk_rs(rs: ReactionSystem, scope: str, pointer: str) -> None:
        for param in rs.parameters:
            check(param.name, param, scope, f"{pointer}/parameters")
        for sname, sub in rs.subsystems.items():
            if isinstance(sub, ReactionSystem):
                walk_rs(sub, f"{scope}.{sname}", f"{pointer}/subsystems/{pointer_token(sname)}")

    for mname, model in esm_file.models.items():
        if isinstance(model, Model):
            walk(model, mname, f"/models/{pointer_token(mname)}")
    for rname, rs in esm_file.reaction_systems.items():
        if isinstance(rs, ReactionSystem):
            walk_rs(rs, rname, f"/reaction_systems/{pointer_token(rname)}")
    return counts


def _normalize_angle_arguments(flat: FlattenedSystem) -> None:
    """Fold the declared angle scale into every circular-trig argument, so the
    evaluator receives RADIANS (esm-spec §4.8.3 "Angles are the ONE exception").

    ``deg`` is a registry unit at scale pi/180, so ``sin(theta [deg])`` is a
    CONFORMING document — and before this it handed the stored number straight
    to ``sin``, returning ``sin(90)`` = 0.894 where 1 was meant, with no
    diagnostic (issue #409). The conversion is exact and has exactly one
    reading, which is why this half converts where the dimensionless-but-scaled
    half refuses.

    **Why here.** ``flatten`` is the single funnel every evaluator draws from —
    the scalar interpreter, the NumPy interpreter and the array simulator all
    consume a :class:`FlattenedSystem` — so one phase here converts for all of
    them, and they cannot diverge. It is NOT on the validation path
    (``validate_units`` never flattens), so the checker keeps seeing the
    authored spelling: a rewrite visible to the checker would turn
    ``sin(theta [deg])`` into ``sin(theta * 0.01745...)``, whose bare literal
    makes the product UNDETERMINABLE (§4.8.4) and silently disables the very
    check this change strengthens.

    The same phase, at the same place in the pipeline, is in every binding.
    """
    from .units import angle_normalization_factor, flattened_unit_env, normalize_angle_arguments

    env = flattened_unit_env(
        {
            **flat.state_variables,
            **flat.parameters,
            **flat.observed_variables,
        }
    )
    # A document that declares no angle at a scale other than 1 cannot be
    # rewritten, so decide that from the DECLARATIONS and walk nothing.
    if not any(angle_normalization_factor(unit) is not None for unit in env.values()):
        return

    def rewrite(expr):
        return normalize_angle_arguments(expr, env)

    flat.equations = [_map_contributions(eq, rewrite) for eq in flat.equations]
    flat.field_ics = [(name, rewrite(expr)) for name, expr in flat.field_ics]
    flat.initialization_equations = [
        replace(eq, lhs=rewrite(eq.lhs), rhs=rewrite(eq.rhs))
        for eq in flat.initialization_equations
    ]
    # Events are rewritten too, although no evaluator in THIS binding runs one
    # (`unsupported_construct`, esm-spec §9.6.6). The flattened form is a
    # cross-binding artefact — the Julia binding exports it to
    # ModelingToolkit, which does run events — so leaving a `sin(theta [deg])`
    # in an event condition unconverted would put the defect back in the one
    # place a binding still evaluates it, and would make the five flattened
    # forms disagree.
    for event in flat.continuous_events:
        event.conditions = [rewrite(c) for c in event.conditions]
        for affect in event.affects:
            affect.rhs = rewrite(affect.rhs)
        for affect in event.affect_neg or []:
            affect.rhs = rewrite(affect.rhs)
    for discrete in flat.discrete_events:
        if discrete.trigger.type == "condition":
            discrete.trigger.value = rewrite(discrete.trigger.value)
        for affect in discrete.affects:
            affect.rhs = rewrite(affect.rhs)


def _is_structural_time_derivative(expr: Expr) -> bool:
    """True for the STRUCTURAL time derivative — ``D`` with ``wrt: "t"`` or no
    ``wrt`` at all (esm-spec §4.2: an absent ``wrt`` MEANS ``t``), applied to a
    single operand.

    The complement of
    :func:`~earthsci_ast.op_registry.is_rewrite_target_derivative`, which is the
    SPATIAL tier: a ``D`` whose ``wrt`` names an axis, lowered to a stencil by a
    discretization rule and never evaluated."""
    from .op_registry import is_rewrite_target_derivative

    return (
        isinstance(expr, ExprNode)
        and expr.op == "D"
        and len(expr.args) == 1
        and not is_rewrite_target_derivative(expr.op, expr.wrt)
    )


def _derivative_target(expr: Expr) -> str | None:
    """The bare variable name a structural ``D`` differentiates, or ``None``."""
    if not _is_structural_time_derivative(expr):
        return None
    arg = expr.args[0]  # type: ignore[union-attr]
    return arg if isinstance(arg, str) else None


def _lifted_target(eq: FlattenedEquation) -> str | None:
    """The state a pointwise-lifted equation defines: ``x`` of its left-hand
    side ``faq(D(index(x, ℓ…)))``, else ``None``."""
    lhs = eq.lhs
    if not (eq.lifted and isinstance(lhs, ExprNode) and lhs.op == "faq"):
        return None
    inner = lhs.expr
    if not _is_structural_time_derivative(inner):
        return None
    arg = inner.args[0]  # type: ignore[union-attr]
    if (
        isinstance(arg, ExprNode)
        and arg.op == "index"
        and arg.args
        and isinstance(arg.args[0], str)
    ):
        return arg.args[0]
    return None


def _is_lifted_tendency(expr: Expr) -> bool:
    """Whether a tendency is a lifted right-hand side: a ``faq`` with output
    indices."""
    return isinstance(expr, ExprNode) and expr.op == "faq" and bool(expr.output_idx)


def _zero() -> Expr:
    return 0.0


def _is_number(e: Expr) -> bool:
    return isinstance(e, (int, float)) and not isinstance(e, bool)


def _is_zero(e: Expr) -> bool:
    return _is_number(e) and float(e) == 0.0


def _is_one(e: Expr) -> bool:
    return _is_number(e) and float(e) == 1.0


def _sum(terms: list[Expr]) -> Expr:
    """Folding sum. Folding is not cosmetic: a parameter and a literal both
    differentiate to ``0``, so an unfolded product rule would emit ``0*x`` shapes
    throughout and ``D(k, t)`` would be a sum of zeros rather than the literal
    ``0`` a downstream classifier can read as constant."""
    kept = [t for t in terms if not _is_zero(t)]
    if not kept:
        return _zero()
    if len(kept) == 1:
        return kept[0]
    return ExprNode(op="+", args=kept)


def _negate(a: Expr) -> Expr:
    if _is_zero(a):
        return _zero()
    if _is_number(a):
        return -a
    # Unary ``-``, not ``neg``: both spell negation, but the Rust scalar
    # interpreter has an arm for the first and none for the second, so emitting
    # ``neg`` here would make one backend answer NaN.
    return ExprNode(op="-", args=[a])


def _difference(a: Expr, b: Expr) -> Expr:
    if _is_zero(b):
        return a
    if _is_zero(a):
        return _negate(b)
    return ExprNode(op="-", args=[a, b])


def _product(factors: list[Expr]) -> Expr:
    if any(_is_zero(f) for f in factors):
        return _zero()
    kept = [f for f in factors if not _is_one(f)]
    if not kept:
        return 1.0
    if len(kept) == 1:
        return kept[0]
    return ExprNode(op="*", args=kept)


def _quotient(a: Expr, b: Expr) -> Expr:
    if _is_zero(a):
        return _zero()
    return ExprNode(op="/", args=[a, b])


def _substitute_time_derivatives(
    expr: Expr,
    tendency: dict[str, Expr],
    definition: dict[str, Expr],
    time_invariant: frozenset[str],
    active: list[str],
) -> Expr:
    """Rewrite every structural ``D`` inside ``expr``, leaving the ones
    :func:`_deriv` cannot answer exactly as authored, for the gate to report."""
    if not isinstance(expr, ExprNode):
        return expr
    if expr.op == "ic":
        # `ic(D(x))` is x's tendency at the STARTING values (esm-spec §11.4.2
        # item 8), not its trajectory tendency: the initialization system reads
        # it there, so it is kept as written.
        return expr
    if _is_structural_time_derivative(expr):
        arg = expr.args[0] if expr.args else None
        if arg is not None:
            out = _deriv(arg, tendency, definition, time_invariant, active)
            if out is not None:
                return out
        return expr
    return map_children(
        expr,
        lambda child: _substitute_time_derivatives(
            child, tendency, definition, time_invariant, active
        ),
    )


def _deriv(
    expr: Expr,
    tendency: dict[str, Expr],
    definition: dict[str, Expr],
    time_invariant: frozenset[str],
    active: list[str],
) -> Expr | None:
    """d/dt of ``expr``, or ``None`` when this format does not define it."""
    if isinstance(expr, str):
        name = expr
        if name in active:
            return None  # a cycle: stop here and let the gate name it
        if name in tendency:
            active.append(name)
            try:
                return _substitute_time_derivatives(
                    tendency[name], tendency, definition, time_invariant, active
                )
            finally:
                active.pop()
        if name in definition:
            # CHAIN RULE: an observed's total time derivative is its defining
            # right-hand side differentiated by this same rule, one level down.
            active.append(name)
            try:
                return _deriv(definition[name], tendency, definition, time_invariant, active)
            finally:
                active.pop()
        if name in time_invariant:
            return _zero()
        # A name in none of the three. Answering ``0`` for a name this pass does
        # not recognise is exactly the invention §4.2 forbids.
        return None
    if _is_number(expr):
        return _zero()
    if not isinstance(expr, ExprNode):
        return None

    def d(a: Expr) -> Expr | None:
        return _deriv(a, tendency, definition, time_invariant, active)

    op = expr.op
    args = list(expr.args or [])
    if (
        op == "index"
        and args
        and isinstance(args[0], str)
        and _is_lifted_tendency(tendency.get(args[0]))
    ):
        # One cell of a lifted state: that cell of its lifted tendency.
        whole = _deriv(args[0], tendency, definition, time_invariant, active)
        if whole is None:
            return None
        return ExprNode(op="index", args=[whole, *args[1:]])
    if op == "+":
        terms: list[Expr] = []
        for a in args:
            da = d(a)
            if da is None:
                return None
            terms.append(da)
        return _sum(terms)
    if op == "-":
        if len(args) == 1:
            da = d(args[0])
            return None if da is None else _negate(da)
        if not args:
            return None
        # Two or more operands: the derivative of the left fold is the fold of
        # the derivatives (esm-spec §4.2).
        acc = d(args[0])
        for b in args[1:]:
            db = d(b)
            if acc is None or db is None:
                return None
            acc = _difference(acc, db)
        return acc
    if op == "neg" and len(args) == 1:
        da = d(args[0])
        return None if da is None else _negate(da)
    if op == "*":
        # Product rule over an n-ary ``*``: one term per factor, that factor
        # differentiated and the others left alone.
        terms = []
        for i, a in enumerate(args):
            da = d(a)
            if da is None:
                return None
            if _is_zero(da):
                continue
            terms.append(_product([da] + [b for j, b in enumerate(args) if j != i]))
        return _sum(terms)
    if op == "/" and len(args) == 2:
        u, v = args
        du, dv = d(u), d(v)
        if du is None or dv is None:
            return None
        if _is_zero(dv):
            # ``v`` is constant in t, so (u/v)' = u'/v — which keeps the common
            # ``D(x, t)/c`` shape small.
            return _quotient(du, v)
        num = _difference(_product([du, v]), _product([u, dv]))
        return _quotient(num, _product([v, v]))
    return None


def _has_time_derivative(expr: Expr) -> bool:
    """Does ``expr`` carry a structural ``D`` anywhere?"""
    return any(
        isinstance(node, ExprNode) and _is_structural_time_derivative(node)
        for node in walk_once(expr)
    )


def _resolve_rhs_time_derivatives(flat: FlattenedSystem) -> None:
    """Step 4c of :func:`flatten`: rewrite every right-hand-side STRUCTURAL time
    derivative into the tendency this system already defines for it
    (esm-spec §4.2).

    ``D`` on an equation's LEFT-hand side is structural: it is what makes the
    equation differential, and system assembly consumes it. On a RIGHT-hand side
    there was no consumer, so an observed written ``dxdt ~ D(x, t)`` — the
    standard shape for asserting a species tendency at ``t = 0`` (esm-spec
    §6.6.2, "instantaneous-derivative test shape") — was unrunnable: this binding
    raised ``unlowered_operator`` and the Rust binding silently evaluated it to
    ``0``.

    Neither answer was right, because everything needed is already in the
    system. ``D(x, t)`` over a STATE is ``x``'s own ``D(x)/dt ~ f``; ``D(y, t)``
    over an OBSERVED is the total derivative of ``y``'s defining equation, which
    is that equation's right-hand side differentiated by the same rule one level
    down. So the whole rule is the one recursive walk :func:`_deriv`, and it runs
    HERE — the layer that qualifies names, applies coupling and lowers a reaction
    network to its mass-action ODEs — so no evaluator ever meets a right-hand-side
    ``D`` and every consumer of the flattened system answers alike. It is what
    lets ``D(Chem.O3, t)`` in a sibling model resolve to the mechanism's tendency
    (esm-spec §7.4) with no runner knowing anything about reactions.

    What :func:`_deriv` covers, and nothing else: a STATE (its tendency, with any
    ``D`` inside that tendency resolved in turn, so a chained
    ``D(lai)/dt ~ sla * D(biomass)/dt`` terminates in states); an OBSERVED (the
    chain rule, by substituting its definition and differentiating it); a
    TIME-INVARIANT name or a literal (``0``); and ``+``, unary and binary ``-``,
    ``neg``, n-ary ``*`` and binary ``/``, distributed by the sum, product and
    quotient rules. Every other shape — ``^``, a call, a reduction, a nested
    ``D``, a name in no table — and every cyclic chain resolves to NOTHING and is
    left exactly as authored, to be refused with ``unlowered_operator``: §4.2
    forbids inventing a value there, in particular ``0``. A SPATIAL ``D`` is
    untouched (§9.6.8 owns it), and left-hand sides are never rewritten.

    Mirrors the Rust ``flatten::resolve_rhs_time_derivatives`` and the Julia
    ``_resolve_rhs_time_derivatives!`` exactly.
    """
    tendency: dict[str, Expr] = {}
    definition: dict[str, Expr] = {}
    for eq in flat.equations:
        target = _derivative_target(eq.lhs) or _lifted_target(eq)
        if target is not None:
            # A lifted state's tendency is its lifted right-hand side, the
            # `faq` over its index sets (esm-libraries-spec §4.7.5 step 3a).
            tendency[target] = eq.rhs
        elif isinstance(eq.lhs, str):
            # A bare-variable LHS is a DEFINING equation (esm-spec §6.3.1's
            # observed / algebraic form); its right-hand side is what the chain
            # rule differentiates.
            definition[eq.lhs] = eq.rhs
    if not tendency and not definition:
        return
    time_invariant = frozenset(str(k) for k in (flat.parameters or {}))
    for i, eq in enumerate(flat.equations):
        if not _has_time_derivative(eq.rhs):
            continue
        # The quantity this equation DEFINES is not available to substitute into
        # its own right-hand side; seeding ``active`` with it is what makes
        # ``D(x)/dt ~ k*D(x, t)`` and ``y ~ D(y, t)`` terminate as unresolved
        # rather than expand forever.
        own = _derivative_target(eq.lhs) or _lifted_target(eq)
        if own is None and isinstance(eq.lhs, str):
            own = eq.lhs
        active: list[str] = [own] if own is not None else []
        # The resolved tendency replaces the `D` node INSIDE the referencing
        # contribution and keeps that contribution's origins.
        flat.equations[i] = _map_contributions(
            eq,
            lambda e, a=active: _substitute_time_derivatives(
                e, tendency, definition, time_invariant, a
            ),
        )


def _placeholder_targets(
    components: OrderedDict[str, _ComponentSystem], a: _ComponentSystem
) -> list[str]:
    """The states of ``a`` that ``_var`` stands for: its ODE states (esm-spec
    §6.3.1, §6.4), and the species that nothing determines, in document order. An
    equation of another component may be the one that differentiates a state, or
    that determines a species: as its left-hand side, or as an algebraic
    constraint that reads it."""
    differentiated: set[str | None] = set()
    determined: set[str | None] = set()
    for comp in components.values():
        for eq in comp.equations:
            name = _lhs_dependent_var(eq.lhs)
            if _derivative_node(eq.lhs) is not None:
                differentiated.add(name)
            elif name is not None:
                determined.add(name)
            elif not is_initial_condition(eq):
                determined |= _names_read(eq.lhs, eq.rhs)
    return [
        name
        for name, var in a.state_vars.items()
        if name in differentiated or (var.type == "species" and name not in determined)
    ]


def _names_read(*exprs: Expr) -> set[str]:
    """Every name in ``exprs``, the plain strings of a ``join`` included."""
    names: set[str] = set()
    for expr in exprs:
        for node in walk_once(expr):
            if isinstance(node, str):
                names.add(node)
            elif isinstance(node, ExprNode) and node.join:
                for clause in node.join:
                    if isinstance(clause, dict):
                        overlap = clause.get("overlap") or {}
                        names.update(n for pair in clause.get("on") or [] for n in pair)
                        for side in ("src_env", "tgt_env"):
                            names.update(overlap.get(side) or [])
    return names


def _placeholder_unknowns(b: _ComponentSystem, others: Iterable[str] = ()) -> list[str]:
    """The unknowns of the operator model ``b`` that depend on ``_var`` (esm-spec
    §6.4), in document order: an equation that defines one reads ``_var``, or
    reads another such unknown, of ``b`` or among ``others``.

    An implicit constraint defines the algebraic unknowns it holds. An
    initialization equation defines no unknown.
    """
    unknowns = [n for n in b.declaration_order if n in b.state_vars or n in b.observed]
    defined = {_lhs_dependent_var(eq.lhs) for eq in b.equations}
    algebraic = {n for n in unknowns if n not in defined}
    declared = set(unknowns)
    readers: dict[str, set[str]] = {}
    for eq in b.equations:
        if is_initial_condition(eq):
            continue
        names = _names_read(eq.lhs, eq.rhs)
        dep = _lhs_dependent_var(eq.lhs)
        targets = names & algebraic if dep is None else {dep} & declared
        if targets:
            for name in names:
                readers.setdefault(name, set()).update(targets)
    pending = [PLACEHOLDER_VAR, *others]
    found = set(pending)
    while pending:
        for target in readers.get(pending.pop(), ()):
            if target not in found:
                found.add(target)
                pending.append(target)
    return [n for n in unknowns if n in found]


def _instance_name(name: str, operator: str, state: str) -> str:
    """The instance for ``state`` of the unknown ``name`` of ``operator``: the
    state's flattened name is a scope directly under the operator's."""
    return f"{operator}.{state}{name[len(operator) :]}"


def _composed_pair(
    components: OrderedDict[str, _ComponentSystem], entry: CouplingEntry
) -> tuple[_ComponentSystem, _ComponentSystem] | None:
    """The components ``[A, B]`` an ``operator_compose`` entry names."""
    if not isinstance(entry, OperatorComposeCoupling) or len(entry.systems or []) < 2:
        return None
    a, b = (components.get(name) for name in entry.systems[:2])
    return None if a is None or b is None else (a, b)


class _OperatorModels:
    """The operator models of a document's ``operator_compose`` entries, and what
    esm-spec §6.4 says of them before any instance is made."""

    def __init__(
        self,
        esm_file: EsmFile,
        components: OrderedDict[str, _ComponentSystem],
        entries: Iterable[CouplingEntry],
    ) -> None:
        self.esm_file = esm_file
        self.components = components
        self.index_sets = {n: _index_set_json(s) for n, s in (esm_file.index_sets or {}).items()}
        #: The systems each operator model is composed onto.
        self.targets: dict[str, set[str]] = {}
        for entry in entries:
            if (pair := _composed_pair(components, entry)) is not None:
                self.targets.setdefault(pair[1].name, set()).add(pair[0].name)
        #: The declared shape of ``_var``, by the path of a model or subsystem.
        self.declared: dict[str, list[str]] = {}
        self.used: dict[str, set[str]] = {}
        #: Without a declaration, the most axes the equations give ``_var``.
        self.rank: dict[str, int] = {}
        for name in self.targets:
            declared = declared_axes(esm_file.models.get(name), name)
            self.declared.update(declared)
            b = components[name]
            self.rank[name] = 0 if declared else placeholder_rank(b.equations)
            tables = (b.state_vars, b.parameters, b.observed)
            self.used[name] = {
                axis for table in tables for var in table.values() for axis in var.shape or ()
            }.union(
                *declared.values(),
                loop_axes(
                    (side for eq in b.equations for side in (eq.lhs, eq.rhs)), self.index_sets
                ),
            )
        self.find_dependent()

    def peers(self, name: str) -> list[str]:
        """The other operator models composed onto a system ``name`` is composed onto."""
        return [
            other
            for other, targets in self.targets.items()
            if other != name and not targets.isdisjoint(self.targets[name])
        ]

    def find_dependent(self) -> None:
        """The unknowns that depend on ``_var``, by the operator model that has
        them. One of an operator model depends on ``_var`` too when it reads one
        of another model composed onto the same system."""
        found: dict[str, list[str]] = {}
        while True:
            now = {
                name: _placeholder_unknowns(
                    self.components[name],
                    [n for other in self.peers(name) for n in found.get(other, ())],
                )
                for name in self.targets
            }
            if now == found:
                break
            found = now
        self.dependent = {name: names for name, names in found.items() if names}
        #: The declared shape and the definition of each, as authored.
        self.shapes: dict[str, list[str] | None] = {}
        self.definitions: dict[str, Expr] = {}
        for name, names in found.items():
            b = self.components[name]
            for n in names:
                shape = (b.observed.get(n) or b.state_vars[n]).shape
                self.shapes[n] = None if shape is None else list(shape)
            self.definitions.update((eq.lhs, eq.rhs) for eq in b.equations if eq.lhs in names)
        #: Those that have one instance per state.
        self.repeated = {
            n for names in found.values() for n in names if not _is_single(self.components, n)
        }

    def joins(self, entry: VariableMapCoupling) -> bool:
        """Does ``entry`` feed a parameter of an operator model from an
        intermediate of another one composed onto the same system?"""
        names = {entry.from_var}
        if isinstance(entry.transform, (ExprNode, AppliedName)):
            names |= _names_read(entry.transform)
        target = (entry.to_var or "").split(".", 1)[0]
        if target not in self.targets or entry.to_var not in self.components[target].parameters:
            return False
        return any(not names.isdisjoint(self.dependent.get(o, ())) for o in self.peers(target))

    def frame(self, b: str, shape: list[str]) -> StateFrame | None:
        """How the equations of ``b`` are read for a state of ``shape``;
        ``None`` when they are read as authored."""
        if not shape:
            return None
        added = self._added(b, shape)
        if not added and all(p == shape for p in self._declared_in(b)):
            return None
        stored: dict[str, list[str]] = {PLACEHOLDER_VAR: shape}
        gained: dict[str, list[str]] = {}
        definitions: dict[str, Expr] = {}
        for operator in (b, *self.peers(b)):
            for name in self.dependent.get(operator, ()):
                gained[name] = self._added(operator, shape)
                if (own := self.shapes[name]) is not None:
                    stored[name] = [*own, *gained[name]]
                elif name in self.definitions:
                    definitions[name] = self.definitions[name]
        shapes: dict[str, list[str]] = {}
        for comp in self.components.values():
            for table in (comp.state_vars, comp.parameters, comp.observed):
                shapes.update(
                    (name, list(var.shape or ()))
                    for name, var in table.items()
                    if name not in gained and (var.shape is not None or table is not comp.observed)
                )
            definitions.update(
                (eq.lhs, eq.rhs)
                for eq in comp.equations
                if isinstance(eq.lhs, str)
                and eq.lhs in comp.observed
                and comp.observed[eq.lhs].shape is None
                and eq.lhs not in gained
            )
        if definitions:
            spans = inferred_shapes(
                {**shapes, **stored},
                [(name, _expression_json(rhs)) for name, rhs in definitions.items()],
                self.index_sets,
            )
            shapes.update((name, spans[name]) for name in definitions if name not in gained)
        for name, axes in gained.items():
            if name not in stored:
                spanned = spans[name] if name in definitions else []
                stored[name] = [*(axis for axis in spanned if axis not in axes), *axes]
        return StateFrame(
            added,
            stored,
            shapes,
            self.index_sets,
            {n: s.get("size") for n, s in self.index_sets.items()},
        )

    def _added(self, operator: str, shape: list[str]) -> list[str]:
        """The axes of a state of ``shape`` that ``operator`` does not use: none
        when it is written for more axes than it names."""
        added = [axis for axis in shape if axis not in self.used[operator]]
        return added if self.rank[operator] <= len(shape) - len(added) else []

    def _declared_in(self, operator: str) -> list[list[str]]:
        return [
            shape
            for path, shape in self.declared.items()
            if path == operator or path.startswith(f"{operator}.")
        ]

    def check_axes(self, operator: str, a: _ComponentSystem, state: str) -> list[str]:
        """Refuse a shaped ``state`` that lacks a declared index set. The declared
        ones of a scalar state are returned: its grid is known after the lift."""
        shape = a.state_vars[state].shape
        axes = list(dict.fromkeys(axis for p in self._declared_in(operator) for axis in p))
        if shape:
            for axis in axes:
                if axis not in shape:
                    raise PlaceholderAxisMissingError(operator, state, shape, axis)
            return []
        return axes


def _check_lifted_axes(flat: FlattenedSystem) -> None:
    """Refuse a scalar state that is lifted onto a grid without an index set its
    operator model declares for ``_var`` (esm-spec §6.4, "Axes of `_var`")."""
    renames = flat.metadata.merged_variable_renames
    for operator, authored, axes in flat.metadata.placeholder_scalar_states:
        state = renames.get(authored, authored)
        var = flat.state_variables.get(state)
        for axis in axes if var is not None and var.shape else ():
            if axis not in var.shape:
                raise PlaceholderAxisMissingError(operator, state, var.shape, axis)


def _index_set_json(index_set: Any) -> dict[str, Any]:
    from .serialize import _json_deepcopy

    return index_set if isinstance(index_set, dict) else _json_deepcopy(vars(index_set))


def _expression_json(expr: Expr) -> Any:
    from .serialize import _serialize_expression

    return _serialize_expression(expr)


def _is_single(components: OrderedDict[str, _ComponentSystem], name: str) -> bool:
    """Does the unknown ``name``, which depends on ``_var``, have no instances?
    Only an observed one has them (esm-spec §6.4, points 1 and 7)."""
    return name not in components[name.split(".", 1)[0]].observed


def _subsystem_keys(esm_file: EsmFile, name: str) -> Container[str]:
    component = esm_file.models.get(name) or esm_file.reaction_systems[name]
    return component.subsystems


def _instance_scope_test(
    esm_file: EsmFile, components: Container[str], operators: Container[str]
) -> Callable[[str], bool]:
    """Whether a name stands in an instance scope of an operator model: its path
    goes from the model on to the name of a component, which is no subsystem of
    the model (esm-spec §6.4, points 2 and 3)."""

    def test(name: str) -> bool:
        operator, _, rest = name.partition(".")
        head, dot, _ = rest.partition(".")
        return (
            bool(dot)
            and operator in operators
            and head in components
            and head not in _subsystem_keys(esm_file, operator)
        )

    return test


def _expand_operator_compose_placeholders(
    operators: _OperatorModels,
    metadata: FlattenMetadata,
    entry: OperatorComposeCoupling,
    expanded: set[str],
) -> dict[str, list[str]]:
    """Expand ``_var`` placeholders in B's equations against A's ODE states.

    Spec §4.7.1 placeholder expansion: an equation like ``D(_var, t) =
    -u·D(_var, wrt: x)`` in system B is cloned once per state in system A, with
    ``_var`` substituted for the actual (namespaced) variable name.

    An observed unknown of B that depends on ``_var`` is expanded with it, into
    one instance per state that stands where the authored one stood (esm-spec
    §6.4, "Intermediate equations"). Returns the instances by authored name.
    """
    pair = _composed_pair(operators.components, entry)
    if pair is None:
        return {}
    states = _placeholder_targets(operators.components, pair[0])
    if not states:
        return {}
    expanded.add(pair[1].name)
    return _expand_onto_states(operators, metadata, *pair, states)


def _expand_onto_states(
    operators: _OperatorModels,
    metadata: FlattenMetadata,
    a: _ComponentSystem,
    b: _ComponentSystem,
    states: list[str],
) -> dict[str, list[str]]:
    """:func:`_expand_operator_compose_placeholders` onto ``states`` of A. With
    none, B's equations on ``_var`` and its intermediates are removed."""
    esm_file = operators.esm_file
    # An earlier expansion may already have replaced the authored names.
    dependent = [
        n for n in operators.dependent.get(b.name, ()) if n in b.observed or n in b.state_vars
    ]

    repeated = {name for name in dependent if name in b.observed}
    if dependent:
        for head in dict.fromkeys(x.split(".", 1)[0] for x in states):
            _refuse_taken_scope_name(esm_file, b.name, head, dependent[0])
    single = [name for name in dependent if name not in repeated]
    if single and len(states) > 1:
        raise PlaceholderUnknownNotRepeatedError(
            f"[{PlaceholderUnknownNotRepeatedError.code}] operator_compose({a.name} + "
            f"{b.name}): {', '.join(single)} depends on `_var` and is not an observed "
            f"unknown, so it has no instance for each of the {len(states)} states of "
            f"{a.name!r} (esm-spec §6.4)."
        )

    made = {
        name: [_instance_name(name, b.name, x) for x in states]
        for name in dependent
        if name in repeated
    }
    # For each state, what stands for `_var` and for each repeated unknown, of B
    # and of the other operator models of its system.
    read = {
        name: other
        for other in operators.peers(b.name)
        for name in operators.dependent.get(other, ())
        if name in operators.repeated
    }
    bindings = [
        {
            PLACEHOLDER_VAR: x,
            **{name: _instance_name(name, other, x) for name, other in read.items()},
            **{name: names[k] for name, names in made.items()},
        }
        for k, x in enumerate(states)
    ]
    composes = any(has_var_placeholder(side) for eq in b.equations for side in (eq.lhs, eq.rhs))
    for x in states if composes else ():
        if axes := operators.check_axes(b.name, a, x):
            metadata.placeholder_scalar_states.append((b.name, x, axes))
    by_shape: dict[tuple[str, ...], StateFrame | None] = {}

    def frame_for(state: str) -> tuple[StateFrame | None, str]:
        if not composes:
            return None, ""
        shape = tuple(a.state_vars[state].shape or ())
        if shape not in by_shape:
            by_shape[shape] = operators.frame(b.name, list(shape))
        where = f"operator_compose({a.name} + {b.name}), the state {state!r} of shape {list(shape)}"
        return by_shape[shape], where

    frames = [frame_for(x) for x in states]

    new_equations: list[FlattenedEquation] = []
    for eq in b.equations:
        if (
            _lhs_dependent_var(eq.lhs) in repeated
            or has_var_placeholder(eq.lhs)
            or has_var_placeholder(eq.rhs)
            or (read and not read.keys().isdisjoint(_names_read(eq.lhs, eq.rhs)))
        ):
            for (frame, where), renames in zip(frames, bindings):
                clone = eq if frame is None else _lifted_for_state(operators, frame, eq, where)
                # Each clone keeps B's contributions, and so B's component as
                # their origin.
                new_equations.append(
                    _map_contributions(
                        clone,
                        lambda e, r=renames: rename_names(e, r),
                        lhs=rename_names(clone.lhs, renames),
                    )
                )
        else:
            new_equations.append(eq)
    b.equations = new_equations
    for name in single:
        for frame, where in frames:  # one, or none
            if frame is not None:
                b.state_vars[name] = _with_added_axes(name, b.state_vars[name], frame, where)
    if not made:
        return made

    def instances_of(name: str, var: FlattenedVariable) -> Iterator[tuple[str, FlattenedVariable]]:
        for instance, (frame, where), renames in zip(made[name], frames, bindings):
            declared = var if frame is None else _with_added_axes(name, var, frame, where)
            yield (
                instance,
                _map_bounds(
                    replace(declared, name=instance), lambda ref, r=renames: rename_names(ref, r)
                ),
            )

    def expanded(table: OrderedDict[str, FlattenedVariable]):
        return OrderedDict(
            chain.from_iterable(
                instances_of(name, var) if name in made else ((name, var),)
                for name, var in table.items()
            )
        )

    b.state_vars, b.observed = expanded(b.state_vars), expanded(b.observed)
    b.declaration_order = [n for name in b.declaration_order for n in made.get(name, (name,))]
    guesses: dict[str, Expr] = {}
    for name, value in b.guesses.items():
        if name in made:
            guesses.update(
                (instance, rename_names(value, renames))
                for instance, renames in zip(made[name], bindings)
            )
        else:
            guesses[name] = value
    b.guesses = guesses
    return made


def _lifted_for_state(
    operators: _OperatorModels, frame: StateFrame, eq: FlattenedEquation, where: str
) -> FlattenedEquation:
    """``eq`` of an operator model, read per cell of the state's added axes and
    with the names as authored (esm-spec §6.4, "Axes of `_var`")."""
    from .parse import _parse_expression

    path = eq.source_system or ""
    while path and path not in operators.declared:
        path = path.rpartition(".")[0]
    declared = operators.declared.get(path)
    lhs = _expression_json(eq.lhs)

    def lift(expr: Expr) -> tuple[Any, Any]:
        try:
            return frame.lift(lhs, _expression_json(expr), declared, where)
        except MountLiftError as why:
            raise PlaceholderLiftError(f"[{PlaceholderLiftError.code}] {why}") from why

    first, *rest = eq.contributions
    left, right = lift(first.expr)
    lifted_lhs = _parse_expression(left)
    contributions = [Contribution(_parse_expression(right), first.origins)]
    contributions.extend(Contribution(_parse_expression(lift(c.expr)[1]), c.origins) for c in rest)
    return _equation_from(eq, contributions, lhs=lifted_lhs)


def _with_added_axes(
    name: str, var: FlattenedVariable, frame: StateFrame, where: str
) -> FlattenedVariable:
    """The declaration of the unknown ``name`` with the frame's added axes."""
    if not frame.added:
        return var
    try:
        default = frame.lift_default(name, var.default, where)
    except MountLiftError as why:
        raise PlaceholderLiftError(f"[{PlaceholderLiftError.code}] {why}") from why
    return replace(var, shape=list(frame.stored[name]), default=default)


def _refuse_taken_scope_name(
    esm_file: EsmFile, operator: str, head: str, intermediate: str
) -> None:
    """Refuse the instance scopes ``operator.head.…`` when ``head`` is a
    subsystem of the operator model (esm-spec §6.4, point 3)."""
    if head in _subsystem_keys(esm_file, operator):
        raise PlaceholderScopeNameTakenError(
            f"[{PlaceholderScopeNameTakenError.code}] '{operator}.{head}' is a subsystem, and "
            f"also the start of the scope '{operator}.<state>' that holds the instances of "
            f"{intermediate!r}, which depends on `_var` (esm-spec §6.4). Rename the subsystem."
        )


def _refuse_translated_unknown(entry: OperatorComposeCoupling, dependent: Iterable[str]) -> None:
    """Refuse a ``translate`` endpoint that names an unknown that depends on
    ``_var``: instances are not matched, so it could have no effect (esm-spec
    §6.4, point 6)."""
    unknowns = set(dependent)
    for a_q, b_q, _factor in _translate_pairs(entry.systems, entry.translate):
        for endpoint in (a_q, b_q):
            if endpoint in unknowns:
                raise OperatorComposeUnresolvedTranslateError(
                    f"[{OperatorComposeUnresolvedTranslateError.code}] "
                    f"operator_compose({' + '.join(entry.systems[:2])}): the translate endpoint "
                    f"{endpoint!r} names an unknown that depends on `_var`, which takes no part "
                    "in the matching (esm-spec §6.4)."
                )


def _rename_instances(
    components: OrderedDict[str, _ComponentSystem], renames: dict[str, str]
) -> None:
    """Rename instances, or the authored names that stand for one, everywhere in
    the component tables."""
    if not renames:
        return
    _retarget_merged_names(components, renames)
    for comp in components.values():
        for table in ("state_vars", "observed"):
            setattr(
                comp,
                table,
                OrderedDict(
                    (new, var if new == name else replace(var, name=new))
                    for name, var in getattr(comp, table).items()
                    for new in (renames.get(name, name),)
                ),
            )
        comp.declaration_order = list(
            dict.fromkeys(renames.get(name, name) for name in comp.declaration_order)
        )
        comp.guesses = {
            renames.get(name, name): rename_names(value, renames)
            for name, value in comp.guesses.items()
        }


def _rename_instance_scopes(
    operators: _OperatorModels,
    instances: dict[str, list[str]],
    merged: Mapping[str, str],
) -> dict[str, str]:
    """Rename the instance scope of each state that ``merged`` renames, so that
    it always carries the state's surviving name (esm-spec §6.4, point 2).
    Returns the instances' renames.

    Two states merged into one have one scope. Their instances of an unknown are
    then the same definition, and the first stands for both.
    """
    esm_file, components = operators.esm_file, operators.components
    moved: dict[str, str] = {}
    if not merged:
        return moved
    # Another operator model may already read an instance that is not made yet.
    pending = {
        _instance_name(name, operator, state): _instance_name(name, operator, survivor)
        for name in operators.repeated - instances.keys()
        for operator in (name.split(".", 1)[0],)
        for state, survivor in merged.items()
    }
    _rename_instances(components, pending)
    for name, names in instances.items():
        operator, tail = name.split(".", 1)
        for instance in names:
            state = instance[len(operator) + 1 : -len(tail) - 1]
            if state in merged:
                _refuse_taken_scope_name(esm_file, operator, merged[state].split(".", 1)[0], name)
                moved[instance] = _instance_name(name, operator, merged[state])
        kept = [n for n in names if n not in moved]
        for instance in names:
            if instance not in moved:
                continue
            if moved[instance] in kept:
                b = components[operator]
                b.equations = [e for e in b.equations if _lhs_dependent_var(e.lhs) != instance]
            kept.append(moved[instance])
        instances[name] = list(dict.fromkeys(moved.get(n, n) for n in names))
    _rename_instances(components, moved)
    return moved


_SeveralInstances = dict[str, tuple[int, list[str]]]


def _several_instances(instances: Mapping[str, list[str]]) -> _SeveralInstances:
    """Keep declaration order for diagnostics without scanning every name per read."""
    return {name: (i, names) for i, (name, names) in enumerate(instances.items()) if len(names) > 1}


def _first_ambiguous(names: Iterable[str | None], several: _SeveralInstances) -> str | None:
    return min(
        (n for n in names if n is not None and n in several),
        key=lambda n: several[n][0],
        default=None,
    )


def _check_instance_references(
    esm_file: EsmFile,
    components: OrderedDict[str, _ComponentSystem],
    coupling_entries: list[CouplingEntry],
    applied: Container[int],
    instances: Mapping[str, list[str]],
    renames: Mapping[str, str],
    in_instance_scope: Callable[[str], bool],
) -> None:
    """Refuse a reference that gives the authored name of an intermediate with
    zero or several instances, or a name in an instance scope that is no instance
    (esm-spec §6.4, point 5), wherever it stands: an equation, a bound, a guess,
    a parameter's ``update`` or a coupling entry. Events are checked where they
    are namespaced (:func:`_namespace_events`). ``applied`` are the entries (by
    ``id``) that were read per state."""
    if not instances:
        return
    several = _several_instances(instances)
    known = set(chain.from_iterable(instances.values())) | renames.keys()

    def check(names: Iterable[str | None], where: str) -> None:
        if (name := _first_ambiguous(names, several)) is not None:
            raise PlaceholderInstanceAmbiguousError(name, several[name][1], where)
        for name in sorted(
            n for n in names if n and n not in known and (n in instances or in_instance_scope(n))
        ):
            raise _unresolved_instance(name, where)

    for comp in components.values():
        for eq in comp.equations:
            defined = _lhs_dependent_var(eq.lhs)
            where = f"the equation for {defined!r}" if defined else "a constraint"
            check(_names_read(eq.lhs, eq.rhs), f"{where} of {eq.source_system!r}")
        for table in (comp.state_vars, comp.observed, comp.parameters):
            for name, var in table.items():
                check({b for b in (var.lb, var.ub) if isinstance(b, str)}, f"a bound of {name!r}")
        for name, var in comp.parameters.items():
            for rule in var.update if isinstance(var.update, list) else [var.update]:
                if rule is not None:
                    where = f"the update of {name!r}"
                    check(_refuse_ambiguous_in_update(name, var, rule, several), where)
        for name, value in comp.guesses.items():
            check({name} | _names_read(value), f"the guess for {name!r}")
    for index, entry in enumerate(coupling_entries):
        where = f"coupling[{index}]"
        if id(entry) in applied:
            continue
        if isinstance(entry, VariableMapCoupling):
            names = {entry.from_var, entry.to_var}
            for side, endpoint in (("from", entry.from_var), ("to", entry.to_var)):
                if endpoint not in known and in_instance_scope(endpoint):
                    raise _unresolved_endpoint(entry, side, endpoint)
            if isinstance(entry.transform, (ExprNode, AppliedName)):
                names |= _names_read(entry.transform)
            check(names, where)
        elif isinstance(entry, CouplingCouple) and entry.connector:
            for ceq in entry.connector.equations or []:
                check({ceq.from_var, ceq.to_var} | _names_read(ceq.expression), where)

    # An instance has the authored declaration, and so its units.
    authored = {n: name for name, names in instances.items() for n in names}
    authored.update((n, authored[to]) for n, to in renames.items() if to in authored)
    _check_variable_map_units(
        esm_file, [_retarget_pending_entry(e, authored) for e in coupling_entries]
    )


def _unresolved_instance(name: str, where: str) -> UnresolvedScopedRefError:
    return UnresolvedScopedRefError(
        where,
        f"{name!r} names no instance of an operator model's intermediates (esm-spec §6.4)",
    )


def _in_component(path: str, name: str) -> bool:
    """Is the component at ``path`` the operator model that ``name`` belongs to,
    or one below it?"""
    return bool(path) and path.split(".", 1)[0] == name.split(".", 1)[0]


def _refuse_ambiguous_in_update(
    name: str, var: FlattenedVariable, rule: Any, several: _SeveralInstances
) -> set[str]:
    """:func:`_check_instance_references` for one ``update`` rule of the
    parameter ``name``. A rule of the operator model itself is refused as not
    repeated (esm-spec §6.4, point 7)."""
    owner = var.source_system or ""
    names = _names_read(rule.when, rule.expression)
    if rule.from_source is not None:
        source = rule.from_source
        names |= _names_read(source.unit_conversion) - {source.file_variable}
    if rule.handler is not None:
        # The handler's names stay as authored, local to the component.
        for read in rule.handler.read_vars or ():
            names |= {read, f"{owner}.{read}"}
    _refuse_reader(names, owner, f"the update of {name!r}", several)
    return names


def _event_names(event: Any, scope: Mapping[str, str]) -> set[str]:
    """The flattened names an event reads or sets, by its component's ``scope``."""
    names = _names_read(*(getattr(event, "conditions", None) or ()))
    trigger = getattr(event, "trigger", None)
    if getattr(trigger, "type", None) == "condition":
        names |= _names_read(trigger.value)
    for affect in (*event.affects, *(getattr(event, "affect_neg", None) or ())):
        if isinstance(affect, AffectEquation):
            names |= {affect.lhs} | _names_read(affect.rhs)
    return {scope.get(n, n) for n in names}


def _refuse_reader(names: set[str], path: str, reader: str, several: _SeveralInstances) -> None:
    """Refuse ``reader``, of the component at ``path``, when ``names`` holds the
    authored name of an intermediate with several instances."""
    if (name := _first_ambiguous(names, several)) is not None:
        _, instances = several[name]
        if not _in_component(path, name):
            raise PlaceholderInstanceAmbiguousError(name, instances, reader)
        raise PlaceholderUnknownNotRepeatedError(
            f"[{PlaceholderUnknownNotRepeatedError.code}] {reader} of {path!r} reads or sets "
            f"{name!r}, which has one instance per matched state, and the operator model's "
            f"events and update handlers are not repeated (esm-spec §6.4). Name one instance: "
            f"{', '.join(instances)}."
        )


# ============================================================================
# Pointwise spatial lift (esm-spec §10.5)
# ============================================================================
#
# Reaction ODE-gen and coupling both run at the AST level and IN THAT ORDER
# (reactions -> generic ``D(sp)=Σ terms``; then ``operator_compose`` merges each
# species' reaction ODE with the spatial operator's advection makearray). What
# operator_compose does NOT do is array-ify the result: the merged
# ``D(sp) = <reaction> + <-u·makearray(D(sp, wrt: x))>`` still has a SCALAR ``sp``
# while its advection makearray indexes ``sp`` per grid cell. This pass performs
# the ``lifting:"pointwise"`` promotion — wrapping each merged state ODE in an
# ``faq`` over the grid, indexing the bare reaction species per cell and
# each operator makearray per cell, and recording the species' concrete grid
# shape. The reaction network then runs pointwise on the grid through the
# existing NumPy faq evaluator. Julia counterpart: flatten.jl
# ``_apply_pointwise_lift!``.


def _collect_makearrays(expr: Expr, acc: list[ExprNode]) -> list[ExprNode]:
    """Collect every ``makearray`` node reachable from ``expr`` (pre-order), a
    node object that occurs again once."""
    acc.extend(
        node for node in walk_once(expr) if isinstance(node, ExprNode) and node.op == "makearray"
    )
    return acc


def _makearray_extents(ma: ExprNode) -> list[int]:
    """Per-dimension grid extent of a lowered operator makearray (esm-spec
    §4.3.2: ``1 … max stop`` over the non-empty regions)."""
    return makearray_extents(ma.regions or [])


def _lift_axis_names(
    mas: list[ExprNode],
    loops: list[str],
    extents: list[int],
    var_shapes: dict[str, list[str]],
    index_sets: dict[str, Any],
) -> list[str | None]:
    """The index set each lift dimension is NAMED by, or ``None`` per dimension.

    Every operand an operator makearray gathers at the lift's own loops names an
    index set at each position it declares a shape for: ``index(u, i, j)`` with
    ``u`` on ``[x, y]`` says loop ``i`` runs over ``x``. A name counts only when
    the registry declares it with the dimension's extent as its size, which
    rejects a staggered face array (``[x_nodes, y]``, one longer) gathered at
    the same loops. A dimension with no such name, or with two different ones,
    is ``None``. A loop symbol repeated across dimensions (a diagonal gather)
    names nothing. esm-libraries-spec §4.7.5, "Pointwise lift: index sets".
    """
    rank = len(loops)
    evidence: list[set[str]] = [set() for _ in range(rank)]
    dim_of: dict[str, int | None] = {}
    for d, loop in enumerate(loops):
        dim_of[loop] = None if loop in dim_of else d
    for ma in mas:
        for e in walk_once(ma):
            if not (
                isinstance(e, ExprNode)
                and e.op == "index"
                and e.args
                and isinstance(e.args[0], str)
            ):
                continue
            shape = var_shapes.get(e.args[0])
            if shape is None or len(shape) != len(e.args) - 1:
                continue
            for p, axis in enumerate(shape):
                loop = index_arg_loop(e.args[p + 1])
                d = dim_of.get(loop) if loop is not None else None
                if d is None:
                    continue
                entry = index_sets.get(axis)
                size = entry.get("size") if isinstance(entry, dict) else None
                if isinstance(size, int) and size == extents[d]:
                    evidence[d].add(axis)
    return [next(iter(names)) if len(names) == 1 else None for names in evidence]


def _lift_index_sets(
    mas: list[ExprNode],
    loops: list[str],
    extents: list[int],
    var_shapes: dict[str, list[str]],
    declared: dict[str, Any],
    declared_by_size: dict[int, list[str]],
    index_sets: dict[str, Any],
    species: str,
) -> list[str]:
    """The index set of every lift dimension (esm-libraries-spec §4.7.5,
    "Pointwise lift: index sets"), registering a synthetic one where needed.

    Dimension ``d`` (1-based in the name) is, in order: the index set its
    gathered operands name (:func:`_lift_axis_names`); else the only index set
    the document declares (``declared``, grouped by size in
    ``declared_by_size``) whose ``size`` is the extent; else
    ``_liftdim<d>_<extent>``, added to ``index_sets`` as an interval of that
    size if it is not there yet.
    """
    named = _lift_axis_names(mas, loops, extents, var_shapes, declared)
    axes: list[str] = []
    for d, extent in enumerate(extents):
        if named[d] is not None:
            axes.append(named[d])
            continue
        candidates = declared_by_size.get(extent, [])
        if len(candidates) == 1:
            axes.append(candidates[0])
            continue
        synthetic = f"_liftdim{d + 1}_{extent}"
        entry = index_sets.get(synthetic)
        if entry is None:
            index_sets[synthetic] = {"kind": "interval", "size": extent}
        elif not (isinstance(entry, dict) and entry.get("size") == extent):
            raise DimensionPromotionError(
                f"pointwise lift: species {species!r} needs the index set "
                f"{synthetic!r} of size {extent} for grid dimension {d + 1}, but "
                f"the document declares {synthetic!r} with a different size"
            )
        axes.append(synthetic)
    return axes


#: The ops that restructure a WHOLE array (esm-spec §4.3.5). Inside a lifted
#: right-hand side there is no per-cell reading of their operands, so an array
#: operand beneath one is refused rather than gathered per cell.
_LIFT_WHOLE_ARRAY_OPS: frozenset[str] = frozenset({"reshape", "transpose", "concat"})


@dataclass(frozen=True)
class _LiftGrid:
    """The grid a lifted equation is rewritten over: its loop variables, the
    index set each loop runs over (positionally parallel to ``loops``), and the
    species being lifted (for diagnostics)."""

    loops: list[str]
    axes: list[str]
    species: str


def _lift_is_elementwise(node: ExprNode) -> bool:
    """Whether ``node`` combines its operands cell-wise (esm-spec §4.3.4): a
    scalar operator, or a ``broadcast`` whose ``fn`` (default ``+``) is one.
    Rust counterpart: ``op_registry::is_elementwise_node``."""
    if node.op == "broadcast":
        return (node.fn or "+") in op_registry.scalar_fn_names()
    return node.op in ELEMENTWISE_OPS


def _lift_rhs_to_cell(
    expr: Expr,
    arrayvars: set[str],
    var_shapes: dict[str, list[str]],
    grid: _LiftGrid,
    elementwise: bool = True,
    applied: bool = False,
) -> Expr:
    """Rewrite a scalar (merged reaction + operator) RHS into its per-cell form
    over the lift grid. Each spatial-operator ``makearray`` becomes
    ``index(makearray, loops…)`` (its region values already index per cell). An
    array-valued ``faq`` over named index sets, written out or the value of a
    definition, is read at the cell like a variable over them. Any other ``faq``
    and an ``index`` carry their own indexing and are left untouched, except in
    the expansion of a definition (``applied``): there the body and filter of a
    reduction and the subscripts of an ``index`` are read per cell too (esm-spec
    §9.6.11).

    A bare reference to a lifted species becomes ``index(species, loops…)``. A
    bare reference to a variable with a declared shape is gathered per cell by
    index-set NAME (esm-spec §4.3.4), never by position
    (:func:`_lift_gather_shaped`): each of its axes is read at the loop that
    runs over that index set, so a ``[lev]`` profile in a ``[lon, lat, lev]``
    lift is ``index(p, k)`` and a ``[lev, lat, lon]`` field is
    ``index(m, k, j, i)``.

    Where the variable sits decides what happens when it shares NO index set
    with the grid. Under an elementwise operator it must be read per cell, so
    that is an error. As an argument of any other op (an open-tier lookup op,
    say, whose table is a shaped parameter) it is consumed whole under that
    op's contract and stays bare. The whole-array shape ops (``reshape``,
    ``transpose``, ``concat``) have no per-cell reading at all, so any array
    operand beneath one is an error."""
    memo: dict[tuple[int, frozenset[str], bool, bool], Expr] = {}

    def lift(expr: Expr, arrayvars: frozenset[str], elementwise: bool, applied: bool) -> Expr:
        if isinstance(expr, ExprNode):
            key = (id(expr), arrayvars, elementwise, applied)
            if key not in memo:
                memo[key] = lift_node(expr, arrayvars, elementwise, applied)
            return memo[key]
        if not isinstance(expr, str) or expr not in arrayvars:
            return expr
        shape = var_shapes.get(expr)
        if shape is None:
            return ExprNode(op="index", args=[expr, *grid.loops])
        return _lift_gather_shaped(expr, shape, grid, elementwise)

    def lift_node(
        expr: ExprNode, arrayvars: frozenset[str], elementwise: bool, applied: bool
    ) -> Expr:
        if expr.op == "makearray":
            # Tag the makearray with its loop symbols so the evaluator binds each
            # region's own arange when materializing the field (esm-spec §10.5);
            # otherwise a per-cell gather would read the stencil out of bounds.
            ma = replace(expr, output_idx=list(grid.loops))
            return ExprNode(op="index", args=[ma, *grid.loops])
        applied = applied or expr.template_origin is not None

        def read(a: Expr, names: frozenset[str] = arrayvars) -> Expr:
            return lift(a, names, True, applied)

        if expr.op == "faq":
            produced = faq_axes(expr)
            if produced and elementwise:
                return _lift_gather_shaped(expr, produced, grid, elementwise)
            if not (applied and is_reduction(expr)):
                return expr
            free = arrayvars - set(expr.ranges or {})
            return replace(expr, expr=read(expr.expr, free), filter=read(expr.filter, free))
        if expr.op == "index":
            if not applied:
                return expr
            return replace(expr, args=[expr.args[0], *(read(a) for a in expr.args[1:])])
        if expr.op in _LIFT_WHOLE_ARRAY_OPS:
            name = next((n for n in walk_once(expr) if isinstance(n, str) and n in arrayvars), None)
            if name is not None:
                raise DimensionPromotionError(
                    f"pointwise lift: {name!r} is an operand of {expr.op!r} in the "
                    f"right-hand side of species {grid.species!r}; {expr.op!r} "
                    f"consumes a whole array, so it has no per-cell reading on the "
                    f"lifted grid"
                )
            return expr
        inner = _lift_is_elementwise(expr)
        return replace(expr, args=[lift(a, arrayvars, inner, applied) for a in expr.args])

    return lift(expr, frozenset(arrayvars), elementwise, applied)


def _lift_gather_shaped(name: Expr, shape: list[str], grid: _LiftGrid, elementwise: bool) -> Expr:
    """Gather the array ``name``, a shaped variable or a ``faq``, at the current
    cell of the lift grid, by index-set name (esm-spec §4.3.4).

    Each declared axis is read at the loop whose index set it names, so a
    SUBSET of the grid's index sets replicates along the others and a permuted
    shape transposes. A shape identical to the grid's is the positional gather.

    Refused, because no per-cell read would be right:

    * an axis the grid is not shaped over, alongside axes it is (a staggered
      ``[lon, lat, lev_edge]`` field), or in elementwise position at all;
    * a shape that repeats an index set, or a grid that does, where the
      variable's shape is not the grid's own: there is then no single loop for
      the repeated name.

    A variable sharing no index set with the grid, outside elementwise position,
    stays bare: it is a whole-array argument of the enclosing op.
    """
    if list(shape) == list(grid.axes):
        return ExprNode(op="index", args=[name, *grid.loops])
    foreign = [a for a in shape if a not in grid.axes]
    if len(foreign) == len(shape) and not elementwise:
        return name

    def mismatch(why: str) -> DimensionPromotionError:
        return DimensionPromotionError(
            f"pointwise lift: {str(name)!r} (shape {list(shape)!r}) cannot be read per "
            f"cell on the grid {list(grid.axes)!r} that species {grid.species!r} is "
            f"lifted to: {why} (esm-spec §4.3.4)"
        )

    if foreign:
        raise mismatch(f"the grid is not shaped over index set {foreign[0]!r}")
    args: list[Expr] = [name]
    for d, axis in enumerate(shape):
        if axis in shape[:d]:
            raise mismatch(f"index set {axis!r} appears twice in its shape")
        positions = [p for p, a in enumerate(grid.axes) if a == axis]
        if len(positions) > 1:
            raise mismatch(f"the grid runs over index set {axis!r} on more than one axis")
        args.append(grid.loops[positions[0]])
    return ExprNode(op="index", args=args)


def _d_target(lhs: Expr) -> str | None:
    """The state a ``D(x, t)`` left-hand side differentiates, else ``None``."""
    if isinstance(lhs, ExprNode) and lhs.op == "D" and lhs.args and isinstance(lhs.args[0], str):
        return lhs.args[0]
    return None


def _top_component(name: str) -> str:
    """The top-level component a flattened name belongs to: its first segment."""
    return name.split(".", 1)[0]


def _is_scalar_shape(shape: Any) -> bool:
    """A state with no ``shape``, or ``shape: []``, is scalar (esm-spec §6.3)."""
    return not shape


#: A value-axes result: the ordered index sets an expression's value spans
#: (empty: a scalar), or ``None`` when the lift's shape inference cannot decide.
_Axes = list[str] | None


class _LiftShapes:
    """The lift's shape inference (esm-libraries-spec §4.7.5, "Pointwise lift:
    which states are lifted"): the index sets an expression's value spans,
    under esm-spec §4.3.4.

    Memoized over definitions, so the answer does not depend on the order the
    equations are visited in; a definition cycle is undecided. ``masked`` names
    read as scalars: the sources of the non-pointwise ``variable_map`` edges
    into the component being decided.
    """

    def __init__(
        self,
        variables: dict[str, Any],
        defs: dict[str, Expr],
        lifted: dict[str, list[str]],
        masked: frozenset[str] = frozenset(),
    ) -> None:
        self.variables = variables
        self.defs = defs
        self.lifted = lifted
        self.masked = masked
        self.memo: dict[str, _Axes] = {}

    def name_axes(self, name: str) -> _Axes:
        if name == "t" or name in self.masked:
            return []
        if name in self.lifted:
            return list(self.lifted[name])
        if name in self.memo:
            return self.memo[name]
        var = self.variables.get(name)
        if var is None:
            return None
        shape = getattr(var, "shape", None)
        if shape is not None:
            return list(shape)
        body = self.defs.get(name)
        if body is None:
            return []
        self.memo[name] = None
        out = self.expr_axes(body)
        self.memo[name] = out
        return out

    def expr_axes(self, expr: Expr) -> _Axes:
        if isinstance(expr, bool) or isinstance(expr, (int, float)):
            return []
        if isinstance(expr, str):
            return self.name_axes(expr)
        if not isinstance(expr, ExprNode):
            return None
        op = expr.op
        if op == "index":
            for sub in expr.args[1:]:
                if self.expr_axes(sub) != []:
                    return None
            return []
        if op == "faq":
            if not expr.output_idx:
                return []
            axes: list[str] = []
            for sym in expr.output_idx:
                spec = (expr.ranges or {}).get(sym) if isinstance(sym, str) else None
                if not (isinstance(spec, dict) and isinstance(spec.get("from"), str)):
                    return None
                axes.append(spec["from"])
            return axes
        if op == "D" and expr.wrt in (None, "t") and len(expr.args) == 1:
            return self.expr_axes(expr.args[0])
        if not _lift_is_elementwise(expr):
            return None
        out: list[str] = []
        for a in expr.args:
            axes = self.expr_axes(a)
            if axes is None:
                return None
            out.extend(x for x in axes if x not in out)
        return out


@dataclass
class _LiftPlan:
    """How one lifted state's equation is rewritten: the index set of each grid
    dimension, their sizes, and, for a state reached by an operator
    ``makearray``, the loop symbols read off it (``None``: fresh loops)."""

    axes: list[str]
    extents: list[int]
    loops: list[str] | None = None


def _apply_pointwise_lift(flat: FlattenedSystem, coupling: list[CouplingEntry]) -> None:
    """Pointwise spatial lift (esm-spec §10.5; esm-libraries-spec §4.7.5,
    "Pointwise lift: which states are lifted").

    A scalar state is a lift candidate when its merged equation carries an
    operator ``makearray`` (the operator route) or its right-hand side is an
    array under the lift's shape inference (:class:`_LiftShapes`). A candidate
    lifts its whole top-level component: every scalar state of that model or
    reaction system goes onto the same grid. Lifting can make further
    right-hand sides arrays, so the search repeats until no new component is
    lifted. Each lifted equation is rewritten into a ``faq`` over the grid, its
    array operands read per cell.

    A component two candidates put on different grids is refused with
    :class:`DimensionPromotionError`. Coupling entries with an explicit
    ``lifting`` other than ``"pointwise"`` do not trigger the lift: an
    ``operator_compose`` one takes its components out of the operator route,
    and a ``variable_map`` one reads its source as a scalar when deciding the
    target's component.
    """

    def _non_pointwise(c: Any) -> bool:
        lifting = getattr(c, "lifting", None)
        return lifting is not None and lifting != "pointwise"

    no_operator_route: set[str] = set()
    masks: dict[str, set[str]] = {}
    for c in coupling:
        if not _non_pointwise(c):
            continue
        if isinstance(c, OperatorComposeCoupling):
            no_operator_route.update(_top_component(s) for s in c.systems)
        elif isinstance(c, VariableMapCoupling) and c.to_var and c.from_var:
            masks.setdefault(_top_component(c.to_var), set()).add(c.from_var)

    def _is_lift_state(name: str) -> bool:
        var = flat.state_variables.get(name)
        return var is not None and _is_scalar_shape(getattr(var, "shape", None))

    defs: dict[str, Expr] = {}
    for eq in flat.equations:
        if isinstance(eq.lhs, str):
            defs.setdefault(eq.lhs, eq.rhs)
    states = [
        n
        for n in flat.state_variables
        if n not in defs and n not in flat.observed_variables and _is_lift_state(n)
    ]
    variables: dict[str, Any] = {
        **flat.parameters,
        **flat.observed_variables,
        **flat.state_variables,
    }
    tendencies: list[tuple[str, FlattenedEquation]] = [
        (t, eq)
        for eq in flat.equations
        if (t := _d_target(eq.lhs)) is not None and _is_lift_state(t)
    ]

    # Every declared shape: it names the operator route's index sets
    # (_lift_axis_names) and gathers an operand per cell by index-set name.
    var_shapes: dict[str, list[str]] = {}
    for table in (flat.parameters, flat.observed_variables, flat.state_variables):
        for name, var in table.items():
            if getattr(var, "shape", None):
                var_shapes.setdefault(name, list(var.shape))

    # The registry as the document declares it, before the lift adds any
    # `_liftdim<d>_<extent>` set: only a declared set is matched by size.
    declared = dict(flat.index_sets)
    declared_by_size: dict[int, list[str]] = {}
    for name, entry in declared.items():
        size = entry.get("size") if isinstance(entry, dict) else None
        if isinstance(size, int):
            declared_by_size.setdefault(size, []).append(name)

    # The operator route: a scalar state whose merged equation carries an
    # operator makearray. Its grid is read off the makearray.
    operator_route: set[str] = {
        t
        for t, eq in tendencies
        if _top_component(t) not in no_operator_route and _collect_makearrays(eq.rhs, [])
    }
    plans: dict[str, _LiftPlan] = {}
    for target, eq in tendencies:
        if target not in operator_route or target in plans:
            continue
        mas = _collect_makearrays(eq.rhs, [])
        if not mas[0].regions:
            continue
        loops = lift_loops(eq.rhs, operator_route)
        if loops is None:
            raise DimensionPromotionError(
                f"pointwise lift: could not determine the spatial loop variables "
                f"for species {target!r} from its operator makearray"
            )
        extents = _makearray_extents(mas[0])
        axes = _lift_index_sets(
            mas, loops, extents, var_shapes, declared, declared_by_size, flat.index_sets, target
        )
        plans[target] = _LiftPlan(axes=axes, extents=list(extents), loops=list(loops))

    def _size(axis: str, state: str) -> int:
        entry = flat.index_sets.get(axis)
        size = entry.get("size") if isinstance(entry, dict) else None
        if not isinstance(size, int):
            raise DimensionPromotionError(
                f"pointwise lift: state {state!r} would be lifted onto index set "
                f"{axis!r}, which has no declared size"
            )
        return size

    def _two_grids(comp: str, first: str, grid: list[str], other: str, axes: list[str]) -> None:
        raise DimensionPromotionError(
            f"pointwise lift: component {comp!r} would be lifted onto two "
            f"grids: state {first!r} onto {grid!r} and state {other!r} onto "
            f"{axes!r}"
        )

    # Operator-route plans, as opposed to the component grid a later pass gives.
    operator_plans: set[str] = set(plans)

    def _candidates(
        lifted_axes: dict[str, list[str]], comps: set[str] | None
    ) -> dict[str, list[tuple[str, list[str]]]]:
        """Every candidate of every component in ``comps`` (``None``: of every
        component not yet lifted), each read with the component's own states
        scalar and every other lifted state at its lift index sets."""
        inference: dict[str, _LiftShapes] = {}
        found: dict[str, list[tuple[str, list[str]]]] = {}
        for target, eq in tendencies:
            comp = _top_component(target)
            if comp in lifted_components if comps is None else comp not in comps:
                continue
            if target in operator_plans:
                found.setdefault(comp, []).append((target, plans[target].axes))
                continue
            if comp not in inference:
                others = {s: a for s, a in lifted_axes.items() if _top_component(s) != comp}
                inference[comp] = _LiftShapes(
                    variables, defs, others, frozenset(masks.get(comp, ()))
                )
            axes = inference[comp].expr_axes(eq.rhs)
            if axes:
                found.setdefault(comp, []).append((target, axes))
        return found

    # Whole-component lift, to a fixpoint.
    lifted_axes: dict[str, list[str]] = {}
    lifted_components: set[str] = set()
    # The candidate that gave each lifted component its grid.
    grids: dict[str, tuple[str, list[str]]] = {}
    while True:
        found = _candidates(lifted_axes, None)
        if not found:
            break
        for comp, candidates in found.items():
            first, grid = candidates[0]
            for other, axes in candidates[1:]:
                if set(axes) != set(grid):
                    _two_grids(comp, first, grid, other, axes)
            if len(set(grid)) != len(grid):
                raise DimensionPromotionError(
                    f"pointwise lift: state {first!r} would be lifted onto {grid!r}, "
                    f"which names one index set twice"
                )
            for state in states:
                if _top_component(state) != comp:
                    continue
                if state not in plans:
                    plans[state] = _LiftPlan(
                        axes=list(grid), extents=[_size(a, state) for a in grid]
                    )
                lifted_axes[state] = plans[state].axes
            lifted_components.add(comp)
            grids[comp] = (first, grid)
    if not lifted_axes:
        return

    # A state can become a candidate only after its component was lifted, when
    # a later pass lifts a component it reads. Search the lifted components'
    # candidates once more with every lift final, so the answer does not depend
    # on which pass lifted what.
    for comp, candidates in _candidates(lifted_axes, lifted_components).items():
        first, grid = grids[comp]
        for other, axes in candidates:
            if set(axes) != set(grid):
                _two_grids(comp, first, grid, other, axes)

    # The lifted states live on the lift's index sets: each `shape` names them
    # and `lifted_shapes` records their sizes (esm-libraries-spec §4.7.5).
    for state in states:
        if state in lifted_axes:
            flat.lifted_shapes[state] = tuple(plans[state].extents)
            flat.state_variables[state] = replace(
                flat.state_variables[state], shape=list(plans[state].axes)
            )

    # Operands read per cell: every array on the lifted system — the lifted
    # states, every declared shape, and every unshaped observed whose
    # definition is an array under the lift's shape inference.
    read_shapes = dict(var_shapes)
    read_shapes.update(lifted_axes)
    final = _LiftShapes(variables, defs, lifted_axes)
    for name in defs:
        if name not in read_shapes and name in variables:
            axes = final.name_axes(name)
            if axes:
                read_shapes[name] = axes
    arrayvars: set[str] = set(read_shapes)

    new_equations: list[FlattenedEquation] = []
    for eq in flat.equations:
        target = _d_target(eq.lhs)
        if target is None or target not in lifted_axes:
            new_equations.append(eq)
            continue
        plan = plans[target]
        loops = plan.loops
        if loops is None:
            loops = fresh_loops([eq.lhs, eq.rhs], len(plan.axes))
        rank = len(plan.axes)
        ranges: dict[str, Any] = {loops[d]: {"from": plan.axes[d]} for d in range(rank)}
        output_idx: list[Any] = list(loops)
        idx_species = ExprNode(op="index", args=[target, *loops])
        new_lhs = ExprNode(
            op="faq",
            output_idx=output_idx,
            ranges=ranges,
            expr=ExprNode(op="D", args=[idx_species], wrt="t"),
        )
        # Per-cell indexing applies inside each contribution; the `faq` wrapper
        # goes around their sum (esm-libraries-spec §4.7.5 provenance table).
        grid = _LiftGrid(loops=list(loops), axes=list(plan.axes), species=target)
        contributions = [
            Contribution(_lift_rhs_to_cell(c.expr, arrayvars, read_shapes, grid), c.origins)
            for c in eq.contributions
        ]
        new_rhs = ExprNode(
            op="faq",
            output_idx=output_idx,
            ranges=ranges,
            expr=_fold_contributions(contributions),
        )
        new_equations.append(
            FlattenedEquation(
                lhs=new_lhs,
                rhs=new_rhs,
                source_system=eq.source_system,
                contributions=contributions,
                lifted=True,
            )
        )

    flat.equations = new_equations


# ============================================================================
# Array-op variable shape inference
# ============================================================================


def _eval_index_expr(expr: Expr, index_vals: dict[str, int]) -> int | None:
    """Evaluate a small integer expression used as an array index.

    Supports literals, index symbols (bound via ``index_vals``), and the
    minimal set of arithmetic ops (+, -, *) on integers. Returns ``None`` if
    the expression is not a resolvable integer (e.g. contains a non-bound
    variable) — in that case the caller should skip this index for shape
    inference.
    """
    if isinstance(expr, (int, float)):
        if isinstance(expr, bool):
            return None
        try:
            return int(expr)
        except Exception:
            return None
    if isinstance(expr, str):
        if expr in index_vals:
            return index_vals[expr]
        return None
    if isinstance(expr, ExprNode):
        if expr.op == "+" and expr.args:
            acc = 0
            for a in expr.args:
                v = _eval_index_expr(a, index_vals)
                if v is None:
                    return None
                acc += v
            return acc
        if expr.op == "-" and expr.args:
            if len(expr.args) == 1:
                v = _eval_index_expr(expr.args[0], index_vals)
                return None if v is None else -v
            acc = _eval_index_expr(expr.args[0], index_vals)
            if acc is None:
                return None
            for a in expr.args[1:]:
                v = _eval_index_expr(a, index_vals)
                if v is None:
                    return None
                acc -= v
            return acc
        if expr.op == "*" and expr.args:
            acc = 1
            for a in expr.args:
                v = _eval_index_expr(a, index_vals)
                if v is None:
                    return None
                acc *= v
            return acc
    return None


def _interval_index_expr(expr: Expr, bounds: dict[str, tuple[int, int]]) -> tuple[int, int] | None:
    """Interval twin of :func:`_eval_index_expr`: evaluate a subscript over
    ``{symbol: (min, max)}`` bounds, returning the inclusive ``(lo, hi)`` hull.

    Exact (not merely an enclosure) whenever each bound symbol occurs at most
    once in ``expr``: the supported ops (+, -, *) make such an expression
    multilinear in independent variables, so its extrema over the box sit at
    per-symbol min/max corners — precisely what interval arithmetic computes.
    Callers must reject repeated-symbol subscripts (see
    :func:`_repeats_bound_symbol`) before trusting the hull. Returns ``None``
    exactly where the pointwise evaluator does (unbound symbol, unsupported
    op, bool/non-integer literal) so skip semantics match."""
    if isinstance(expr, (int, float)):
        if isinstance(expr, bool):
            return None
        try:
            v = int(expr)
        except Exception:
            return None
        return (v, v)
    if isinstance(expr, str):
        return bounds.get(expr)
    if isinstance(expr, ExprNode):
        if expr.op == "+" and expr.args:
            lo, hi = 0, 0
            for a in expr.args:
                iv = _interval_index_expr(a, bounds)
                if iv is None:
                    return None
                lo, hi = lo + iv[0], hi + iv[1]
            return (lo, hi)
        if expr.op == "-" and expr.args:
            if len(expr.args) == 1:
                iv = _interval_index_expr(expr.args[0], bounds)
                return None if iv is None else (-iv[1], -iv[0])
            acc = _interval_index_expr(expr.args[0], bounds)
            if acc is None:
                return None
            lo, hi = acc
            for a in expr.args[1:]:
                iv = _interval_index_expr(a, bounds)
                if iv is None:
                    return None
                lo, hi = lo - iv[1], hi - iv[0]
            return (lo, hi)
        if expr.op == "*" and expr.args:
            lo, hi = 1, 1
            for a in expr.args:
                iv = _interval_index_expr(a, bounds)
                if iv is None:
                    return None
                cands = (lo * iv[0], lo * iv[1], hi * iv[0], hi * iv[1])
                lo, hi = min(cands), max(cands)
            return (lo, hi)
    return None


def _repeats_bound_symbol(expr: Expr, bounds: dict[str, tuple[int, int]]) -> bool:
    """True if any interval-bound symbol occurs more than once in ``expr`` —
    the one case where the interval hull over-covers the true extremum
    (``i - i`` is pointwise 0 but hulls to ``[lo-hi, hi-lo]``)."""
    seen: set[str] = set()
    for node in walk(expr, all_occurrences=True):
        if isinstance(node, str) and node in bounds:
            if node in seen:
                return True
            seen.add(node)
    return False


def _collect_index_uses_interval(
    expr: Expr,
    state_vars: set[str],
    out: dict[str, list[list[int]]],
    bounds: dict[str, tuple[int, int]],
    seen: set[int] | None = None,
) -> bool:
    """Interval-mode twin of :func:`_collect_index_uses`.

    Instead of enumerating an aggregate's Cartesian index box (the pointwise
    walk is O(box × body) in pure Python — ~230 s per duo momentum case),
    bind each index symbol to its ``(min, max)`` hull and record ONE tuple of
    per-dimension interval maxima per state-variable index site. The shape
    consumer (:func:`infer_variable_shapes`) only reads per-dimension maxima
    and tuple arity, so this is exactly equivalent to the enumeration
    wherever the hull is exact.

    Returns ``True`` when every index site under ``expr`` was recorded (or
    skipped) exactly as the enumerating walk would; ``False`` means some
    subscript repeats a bound symbol, where the hull over-covers — the caller
    must fall back to pointwise enumeration of its box. Tuples recorded
    before a ``False`` are themselves exact, so no rollback is needed.

    ``seen`` holds the nodes already recorded under these ``bounds``: a second
    occurrence would add the tuples they gave again."""
    if _is_number(expr) or isinstance(expr, str) or expr is None:
        return True
    if not isinstance(expr, ExprNode):
        return True
    seen = set() if seen is None else seen
    if id(expr) in seen:
        return True
    seen.add(id(expr))
    if expr.op == "index" and expr.args:
        head = expr.args[0]
        if isinstance(head, str) and head in state_vars:
            tup: list[int] = []
            ok = True
            for idx_expr in expr.args[1:]:
                if _repeats_bound_symbol(idx_expr, bounds):
                    return False
                iv = _interval_index_expr(idx_expr, bounds)
                if iv is None:
                    ok = False
                    break
                tup.append(iv[1])
            if ok and tup:
                out.setdefault(head, []).append(tup)
        for child in iter_children(expr):
            if not _collect_index_uses_interval(child, state_vars, out, bounds, seen):
                return False
        return True
    if expr.op == "faq":
        ranges = expr.ranges or {}
        idx_syms = [s for s in (expr.output_idx or []) if isinstance(s, str)]
        for k in ranges.keys():
            if k not in idx_syms:
                idx_syms.append(k)
        dense_ranges = all(isinstance(ranges.get(s), (list, tuple)) for s in idx_syms)
        inner, inner_seen = bounds, seen
        if idx_syms and all(s in ranges for s in idx_syms) and dense_ranges:
            value_lists = [_expand_range(ranges[s]) for s in idx_syms]
            if any(not vl for vl in value_lists):
                # Empty box: the enumerating walk visits no points and
                # records nothing from the body.
                return True
            inner = dict(bounds)
            for s, vl in zip(idx_syms, value_lists):
                inner[s] = (min(vl), max(vl))
            inner_seen = set()
        for child in iter_children(expr):
            if not _collect_index_uses_interval(child, state_vars, out, inner, inner_seen):
                return False
        return True
    for child in iter_children(expr):
        if not _collect_index_uses_interval(child, state_vars, out, bounds, seen):
            return False
    return True


def _index_sites(roots: Iterable[Expr], state_vars: set[str]) -> list[ExprNode]:
    """What a walk of ``roots`` under one set of index bindings has to act on,
    each node object once: every ``index`` read directly off one of
    ``state_vars``, and every ``faq``, not entered, since it binds indices of its
    own."""
    sites: list[ExprNode] = []
    seen: set[int] = set()
    stack = list(roots)
    while stack:
        node = stack.pop()
        if not isinstance(node, ExprNode) or id(node) in seen:
            continue
        seen.add(id(node))
        if node.op == "faq":
            sites.append(node)
            continue
        # A nested array op (reshape/transpose/... wrapping a state variable)
        # contributes via its inner operand: the outer index does not constrain
        # the state variable's shape directly.
        if node.op == "index" and node.args:
            head = node.args[0]
            if isinstance(head, str) and head in state_vars:
                sites.append(node)
        stack.extend(iter_children(node))
    return sites


def _collect_index_uses(
    sites: list[ExprNode],
    state_vars: set[str],
    out: dict[str, list[list[int]]],
    bound_indices: dict[str, int],
    bodies: dict[int, list[ExprNode]],
) -> None:
    """Collect the concrete index tuples ``sites`` (:func:`_index_sites`) use
    against state vars.

    For every ``index(var, i0, i1, ...)`` site append the resolved integer index
    tuple to ``out[var]``. ``bound_indices`` carries the current faq
    index-symbol bindings (one entry per iterated point in the output box) so
    offset indices like ``u[i-1]`` resolve to concrete ints. ``bodies`` keeps the
    sites of each ``faq`` body, which are the same at every point.
    """
    for expr in sites:
        if expr.op == "index":
            # Caller sets bound_indices per sample point. If any index_expr is
            # non-literal and no binding is available, the site is skipped.
            values = [_eval_index_expr(idx_expr, bound_indices) for idx_expr in expr.args[1:]]
            tup = [v for v in values if v is not None]
            if tup and len(tup) == len(values):
                out.setdefault(str(expr.args[0]), []).append(tup)
            continue

        body = bodies.get(id(expr))
        if body is None:
            body = bodies[id(expr)] = _index_sites(iter_children(expr), state_vars)

        # Iterate the output box (via `ranges` if provided, else via the
        # output_idx symbols we cannot resolve). For each concrete point
        # inherit bound_indices and visit the body.
        ranges = expr.ranges or {}
        idx_syms = [s for s in (expr.output_idx or []) if isinstance(s, str)]
        # Also include any ranges-only symbols (reduction indices).
        for k in ranges.keys():
            if k not in idx_syms:
                idx_syms.append(k)
        # Only enumerate concretely when every index has a dense [lo, hi]
        # range. Index-set references ({"from": ...}, RFC §5.2) are resolved
        # by the evaluator against the registry, not here; fall back to a
        # plain body visit so this collector never chokes on them.
        if not (idx_syms and all(isinstance(ranges.get(s), (list, tuple)) for s in idx_syms)):
            _collect_index_uses(body, state_vars, out, bound_indices, bodies)
            continue

        value_lists = [_expand_range(ranges[s]) for s in idx_syms]

        # Interval fast path: one body walk over (min, max) hulls
        # instead of O(box) pointwise walks — exact for the affine
        # single-occurrence subscripts every shipped rule uses (see
        # _collect_index_uses_interval). Falls through to the
        # enumeration below only when a subscript repeats a bound
        # symbol (hull over-covers) or `compiler="interpreter"` has
        # every fast tier off, which is what makes the pointwise
        # enumeration the oracle this path is checked against.
        if not _compiler.every_tier_off():
            if any(not vl for vl in value_lists):
                continue  # empty box — enumeration visits no points
            ibounds: dict[str, tuple[int, int]] = {k: (v, v) for k, v in bound_indices.items()}
            for s, vl in zip(idx_syms, value_lists):
                ibounds[s] = (min(vl), max(vl))
            recorded: set[int] = set()
            if all(
                _collect_index_uses_interval(child, state_vars, out, ibounds, recorded)
                for child in iter_children(expr)
            ):
                continue

        if body:
            for point in itertools.product(*value_lists):
                current = {**bound_indices, **dict(zip(idx_syms, point))}
                _collect_index_uses(body, state_vars, out, current, bodies)


def infer_variable_shapes(flat: FlattenedSystem) -> dict[str, tuple[int, ...]]:
    """Infer per-state-variable array shapes from the equation set.

    Walks every equation (LHS and RHS), collecting concrete integer indices
    used against state variables, and returns a ``{name: shape}`` dict where
    shape is a tuple of positive integers (one per dimension). Scalar
    variables — those that appear only as bare names, never inside an
    ``index`` op — get shape ``()``.

    Indices are assumed to be 1-based and contiguous starting at 1; the
    inferred length for each dimension is the maximum observed index along
    that dimension (clamped to at least 1). An index below 1 is out of range
    under the 1-based convention — the max is kept as-is and :func:`simulate`
    raises later if such a variable is ever flat-indexed.

    The result is a pure function of ``flat`` (state variables + equations), both
    fixed for a run, yet the deep ``_collect_index_uses`` tree walk is re-run on
    every RHS build — and the cadence-segmented loader driver rebuilds the RHS
    once per segment (:func:`simulation_loaders._run_cadence_segmented_solve`), so
    a 16-hour ERA5 run walks the whole AST ~16×. Memoize the walk on the ``flat``
    instance (built once, reused every segment) and hand back a COPY so the caller
    can freely ``update`` the dict without corrupting the cache. A fresh ``flat``
    (every test / model load) starts with an empty cache, so nothing is shared
    across systems.
    """
    _cached = flat._infer_shapes_cache
    if _cached is not None:
        return dict(_cached)

    state_names: set[str] = set(flat.state_variables.keys())
    uses: dict[str, list[list[int]]] = {}
    sides = (side for eq in flat.equations for side in (eq.lhs, eq.rhs))
    _collect_index_uses(_index_sites(sides, state_names), state_names, uses, {}, {})

    shapes: dict[str, tuple[int, ...]] = {}
    for name in state_names:
        if name not in uses or not uses[name]:
            shapes[name] = ()
            continue
        tups = uses[name]
        ndim_set = {len(t) for t in tups}
        if len(ndim_set) != 1:
            raise FlattenError(
                f"Variable {name!r} is indexed with conflicting dimensionality: {sorted(ndim_set)}"
            )
        ndim = next(iter(ndim_set))
        per_dim_max: list[int] = [0] * ndim
        for tup in tups:
            for d, v in enumerate(tup):
                if v > per_dim_max[d]:
                    per_dim_max[d] = v
        shape: list[int] = []
        for d in range(ndim):
            # 1-based: length = max index (under the convention that index 1
            # is the first slot). Offset indices like u[i-1] where i starts at
            # 2 still max out at the highest element. An index below 1 is out of
            # range under this convention — the max is kept as-is and solve()
            # errors later if the variable is ever flat-indexed.
            length = max(per_dim_max[d], 1)
            shape.append(length)
        shapes[name] = tuple(shape)
    flat._infer_shapes_cache = dict(shapes)
    return shapes
