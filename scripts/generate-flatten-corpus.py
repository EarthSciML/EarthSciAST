#!/usr/bin/env python3
"""Generate the cross-language `flatten` conformance corpus.

The Python `earthsci_ast.flatten` (pkg/earthsci-ast-py) is the ORACLE. That is a
measured choice, not a default: esm-libraries-spec §4.7.5 step 4 fixed the
canonical `FlattenedSystem` shape only in `esm: 1.0.0`, and at that moment the
five bindings disagreed four ways about the parameter vector of ONE document
(tests/fixtures/sde/ornstein_uhlenbeck.esm). Python was already right on the two
properties the corpus cannot recover after the fact:

  * DOCUMENT ORDER. Step 4 makes ordering normative — components in file order,
    variables in declaration order, coupling-merged entries keeping their first
    occurrence (or trailing their new owner's equations). A parameter vector is positional, so Go's sorted order and
    Julia's Dict-hash order are observable defects. Python already emits
    [OU.theta, OU.sigma, OU.Bw], the order the file declares.
  * FULL PER-VARIABLE METADATA. Step 4's "Full metadata, not names" requires each
    `name -> variable` map to carry units / default / shape / update /
    distribution. A corpus generated from a names-only oracle could never pin
    them.

Python was NOT right about everything, and the two gaps it had are why this
script exists at all: `flatten` discarded the §6.3.1 classification the binding
already computed correctly (`system_kind()` returned "sde" for the OU document
while `flatten()` produced a struct that could not say so), and it carried no
merged template registry. Both are fixed in the same commit as this generator.

WHAT EACH CASE RECORDS
----------------------
Every field of the step-4 normative table, in a language-neutral JSON form:
ordered name lists for each map, the per-variable metadata that matters (units,
default, shape, update kinds, distribution kind, lb / ub), the equation count and the
canonical form of every equation (each side an expression as `canonicalize_document`
writes it (API_SPEC §5.4), so the corpus pins flatten and nothing about a printer) with
its ordered `contributions` (each a summand and its origins), and the derived `system_kind`.
Anything left out here cannot be pinned later, so the maps are recorded even
when empty.

SELF-ASSERTIONS
---------------
Each case is checked before it may enter the corpus, so a bad case cannot reach
the other bindings:

  1. `set(brownian_parameters) | set(discrete_parameters)` is a SUBSET of
     `set(parameters)` — esm-spec §6.3.1's partition. This is the invariant Rust
     and TypeScript violate today (they move a wiener parameter OUT of
     `parameters`), which is exactly why it is asserted rather than assumed.
  2. `brownian_parameters` and `discrete_parameters` are disjoint.
  3. `algebraic_variables` is a subset of `state_variables | observed_variables`.
  4. Every subset's ORDER is a subsequence of its parent map's order — the
     document-order rule, stated in the only form a corpus can check.
  5. `system_kind` is "sde" whenever `brownian_parameters` is non-empty, per
     §6.3.1's first row.
  6. `equation_count == len(equations)`.
  7. Flattening the same fixture twice produces an identical record.
  8. A name in BOTH `state_variables` and `observed_variables` is ARRAYED —
     §4.7.5's dual membership is for the observed that "materializes into a
     buffer", so a SCALAR observed appearing in the solved-for vector is a
     bug in the oracle, not a case to record.
  9. Every equation records at least one contribution, and every contribution
     at least one origin, each naming exactly one of `component` / `coupling`,
     with no origin repeated (esm-libraries-spec §4.7.5, per-term provenance).
     The bit-for-bit sum invariant is checked by evaluation in the Python
     suite (tests/test_term_provenance.py), not here.

Regenerate with:  python3 scripts/generate-flatten-corpus.py
Output:           tests/conformance/flatten/cases.json
"""

from __future__ import annotations

import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "pkg", "earthsci-ast-py", "src"))

from earthsci_ast import canonicalize_document, flatten, load_path  # noqa: E402
from earthsci_ast.serialize import _serialize_expression  # noqa: E402
from earthsci_ast.classification import SYSTEM_KINDS  # noqa: E402
from earthsci_ast.esm_types import ExprNode  # noqa: E402

OUT_DIR = os.path.join(ROOT, "tests", "conformance", "flatten")

# --- the curated fixture set, by tier ---------------------------------------
#
# Every entry names a fixture that already exists in the shared tree. No .esm
# file is authored here: a corpus whose inputs only this script can produce pins
# nothing the other bindings can independently load.

CASES: list[tuple[str, str, str]] = [
    # (tier, id, fixture path relative to tests/)
    # --- scalar ODE, single component ---------------------------------------
    (
        "scalar_ode",
        "full_model_specification",
        "valid/full_model_specification.esm",
    ),
    # --- an algebraic unknown + the "nonlinear" system_kind branch -----------
    (
        "nonlinear_algebraic",
        "nonlinear_isorropia_shape",
        "valid/nonlinear_isorropia_shape.esm",
    ),
    # --- SDE: a wiener-updated parameter ------------------------------------
    # The reference document of the divergence this corpus fixes. Its variables
    # are declared x, theta, sigma, Bw — an order that is NOT alphabetical, so
    # the recorded parameter list fails under both sorted and hash ordering.
    ("sde", "ornstein_uhlenbeck", "fixtures/sde/ornstein_uhlenbeck.esm"),
    ("sde", "correlated_noise", "fixtures/sde/correlated_noise.esm"),
    # All three unknown kinds AND a brownian parameter in one document; this is
    # the §6.3.1 worked example, so the classification corpus already pins the
    # per-model answer and this case pins the flattened one.
    (
        "sde",
        "basic_partition",
        "conformance/classification/fixtures/basic_partition.esm",
    ),
    # --- discrete (non-wiener `update`) parameters ---------------------------
    # Seven discrete parameters spanning every non-wiener update kind, plus one
    # wiener, so the two subsets are exercised side by side and their
    # disjointness is not vacuous.
    (
        "discrete_parameters",
        "parameter_cadences",
        "conformance/classification/fixtures/parameter_cadences.esm",
    ),
    ("discrete_parameters", "advanced_coupling", "coupling/advanced_coupling.esm"),
    # --- multi-component coupled --------------------------------------------
    ("coupled", "full_coupled", "valid/full_coupled.esm"),
    ("coupled", "variable_map_named_targets", "valid/variable_map_named_targets.esm"),
    # A transform reading the independent variable bare (esm-spec §10.4).
    (
        "coupled",
        "coupling_transform_time_dependent",
        "valid/coupling_transform_time_dependent.esm",
    ),
    (
        "coupled",
        "complete_coupling_types",
        "coupling/complete_coupling_types.esm",
    ),
    (
        "coupled",
        "coupled_atmospheric_system",
        "end_to_end/coupled_atmospheric_system.esm",
    ),
    # --- variable_map endpoints that reach INTO / OUT OF subsystems ----------
    # Added 2026-09-06 with issue #198 item 1. EVERY `variable_map` above names
    # two-segment endpoints (`Model.var`), so not one of them can tell a binding
    # that resolves an endpoint by splitting on the FIRST dot from one that
    # walks the whole §4.6 path -- and a wrapper model is exactly where the
    # difference shows. This document pins the four shapes at once:
    #
    #   * INTO a parameter nested in a subsystem   (Wrapper.inner.gain);
    #   * OUT OF a nested unknown                  (Wrapper.inner.tracer);
    #   * OUT OF the wrapper's own observed, in a model that HAS subsystems
    #     (Wrapper.exported), which is the shape where the mere presence of a
    #     `subsystems` map was reported to break an otherwise two-segment edge;
    #   * BETWEEN two subsystems of ONE parent     (inner.tracer -> sink.uptake),
    #     the case that used to validate and then be silently dropped, leaving
    #     the target at its declared default with nothing in the flattened
    #     system to say the coupling was ever declared.
    #
    # Each mapped parameter is READ by an equation, so the substitution is
    # observable in `equations` and not only in the parameter list: a binding
    # that removes `Wrapper.inner.gain` without rewriting the reference to it
    # records a dangling name here rather than `Source.drive`.
    (
        "coupled",
        "variable_map_subsystem_endpoints",
        "valid/variable_map_subsystem_endpoints.esm",
    ),
    # --- operator_compose that actually COMPOSES -----------------------------
    # Added 2026-08-24. Until then EVERY coupled case above recorded an
    # operator_compose that matched nothing, because each named an operator model
    # whose equations used a state of its own instead of the `_var` placeholder
    # (esm-spec §6.4). The corpus therefore pinned the NO-OP as the correct
    # answer, and a binding whose `operator_compose` did nothing at all passed
    # every case. These three fixtures are the ones in the shared tree whose
    # operator model really is spelled with `_var`, so they are what makes
    # §4.7.1 steps 3-5 observable:
    #
    #   * minimal_chemistry        -- the canonical §4.7.1 example: three species
    #                                 x one placeholder advection equation.
    #   * metadata_inheritance_coupled -- the same shape under a reaction system.
    #   * bare_reference_resolution -- placeholder expansion AND a `translate`
    #                                 map together, which is the pair that pins
    #                                 §10.2's redundancy invariant: consulting
    #                                 `translate` with the POST-expansion
    #                                 dependent variable turns this document into
    #                                 a spurious ConflictingDerivativeError.
    ("operator_compose", "minimal_chemistry", "valid/minimal_chemistry.esm"),
    (
        "operator_compose",
        "metadata_inheritance_coupled",
        "valid/metadata_inheritance_coupled.esm",
    ),
    (
        "operator_compose",
        "bare_reference_resolution",
        "scoping/bare_reference_resolution.esm",
    ),
    # Added later the same day, once the three above were driven from every
    # binding and the translation branch was MEASURED rather than read: across
    # all 34 `operator_compose` entries in the shared tree, 19 matched directly
    # and ZERO matched through `translate` -- the branch was dead everywhere,
    # even after the direction fix, because `translate` endpoints are authored
    # bare (`"O3"`) while matching runs on the NAMESPACED dependent variable
    # (`"DiffusionSystem.ozone_conc"`) and no binding qualified them. This is the
    # one fixture in the tree that pins a real translation match, so it is what
    # makes §4.7.1 step 2's name-form rule and step 4's prune observable at all:
    # `ChemistrySystem.O3` and `DiffusionSystem.ozone_conc` are one quantity
    # under two names, each carrying its own tendency.
    (
        "operator_compose",
        "operator_compose_translate",
        "coupling/operator_compose_resolution_fixtures.esm",
    ),
    # A translation whose A-side endpoint (`A.k`, a parameter) names no equation of
    # A leaves `B.x` unmatched: the bare-name fallback, which would find `A.x`, is
    # not tried (esm-libraries-spec 4.7.1 step 3; formal question Q-143).
    (
        "operator_compose",
        "operator_compose_translate_target_without_equation",
        "coupling/compose_translate_target_without_equation.esm",
    ),
    # Derivatives written per element (`faq{k}(D(w[k]))`), merged by the variable
    # they define: over the same and over differently spelled ranges, through a
    # `translate` factor, against `D(w)`, region by region, and for every state
    # by `_var`.
    *[
        (
            "operator_compose",
            case_id,
            f"conformance/array_expression_forms/fixtures/{case_id}.esm",
        )
        for case_id in (
            "compose_per_cell",
            "compose_per_cell_ranges",
            "compose_per_cell_translate",
            "compose_per_cell_whole",
            "compose_per_cell_regions",
            "compose_per_cell_placeholder",
            # The same for definitions, alone or against a derivative.
            "compose_definitions",
            "compose_definitions_bare_name",
            "compose_definitions_whole",
            "compose_definition_with_derivative",
            "compose_translated_definition_with_derivative",
            "compose_definition_placeholder",
            # The right-hand side of either definition may be a call.
            "compose_called_definition_first",
            "compose_called_definition_second",
        )
    ],
    # --- arrayed model exercising index_sets ---------------------------------
    (
        "arrayed",
        "edge_enumeration_area_eff",
        "valid/faq/edge_enumeration_area_eff.esm",
    ),
    # An arrayed unknown written by an interior stencil and one equation per end,
    # whose regions cover its declared extent exactly once (esm-spec §4.9.4, Q-149).
    (
        "arrayed",
        "array_region_cover_exact",
        "conformance/array_region_cover/fixtures/cover_exact.esm",
    ),
    # Two stepped ranges cover the extent between them.
    (
        "arrayed",
        "array_region_cover_stepped",
        "conformance/array_region_cover/fixtures/cover_stepped_exact.esm",
    ),
    # The same with a falling range.
    (
        "arrayed",
        "array_region_cover_falling",
        "conformance/array_region_cover/fixtures/cover_stepped_falling.esm",
    ),
    # A subscript of a form the cover check does not read: the gap is not looked for.
    (
        "arrayed",
        "array_region_cover_unanalysable",
        "conformance/array_region_cover/fixtures/cover_unanalysable.esm",
    ),
    # Definitions in regions compose region by region (esm-libraries-spec §4.7.1).
    (
        "arrayed",
        "compose_definitions_regions",
        "coupling/compose_definitions_regions.esm",
    ),
    # A loop symbol spelled like a variable of the model that holds it
    # (esm-spec §4.3 "Shadowing", esm-libraries-spec §4.7.5 step 2): the bound
    # `j`/`k` must stay bare while the free `j`/`k` become `Shadow.j`/`Shadow.k`.
    # EarthSciAST.jl 0.6.0 prefixed the bound occurrences too (found by
    # EarthSciIntegrator's planner).
    (
        "arrayed",
        "index_symbol_shadows_variable",
        "scoping/index_symbol_shadows_variable.esm",
    ),
    # The same rule's edges: an `integral`'s `var` shadows a parameter of the
    # same name, an `argmin` template call leaves the parameter `g` beside it
    # alone, and a dotted `j.x`
    # reaching a subsystem `j` inside a node that binds `j` is still prefixed.
    (
        "arrayed",
        "loop_binder_shadowing_edges",
        "scoping/loop_binder_shadowing_edges.esm",
    ),
    # A bare-index definition `index(w, k) ~ faq{k}(…)` in a model that declares
    # a parameter `k`: the right-hand side binds the subscript, so it stays
    # `k`, as does the index set `cell` listed in the faq's `args`.
    (
        "arrayed",
        "definition_symbol_shadows_variable",
        "scoping/definition_symbol_shadows_variable.esm",
    ),
    # A stencil's loop symbol read beside the stencil too: the lift's loop goes
    # around the whole right-hand side.
    (
        "arrayed",
        "stencil_loop_symbol_outside_stencil",
        "scoping/stencil_loop_symbol_outside_stencil.esm",
    ),
    # --- expression templates: the merged template_registry ------------------
    # A reaction-system registry (every carried body is closed, esm-spec
    # §10.7: its free names become trailing parameters).
    (
        "template_registry",
        "expression_templates_arrhenius",
        "valid/expression_templates_arrhenius.esm",
    ),
    # Deep-equal dedup (`sten`) AND a non-deep-equal collision rename
    # (`A.s` / `B.s`) in one document.
    (
        "template_registry",
        "flatten_registry_merge",
        "conformance/expression_templates/flatten_registry_merge/fixture.esm",
    ),
    # Collision propagation along the reference DAG: a byte-identical wrapper
    # over a per-component leaf renames per owner rather than deduping into one
    # body whose nested reference no longer resolves.
    (
        "template_registry",
        "flatten_registry_merge_transitive",
        "conformance/expression_templates/flatten_registry_merge_transitive/fixture.esm",
    ),
    # The CLOSING PRECONDITION. Two byte-identical models import one library
    # whose body has a free `inv_dx` that denotes a different variable in each.
    # Flatten closes every body first (esm-spec §10.7): `inv_dx` becomes a
    # parameter each model's references bind to its own variable, so the closed
    # bodies are identical and the twins share one entry per template.
    (
        "template_registry",
        "flatten_registry_merge_twins",
        "conformance/expression_templates/flatten_registry_merge_transitive/fixture_twins.esm",
    ),
    # --- operator_compose CHAINED over one state, operator as A --------------
    # Added 2026-09-05 with the issue #173 fix. Every `operator_compose` case
    # above composes ONE operator onto a state, with the state's own system as
    # `systems[0]`, so all of them leave the merged equation exactly where the
    # binding happened to keep it and none can tell the two attributions apart.
    #
    # This document chains THREE entries over the same two species with the
    # OPERATOR as A (`["Sink", "Chem"]`, the sink authoring `D(Chem.O3, t)`
    # directly) -- the shape `reseact.esm` composes SuperFast with, and the one
    # that makes §4.7.1 step 4's OWNERSHIP rule observable: a merged equation
    # left attributed to the operator is invisible to the next entry, so the
    # chain stops after the first merge and the flattened system carries two
    # equations claiming `D(Chem.O3)`. Three of five bindings did exactly that.
    #
    # It also pins the resulting ORDER, which is the part prose cannot fix: the
    # equations come out `Chem.NO` then `Chem.O3` -- each species trailing to the
    # slot of the LAST entry that merged it, not to Chem's declaration order.
    (
        "chained_compose",
        "chained_operator_compose",
        "coupling/chained_operator_compose.esm",
    ),
    # --- operator_compose: WHERE a reattributed merge lands ----------------
    # One entry, the OPERATOR as A, authoring a state of another component by
    # its scoped name. §4.7.1 step 4 gives the merged equation to that
    # component, and it moves to the end of that component's equations: after
    # the last equation of it and of every component declared before it
    # (esm-libraries-spec §4.7.5 step 4, "Ordering"). The chained case above
    # cannot tell this from "keeps A's slot": its operators write nothing else
    # and Chem's block is where both rules put the merge.
    #
    # Operator declared BEFORE the owner (reseact's NEI2016 emission source
    # ahead of SuperFast): left at A's slot the merge comes first, which is
    # what EarthSciAST.jl did (found by EarthSciIntegrator's planners, whose
    # derived documents differed).
    (
        "compose_position",
        "operator_declared_before_owner_compose",
        "coupling/operator_declared_before_owner_compose.esm",
    ),
    # Several merges move at once: they keep the operator's order (not the
    # owner's declaration order), and the operator's own equation keeps its slot.
    (
        "compose_position",
        "operator_compose_merges_several_species",
        "coupling/operator_compose_merges_several_species.esm",
    ),
    # Operator declared AFTER the owner, with an equation of its own ahead of
    # the merge and a further component after it: the merge lands at the end
    # of the owner's block, before both, not at A's slot and not at the end of
    # the whole list.
    (
        "compose_position",
        "operator_declared_after_owner_compose",
        "coupling/operator_declared_after_owner_compose.esm",
    ),
    # --- operator_compose: an operator model's intermediate equations --------
    # An observed unknown that depends on `_var` exists once per matched state,
    # in the scope of that state (esm-spec §6.4, "Intermediate equations"). The
    # manifest beside these fixtures pins the names and the equations; here also
    # the metadata, the order of every map and the provenance of each term.
    # Not here: `require_match_satisfied` and `no_partial_merge_warning`, which
    # differ from `several_states` in what flatten reports only.
    *[
        (
            "placeholder_instances",
            f"placeholder_instances_{name}",
            f"conformance/placeholder_instances/fixtures/{name}.esm",
        )
        for name in (
            "one_state",
            "several_states",
            "arrayed",
            "operator_subsystem",
            "state_in_subsystem",
            "read_by_full_name",
            "authored_name_one_state",
            "translate_beside",
            "bare_name_not_matched",
            "own_state_one_state",
            "through_reference",
            "state_merged_away_after",
            "state_merged_away_before",
            "bare_name_other_entry_after",
            "bare_name_other_entry_before",
            "intermediate_named_like_the_state",
            "species_without_an_equation",
        )
    ],
    # --- reaction system: species -> derived ODEs, initial values ------------
    (
        "reaction_system",
        "autocatalytic_reaction",
        "simulation/autocatalytic_reaction.esm",
    ),
    # --- right-hand-side structural `D` resolution (esm-spec §4.2) -----------
    # esm-libraries-spec §4.7.5 step 3a. The first document carries the
    # own-state, chained, and scoped-into-a-mechanism shapes; the second reads an
    # `operator_compose`-MERGED tendency through a right-hand-side `D`, which is
    # the case that pins the step's position after the coupling rules: resolving
    # before them yields only the mechanism's term.
    (
        "rhs_time_derivative",
        "tendency_resolution",
        "conformance/rhs_time_derivative/fixtures/tendency_resolution.esm",
    ),
    (
        "rhs_time_derivative",
        "merged_tendency",
        "conformance/rhs_time_derivative/fixtures/merged_tendency.esm",
    ),
    # A right-hand-side `D` inside an `ic` equation is resolved too: the step
    # runs before `ic` equations are classified out into `field_ics`.
    (
        "rhs_time_derivative",
        "ic_tendency",
        "conformance/rhs_time_derivative/fixtures/ic_tendency.esm",
    ),
    # A reaction system's OWN events. `ReactionSystem` carries the same
    # `continuous_events` / `discrete_events` blocks `Model` does, and Julia's
    # and Rust's flatten used to drop them: the flattened system came out with
    # no events, so every evaluator ran the document as if it had none. This
    # case pins the lift, namespacing included.
    (
        "reaction_system",
        "reaction_system_continuous_event",
        "conformance/unsupported_construct/fixtures/continuous_event_on_a_reaction_system.esm",
    ),
    (
        "reaction_system",
        "reaction_system_discrete_event",
        "conformance/unsupported_construct/fixtures/discrete_event_on_a_reaction_system.esm",
    ),
    (
        "events",
        "nested_event_scopes",
        "conformance/flatten/fixtures/nested_event_scopes.esm",
    ),
    # --- one naming, shape or conflict rule each; the fixture's description
    # quotes the rule ---------------------------------------------------------
    *[
        (tier, name, f"conformance/flatten/fixtures/{name}.esm")
        for tier, name in (
            ("coordinates", "coordinates_stay_bare"),
            ("coordinates", "axis_shares_a_variable_name"),
            ("shapes", "empty_shape_is_scalar"),
            ("loop_symbols", "indexed_definition_loop_symbols"),
            ("loop_symbols", "definition_binds_its_argument"),
            ("loop_symbols", "definition_name_in_two_roles"),
            ("loop_symbols", "definition_name_in_two_roles_per_cell"),
            ("loop_symbols", "makearray_loop_outside_subscript"),
            ("reaction_system", "compose_exempts_explicit_derivative"),
            ("observed_unknowns", "dotted_own_name_definitions"),
            ("pointwise_lift", "pointwise_lift_through_references"),
            ("elementwise_lift", "subsystem_bare_name_application"),
            ("elementwise_lift", "dropped_binding_mismatch"),
            ("elementwise_lift", "dropped_binding_nested"),
            ("elementwise_lift", "dropped_binding_in_subsystem"),
            ("elementwise_lift", "dropped_transform_binding"),
            ("equation_order", "transform_into_subsystem"),
        )
    ],
    # A bare-index definition whose right-hand side is a call, directly and
    # through a second definition (esm-spec §6.3.1).
    (
        "loop_symbols",
        "called_definition_loop_symbols",
        "valid/bare_index_definition_called.esm",
    ),
    # A left-hand `faq`'s loop read as a number, and shadowing a declaration.
    (
        "loop_symbols",
        "left_hand_loop_symbols",
        "conformance/array_expression_forms/fixtures/left_hand_loop_symbols.esm",
    ),
    # --- elementwise applications (esm-spec §9.6.11) -------------------------
    # One in a derivative is lifted like one in a definition. One whose unread
    # argument is over an index set the result lacks cannot be lifted, so flatten
    # leaves it as written for the build to refuse.
    (
        "elementwise_application",
        "derivative_elementwise_application",
        "conformance/array_expression_forms/fixtures/derivative_elementwise_application.esm",
    ),
    (
        "elementwise_application",
        "unread_param_foreign_index_set",
        "conformance/broadcast_alignment/fixtures/unread_param_foreign_index_set.esm",
    ),
    # A transform's definition calls resolve against the component that receives
    # it, here a `{ref}` mount (esm-spec §10.4).
    (
        "coupled",
        "transform_for_a_mounted_receiver",
        "conformance/simplification/fixtures/pending_mount.esm",
    ),
    # The same where only the transform uses the definitions: imported by the
    # mounted file, and written inline; declared by it beside one nothing uses,
    # which is dropped; by a lifted mount in either form; by a mounted reaction
    # system; by a mount below a mounted component; and from a coupling library's
    # edge.
    *[
        ("coupled", f"transform_{case_id}", f"conformance/expression_templates/{path}.esm")
        for case_id, path in (
            ("uses_an_import", "coupling_transform_rule_and_import/fixture"),
            ("uses_a_mounted_import", "coupling_transform_rule_and_import/mounted"),
            ("uses_a_mounted_definition", "coupling_transform_mounted_receiver/mounted"),
            ("uses_a_lifted_mount", "coupling_transform_mounted_receiver/mounted_lifted"),
            (
                "uses_a_mounted_reaction_system",
                "coupling_transform_mounted_receiver/mounted_reactions",
            ),
            ("uses_a_mount_below_a_mount", "coupling_transform_mounted_receiver/mounted_assembly"),
            (
                "in_a_library_uses_a_mount",
                "coupling_transform_mounted_receiver/mounted_library_edge",
            ),
        )
    ],
    # An inline subsystem's own `operator_imports` (esm-spec §9.7.2): read by its
    # own equations at two depths, with bindings and renames; a `match` rule that
    # fires in that subsystem only; read by a transform into it; in a reaction
    # system; and in a mounted file, relative to that file.
    *[
        (
            "subsystem_imports",
            f"subsystem_imports_{name}",
            f"conformance/expression_templates/inline_subsystem_imports/{name}.esm",
        )
        for name in (
            "own_equations",
            "match_rule",
            "coupling_transform",
            "reaction_system",
            "mounted",
            "mount_below",
            "shared_definition",
        )
    ],
    # A subsystem with definitions of its own beside those of the component around
    # it (esm-spec §9.6.3 constraints 2 and 4, §9.6.4 rule 3): which definition
    # resolves a call or fires, by name, by operator and by `match`; what a
    # `where` reads; and which rules apply in the body of a shared definition.
    *[
        (
            "subsystem_scope",
            f"subsystem_scope_{name}",
            f"conformance/expression_templates/subsystem_scope/{name}.esm",
        )
        for name in (
            "call_by_name",
            "call_by_operator",
            "match_same_name",
            "match_different_names",
            "higher_priority_outside",
            "where_declarations",
            "definition_body",
            "two_bodies",
            "three_levels",
            "reaction_system",
            "mounted_component",
            "coupling_library",
            "declaration_order",
            "body_names_outer",
            "mounted_beside_rule",
            "mounted_beside_same_name",
            "mounted_calls_definition",
            # A transform into a mount meets the mounted file's own rules.
            "mounted_transform_target",
            "mounted_transform_target_below",
            "mounted_transform_target_nested",
            "mounted_transform_target_imported_rule",
        )
    ],
    # A body reads the loop index of its caller (esm-spec §9.6.3 constraint 5).
    (
        "captured_free_name",
        "captured_free_name_caller_loop",
        "conformance/expression_templates/captured_free_name/caller_loop.esm",
    ),
    # Arguments with the name of a loop of the called body that no loop captures
    # (esm-spec §9.6.3 constraint 5).
    (
        "captured_argument",
        "captured_argument_legal_arguments",
        "conformance/expression_templates/captured_argument/legal_arguments.esm",
    ),
    # Calls passed for operands and dense bounds (esm-spec §9.6.3 constraint 5).
    (
        "call_in_scalar_field",
        "call_in_scalar_field_admitted",
        "conformance/expression_templates/call_in_scalar_field/admitted.esm",
    ),
    # --- a `couple` replacement that defines an array unknown -----------------
    (
        "coupled",
        "couple_replacement_array",
        "conformance/flatten/fixtures/couple_replacement_array.esm",
    ),
    # --- field_ics: deferred `ic` equations (esm-spec §11.4.1) ---------------
    # Also the richest loader_fields / lifted_shapes case in the tree.
    (
        "field_ics",
        "advection_reaction_loaded_ic_bc",
        "valid/advection_reaction_loaded_ic_bc.esm",
    ),
    # --- the pointwise lift's index sets (esm-libraries-spec §4.7.5) ---------
    # A lifted state's `shape` names the index sets the lift chose, and the
    # lifted `faq` ranges read `{"from": <index set>}`. One fixture per way a
    # dimension gets its index set: the only declared set of the extent's size
    # (a grid no variable declares), a shaped operand gathered at the lift's
    # loops (two sets of one size), and the registered `_liftdim<d>_<extent>`
    # when nothing declared decides; an operator's `ic(_var)` template, which
    # `field_ics` records once per lifted state; and a state that already
    # declares a shape, which the lift leaves alone. See
    # tests/conformance/pointwise_lift.
    *[
        (
            "pointwise_lift",
            name,
            f"conformance/pointwise_lift/fixtures/{name}.esm",
        )
        for name in (
            "lift_onto_undeclared_grid",
            "lift_same_size_index_sets",
            "lift_synthetic_index_sets",
            "lift_placeholder_ic",
            "lift_skips_shaped_state",
            # The routes besides the operator makearray (esm-libraries-spec
            # §4.7.5, "Pointwise lift: which states are lifted"): a rate fed
            # a [lev] field by a variable_map, an operator written
            # elementwise, a partial translate, the whole component lifted
            # with its untouched states, the fixpoint across components, and
            # a non-pointwise variable_map that triggers nothing.
            "lift_variable_map_rate",
            "lift_operator_elementwise",
            "lift_partial_translate",
            "lift_untouched_species",
            "lift_fixpoint",
            "lift_mean_not_triggered",
            # A non-pointwise route next to a pointwise one: a mean
            # variable_map into a component another read lifts, and a mean
            # operator_compose whose operator is elementwise.
            "lift_mean_and_pointwise",
            "lift_operator_compose_mean",
        )
    ],
    # --- a data-fed parameter mapped onto a shaped target (§4.7.3) ----------
    # `param_to_var` from a data-fed `Met.K[rec, x]` onto `Box.F_k[rec, x]`: the
    # survivor is `Met.K` exactly as declared, its `data` update included, so
    # `discrete_parameters` and `loader_fields` agree. The second document keys
    # the data source by the owner's name, which is what tripped a pre-1.0
    # loader rule into rebuilding the parameter without its update; the third
    # does the same to a STATE source, which that rule shadowed with a parameter
    # of the same name; the fourth declares NO shape, and so takes the target's
    # (`[]` would declare a scalar). The three shape conflicts are REFUSALS below; a `from` that
    # names a data source's field is tests/invalid/variable_map_from_data_source.esm.
    # See tests/conformance/variable_map_data_fed.
    *[
        (
            "variable_map_data_fed",
            f"variable_map_data_fed_{name}",
            f"conformance/variable_map_data_fed/fixtures/{name}.esm",
        )
        for name in (
            "data_fed_source_keeps_declaration",
            "source_named_like_owner",
            "state_source_named_like_data_source",
            "shapeless_source_takes_target_shape",
        )
    ],
    # --- per-term provenance (esm-libraries-spec §4.7.5, issue #539) ---------
    # Every case above records `contributions` too; these isolate one row of the
    # §4.7.5 provenance table each. The chained-compose row is the
    # `chained_operator_compose` case above, reused rather than copied. See
    # tests/conformance/term_provenance/README.md for what each one pins.
    *[
        (
            "term_provenance",
            f"term_provenance_{name}",
            f"conformance/term_provenance/fixtures/{name}.esm",
        )
        for name in (
            "systems_order_ab",
            "systems_order_ba",
            "placeholder_expansion",
            "couple_additive_tendency",
            "couple_replacement",
            "couple_replacement_indexed",
            "couple_multiplicative",
            "variable_map",
            "pointwise_lift",
            "template_reference",
            "deposition_sink",
            "non_vacuity",
            "translate_factor",
            "rhs_time_derivative",
        )
    ],
    # --- an unshaped mixed-rank `ifelse` keeps its declared shape -------------
    # esm-spec §4.3.4 builds `X = ifelse(lev < 2, F*2, 0.0)` (no declared
    # `shape`) at its array branch's shape, but that is a build-time shape:
    # flatten changes no declared `shape` other than a pointwise-lifted state's
    # (esm-libraries-spec §4.7.5), so every such observed records `shape: null`.
    (
        "unshaped_mixed_ifelse",
        "ifelse_mixed_whole_dynamic",
        "conformance/native_model_shapes/fixtures/ifelse_mixed_whole_dynamic.esm",
    ),
    # --- variable bounds (esm-spec §6.3.2, esm-libraries-spec §4.7.5) --------
    # A number bound is carried unchanged and a reference bound is rewritten by
    # the renaming the equations get. The first document carries every
    # variable kind with a numeric or same-model bound; the second pins each
    # rename: a bare reference namespaced (`Chem.x` lb `Chem.x_min`), a scoped
    # reference into a subsystem (`Chem.z` ub `Chem.Sub.y`), a reference inside
    # a subsystem (`Chem.Sub.y` ub `Chem.Sub.y_cap`), and a reference to a
    # parameter a `param_to_var` variable_map replaces (`Chem.x` ub
    # `Met.cap_src`). The third pins the coupling renames: a reference to a
    # variable an `operator_compose` translation merges away is retargeted to
    # the survivor (`Sink.w` ub `Sink.x` becomes `Source.y`), a reference to a
    # parameter a scaled `conversion_factor` variable_map replaces becomes the
    # replacement expression (`Reactor.c` ub `2 * Met.src`), and the target of
    # an expression-transform variable_map, kept as an observed of the same
    # name, keeps its own bounds (`Reactor.g`).
    ("variable_bounds", "variable_bounds", "valid/variable_bounds.esm"),
    ("variable_bounds", "variable_bounds_coupled", "valid/variable_bounds_coupled.esm"),
    ("variable_bounds", "variable_bounds_renames", "valid/variable_bounds_renames.esm"),
    # --- an edge rename and the components the mounted document mounts --------
    # The leaf and a component it mounts declare one `lev`; the rename reaches both.
    (
        "mount_rename",
        "rename_reaches_nested_mount",
        "fixtures/mount_edge_rename_nested_scope/rename_scope_shared_axis.esm",
    ),
    (
        "mount_rename",
        "rename_reaches_nested_mount_toplevel",
        "fixtures/mount_edge_rename_nested_scope/rename_scope_shared_axis_toplevel.esm",
    ),
]

# --- explicit refusals -------------------------------------------------------
#
# Documents deliberately NOT in the corpus, with the reason. Each is checked to
# actually raise, so a refusal cannot quietly become stale when the behavior
# changes. `error` is the oracle's exception CLASS NAME; an optional `code` is
# the diagnostic code every binding MUST refuse with; an optional `names` lists
# what the message MUST contain; the `reason` is prose and is not asserted by a
# consuming binding.

# --- a hazard for whoever adds the next translate fixture ----------------------
# `metadata.coupling_rules` is compared VERBATIM across bindings, and the
# oracle renders an object-valued `translate` entry as "<target>*<factor>". The
# factor therefore travels as TEXT, so every binding has to produce the same
# characters for the same number. Two independent arms hit this while conforming
# to `operator_compose_translate`:
#
#   * Go rendered the decoded map with %v ("map[factor:1 var:ozone_conc]");
#   * TypeScript rendered it with JSON.stringify, then had to hand-write a
#     `formatPythonFloat` to reproduce Python's `str(float)` rules.
#
# The int-vs-float half of that is closed: the oracle now coerces the factor to
# float, so a factor authored `2` and one authored `2.0` render identically.
# What is NOT closed is exotic float spellings -- Python prints `1e-07` where
# JavaScript prints `1e-7` -- and no fixture in the tree exercises one, so the
# agreement currently holds by the values that happen to be authored.
#
# If you add a fixture whose translate factor is not a plain decimal in
# [1e-4, 1e16), check the rendering in every binding before trusting a green
# corpus run. The durable fix, if it ever bites, is to give the factor a
# canonical rendering in the spec rather than have five bindings reverse-engineer
# one language's float repr.

REFUSALS: list[dict[str, str]] = [
    {
        "fixture": "conformance/pointwise_lift/fixtures/lift_placeholder_ic_conflict.esm",
        "error": "ConflictingDerivativeError",
        "reason": (
            "Chem declares its own `ic(c)` and the operator's `ic(_var)` template expands onto "
            "`Chem.c` as well, so `Chem.c` has two initial conditions. esm-libraries-spec "
            "§4.7.5 step 4: `field_ics` holds at most one entry per state, so flatten refuses "
            "rather than let one silently win."
        ),
    },
    {
        "fixture": "conformance/pointwise_lift/fixtures/lift_synthetic_name_clash.esm",
        "error": "DimensionPromotionError",
        "reason": (
            "the pointwise lift needs the synthetic index set `_liftdim1_3` (two declared "
            "index sets have size 3 and no shaped operand chooses between them), but the "
            "document declares `_liftdim1_3` with size 4. esm-libraries-spec §4.7.5, "
            '"Pointwise lift: index sets": every name in a lifted state\'s shape is an '
            "index set of the dimension's extent, so flatten refuses rather than shadow the "
            "declared set."
        ),
    },
    {
        "fixture": "conformance/pointwise_lift/fixtures/lift_two_grids.esm",
        "error": "DimensionPromotionError",
        "reason": (
            "`Box.x` reads the [lev] `Column.T` and `Box.y` reads the [lat] `Column.S`, so "
            "the two lift candidates would put the one component `Box` on two different "
            'grids. esm-spec §10.5 and esm-libraries-spec §4.7.5, "Pointwise lift: which '
            'states are lifted": the unit of lifting is the whole component, so flatten '
            "refuses rather than choose a grid."
        ),
    },
    {
        "fixture": "conformance/pointwise_lift/fixtures/lift_two_grids_late.esm",
        "error": "DimensionPromotionError",
        "reason": (
            "`Box.x` reads the [lev, lat] `Column.TS`, so `Box` is lifted onto [lev, lat] in "
            "the first pass; `Box.y` reads `Other.z`, which that pass lifts onto [lev], so "
            "`Box.y` is a candidate on [lev] only once `Box` is already lifted. "
            'esm-libraries-spec §4.7.5, "Pointwise lift: which states are lifted": all of a '
            "component's candidates must name the same index sets, whichever pass sees them, "
            "so flatten refuses rather than broadcast `Box.y` along lat."
        ),
    },
    {
        "fixture": "conformance/pointwise_lift/fixtures/lift_two_grids_late_disjoint.esm",
        "error": "DimensionPromotionError",
        "reason": (
            "`Box` is lifted onto [lev] by `Box.x` in the first pass; `Box.y` reads `Other.z`, "
            "which that pass lifts onto [lat], so `Box.y` is a candidate on [lat] once `Box` "
            'is already lifted. esm-libraries-spec §4.7.5, "Pointwise lift: which states '
            'are lifted": the same two-grids refusal as when both candidates are seen in one '
            "pass."
        ),
    },
    {
        "fixture": "valid/template_import_lib.esm",
        "error": "ValueError",
        "reason": (
            "a pure template LIBRARY: templates and no component. There is "
            "nothing to flatten, and a library file must stay generic (its "
            "metaparameters bind per import edge), so flatten refuses rather "
            "than instantiating it at its defaults."
        ),
    },
    {
        "fixture": "coupling/couple_multiplicative_no_tendency.esm",
        "error": "CoupleMultiplicativeNoTendencyError",
        "reason": (
            "a `couple` connector applies `multiplicative` to `Surface.resistance`, a constant "
            "parameter with no `D(...)` tendency. esm-spec \u00a710.3 and libraries \u00a74.7.2 both "
            "define the transform against the target's EXISTING ODE RHS, so there is nothing to "
            "multiply. Four of five bindings used to drop the connector equation SILENTLY -- the "
            "document declared a coupling and the flattened system carried no trace of it. This "
            "case exists so `couple_multiplicative_no_tendency` cannot rot the way "
            "`operator_compose` did: every fixture that used the idiom was migrated to the "
            "\u00a710.4 `variable_map` spelling, which left the diagnostic with no fixture at all. "
            "It lives in tests/coupling/ and NOT in tests/invalid/ because it is schema-valid and "
            "structurally valid -- `tests/invalid/` means `validate()` must reject, and this "
            "document is refused at FLATTEN. Same placement rule as valid/template_import_lib.esm."
        ),
    },
    {
        "fixture": "coupling/couple_additive_unknown_no_tendency.esm",
        "error": "CoupleAdditiveNoTendencyError",
        "code": "couple_additive_no_tendency",
        "reason": (
            "a `couple` additive connector onto `Atm.O2`, an unknown with no `D(Atm.O2)` "
            "equation. esm-spec \u00a710.3 and libraries \u00a74.7.2 define `additive`, like "
            "`multiplicative`, against the target's EXISTING tendency, and an additive term "
            "does not create one. This fixture used to be the term_provenance case "
            "`couple_additive` and pinned the opposite (the term became the tendency, and a "
            "parameter target was skipped silently); the ruling on formal question Q-140 "
            "made it a refusal. The additive provenance it also pinned "
            "is now `couple_additive_tendency.esm`."
        ),
    },
    {
        "fixture": "coupling/couple_additive_no_tendency.esm",
        "error": "CoupleAdditiveNoTendencyError",
        "code": "couple_additive_no_tendency",
        "reason": (
            "a `couple` additive connector onto `Atm.ratio`, an OBSERVED: its definition is "
            "not a tendency, and adding the term to it would change what the observed "
            "means (esm-spec \u00a710.3, libraries \u00a74.7.2)."
        ),
    },
    {
        "fixture": "coupling/couple_replacement_not_algebraic.esm",
        "error": "CoupleReplacementNotAlgebraicError",
        "code": "couple_replacement_not_algebraic",
        "reason": (
            "a `couple` replacement connector onto `Atm.CO2`, a state. `replacement` "
            "replaces an algebraic value (esm-spec \u00a710.3, libraries \u00a74.7.2; "
            "formal question Q-141), and a state's value is the integrator's."
        ),
    },
    {
        "fixture": "coupling/couple_replacement_implicit.esm",
        "error": "CoupleReplacementNotAlgebraicError",
        "code": "couple_replacement_not_algebraic",
        "reason": (
            "a `couple` replacement connector onto `Atm.c`, an unknown that occurs in the "
            "implicit equation `0 ~ c - k`. Which unknown an implicit equation determines cannot "
            "be read from its syntax, so adding `Atm.c ~ expression` could define `Atm.c` twice "
            "(esm-spec \u00a710.3, libraries \u00a74.7.2; formal question Q-148)."
        ),
    },
    *[
        {
            "fixture": f"coupling/compose_{case}.esm",
            "error": "ConflictingDerivativeError",
            "code": "conflicting_derivative",
            "reason": (
                f"the two equations of `A.w` do not write the same elements in the same loops: "
                f"{detail}. Their right-hand sides cannot be added element by element, and keeping "
                "both would give one variable two equations (esm-libraries-spec \u00a74.7.1 step 3)."
            ),
        }
        for case, detail in (
            ("per_cell_partial_range", "every element, and [2, 3]"),
            ("per_cell_whole_against_part", "`D(w)`, and [2, 3]"),
            ("per_cell_axis_order", "one in the order x, y, and one in the order y, x"),
            ("definitions_partial_range", "every element, and [2, 3]"),
            ("definitions_element", "`w`, and element 1"),
            ("definitions_shifted", "`index(w, k + 1)`, whose loop nothing gives"),
        )
    ],
    {
        "fixture": (
            "conformance/expression_templates/coupling_transform_mounted_receiver/"
            "unknown_definition.esm"
        ),
        "error": "ExpressionTemplateError",
        "code": "operator_unknown_definition",
        "reason": (
            "a coupling transform calls a definition the mounted component it feeds does not "
            "have (esm-spec \u00a710.4)."
        ),
    },
    {
        "fixture": "coupling/compose_translate_endpoint_unresolved.esm",
        "error": "OperatorComposeUnresolvedTranslateError",
        "code": "unresolved_scoped_ref",
        "reason": (
            "an `operator_compose` translate entry onto `ConflictingNamesSystem.nonexistent_var`, "
            "which the document declares nowhere. It used to be ignored, so the composition "
            "silently lacked the mapping its author wrote (esm-spec \u00a710.2, libraries "
            "\u00a74.7.1 step 2; formal question Q-154). Schema-valid, refused at FLATTEN."
        ),
    },
    {
        "fixture": "coupling/coupling_resolution_edge_cases.esm",
        "error": "VariableMapUnresolvedEndpointError",
        "reason": (
            "EDGE CASE 10 of this catalogue maps `SingleVariableSystem.x` onto "
            "`EmptySystem.nonexistent_param`, which the document declares nowhere. Every binding "
            "used to flatten it CLEANLY with the entry silently dropped: the substitution runs "
            "over a name nothing references and the promotion pops a key that is not there, so "
            "the flattened system is indistinguishable from one where the coupling applied and "
            "happened to have no effect. That is the failure mode issue #198 item 1 reports from "
            "the other end -- a target that keeps its declared default, and (when it is the "
            "SOURCE that resolves to nothing) consumers rewritten to a name no table binds, which "
            "reads NaN at run time rather than raising. Same placement rule as "
            "`couple_multiplicative_no_tendency`: schema-valid and structurally valid, refused at "
            "FLATTEN, so it lives in tests/coupling/ and not tests/invalid/."
        ),
    },
    {
        "fixture": "coupling/variable_map_transform_missing_from.esm",
        "error": "VariableMapTransformError",
        "code": "variable_map_transform_missing_from",
        "reason": (
            "the expression transform onto `Sink.F_in` is `2 * Sink.scale` and never reads the "
            "entry's `from`, `Src.F`. esm-spec \u00a710.4: the transform MUST reference `from`, the "
            "data-flow edge the entry declares. Refused at FLATTEN, so it lives in tests/coupling/."
        ),
    },
    {
        "fixture": "conformance/variable_map_data_fed/fixtures/scalar_source_onto_shaped_target.esm",
        "error": "VariableMapShapeConflictError",
        "reason": (
            "the data-fed `Met.K` declares `shape: []` and the `param_to_var` target `Box.F_k` "
            "is shaped [rec, x], so the rewritten equation reads `Met.K[1, i]`. esm-libraries-spec "
            "§4.7.3: the source survives with its own declaration, and `[]` declares a scalar "
            "buffer; only a source that declares NO shape takes the target's, so flatten refuses "
            "instead of reshaping it."
        ),
    },
    {
        "fixture": "conformance/variable_map_data_fed/fixtures/one_source_two_target_shapes.esm",
        "error": "VariableMapShapeConflictError",
        "reason": (
            "one data-fed source `Met.K[rec, x]` feeds `Box.F_k[rec, x]` and `Box.G_k[x]`. A "
            "source that declares a shape keeps it (esm-libraries-spec §4.7.3), so the edge "
            "onto `Box.G_k` is refused whichever coupling entry comes first."
        ),
    },
    {
        "fixture": "conformance/variable_map_data_fed/fixtures/shapeless_source_two_target_shapes.esm",
        "error": "VariableMapShapeConflictError",
        "reason": (
            "the data-fed `Met.K` declares no shape and feeds `Box.F_k[rec, x]` and `Box.G_k[x]`. "
            "A shapeless source takes the shape of the targets it replaces (esm-libraries-spec "
            "§4.7.3), so they must all declare the same one; otherwise the shape it gets would "
            "depend on coupling order."
        ),
    },
    {
        "fixture": "conformance/expression_templates/nonterminating_rewrite/fixture.esm",
        "error": "ExpressionTemplateError",
        "reason": (
            "rejected at LOAD with rewrite_rule_nonterminating (esm-spec "
            "§9.6.3), so it never reaches step 4. Recorded so a binding that "
            "reaches flatten with this document knows its rewrite fixpoint is "
            "wrong, not its flatten."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_gap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[9]"],
        "reason": (
            "`Rod.u` over `x` = [1, 10] is written by an interior stencil over [2, 8] and "
            "by its two ends, so no equation writes `u[9]`. esm-spec §4.9.4 (Q-149): the "
            "regions an arrayed unknown's equations write must cover its index space "
            "exactly once, so flatten refuses the gap with `equation_count_mismatch`."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_overlap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[9]"],
        "reason": (
            "`Rod.u` over `x` = [1, 10] is written by an interior stencil over [2, 9] and "
            "by equations for elements 1, 9 and 10, so `u[9]` is written twice. esm-spec "
            "§4.9.4 (Q-149): the regions must not overlap, so flatten refuses with "
            "`equation_count_mismatch`."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_gap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[2]"],
        "reason": (
            "`Rod.u` over `x` = [1, 10] is written over the stepped range [1, 2, 9] and at "
            "element 10, so no equation writes `u[2]`. esm-spec §4.9.4: the bounds and step "
            "are constants, so stepped regions are checked like unit-step ones."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_overlap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[1]"],
        "reason": (
            "`Rod.u` over `x` = [1, 10] is written over the stepped ranges [1, 2, 9] and "
            "[1, 3, 10], which both reach elements 1 and 7. esm-spec §4.9.4: the overlap is "
            "refused rather than one of the two equations kept."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_crossing.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[5]"],
        "reason": (
            "`Rod.u` is written over the stepped ranges [1, 2, 9] and [2, 3, 8], whose "
            "first elements and steps differ and which both reach element 5. The other "
            "elements are written once."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_outside.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[11]"],
        "reason": (
            "`Rod.u` over `x` = [1, 10] is written over the stepped range [1, 2, 11], whose "
            "last element is outside the declared extent."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_undeclared_gap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[2]"],
        "reason": (
            "`Rod.u` declares no shape and is written over the stepped range [1, 2, 9]. "
            "esm-spec §4.9.4: its elements run from the smallest index written to the "
            "largest, so no equation writes `u[2]`."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_long_gap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[30000]"],
        "reason": (
            "Three stepped ranges write all of a long axis but its last element. The cover "
            "is decided from starts, steps and counts, not by listing the elements."
        ),
    },
    {
        "fixture": "conformance/array_region_cover/fixtures/cover_stepped_long_overlap.esm",
        "error": "EquationCountMismatchError",
        "code": "equation_count_mismatch",
        "names": ["Rod.u[29999]"],
        "reason": (
            "Three stepped ranges write a long axis exactly once, and a fourth equation "
            "writes one of its elements again."
        ),
    },
    {
        "fixture": "conformance/flatten/fixtures/undefined_bound_reference.esm",
        "error": "StructuralValidationError",
        "code": "undefined_variable",
        "reason": (
            "`M.x`'s expression `ub` reads `nothere`, which nothing declares. A reference in "
            "a bound, an `update` field or an equation that resolves nowhere is "
            "`undefined_variable` (esm-spec §4.6, §6.3.2); a binding refuses it at load or "
            "at flatten, never emitting the dangling name."
        ),
    },
    {
        "fixture": "conformance/flatten/fixtures/undefined_subsystem_bound_reference.esm",
        "error": "StructuralValidationError",
        "code": "undefined_variable",
        "reason": (
            "`M.Sub.v`'s bound reads the bare `vmax`, which only the parent `M` declares. A "
            "bound is read in the declaring component (esm-spec §4.6), so it resolves "
            "nowhere: `undefined_variable`, not a dangling `M.Sub.vmax`."
        ),
    },
    {
        "fixture": "conformance/flatten/fixtures/undefined_equation_reference.esm",
        "error": "StructuralValidationError",
        "code": "undefined_variable",
        "reason": (
            "A top-level equation reads `nothere`, which nothing declares: "
            "`undefined_variable` (esm-spec §4.6), at load or at flatten."
        ),
    },
    {
        "fixture": "invalid/conflicting_derivative.esm",
        "error": "ConflictingDerivativeError",
        "reason": (
            "`Loss` writes `D(Chem.O3)`, a species reaction R1 consumes, and no coupling sums "
            "the two (esm-libraries-spec §4.7.5, conflict detection)."
        ),
    },
    {
        "fixture": "invalid/conflicting_derivative_separate_composes.esm",
        "error": "ConflictingDerivativeError",
        "reason": (
            "`Loss` and `Chem` are named by two different `operator_compose` entries, so no "
            "entry names both and none exempts the pair (esm-libraries-spec §4.7.5)."
        ),
    },
    {
        "fixture": "valid/two_components_define_one_unknown.esm",
        "error": "ConflictingDerivativeError",
        "reason": (
            "`Mini` holds `D(Other.x) ~ 1` and `Other` holds `D(x) ~ 2`, and no coupling adds "
            "the two (esm-libraries-spec §4.7.6.10). Each model has as many equations as "
            "unknowns, so validate accepts the document (esm-spec §4.9.4, item 1): it is "
            "refused at FLATTEN, and lives in tests/valid/."
        ),
    },
]

# Tiers requested for this corpus that no fixture in the shared tree supports.
# Named rather than silently dropped.
UNCOVERED_TIERS: list[dict[str, str]] = []


# --- recording ---------------------------------------------------------------


def _expr(value):
    """An expression as `canonicalize_document` writes it (API_SPEC §5.4)."""
    if not isinstance(value, (str, int, float)):
        value = _serialize_expression(value)
    return canonicalize_document(value)


def _scalar(value):
    """A default / literal in a JSON-safe, language-neutral form."""
    if isinstance(value, ExprNode):
        return {"expr": _expr(value)}
    if isinstance(value, (list, tuple)):
        return [_scalar(v) for v in value]
    return value


def _update_kinds(update) -> list[str]:
    """The ordered `update.kind` tags of a variable, `[]` when it has none.

    The KIND is what the §6.3.1 parameter partition turns on and what every
    binding spells identically; the per-kind payload slots (`times`, `when`,
    `from`, `handler`) are deliberately not recorded, so the corpus does not
    pin a wire detail it is not the contract for.
    """
    if update is None:
        return []
    rules = update if isinstance(update, (list, tuple)) else [update]
    return [
        getattr(r, "kind", None) or (r.get("kind") if isinstance(r, dict) else None) for r in rules
    ]


def _bound(value):
    """A flattened bound: null when absent, the number, or the flattened
    reference (a namespaced name, or a scaled replacement) in canonical JSON."""
    if value is None or (isinstance(value, (int, float)) and not isinstance(value, bool)):
        return value
    return _expr(value)


def _variable_record(var) -> dict:
    """One flattened variable, with the metadata step 4 requires it to carry."""
    dist = var.distribution
    return {
        "name": var.name,
        "role": var.type,
        "units": var.units,
        "default": _scalar(var.default),
        "shape": list(var.shape) if var.shape else None,
        "update_kinds": _update_kinds(var.update),
        "distribution_kind": getattr(dist, "kind", None) if dist is not None else None,
        "lb": _bound(var.lb),
        "ub": _bound(var.ub),
        "source_system": var.source_system,
    }


def _variable_map(m) -> list[dict]:
    return [_variable_record(v) for v in m.values()]


def _event_record(ev) -> dict:
    return {
        "name": getattr(ev, "name", None),
        "conditions": [_expr(c) for c in (getattr(ev, "conditions", None) or [])],
        "affects": [
            {"lhs": _expr(a.lhs), "rhs": _expr(a.rhs)} for a in (getattr(ev, "affects", None) or [])
        ],
    }


def _record(flat) -> dict:
    """The whole step-4 normative field set, language-neutral."""
    return {
        "system_kind": flat.system_kind,
        "independent_variables": list(flat.independent_variables),
        "state_variables": _variable_map(flat.state_variables),
        "parameters": _variable_map(flat.parameters),
        "observed_variables": _variable_map(flat.observed_variables),
        "algebraic_variables": [v.name for v in flat.algebraic_variables.values()],
        "brownian_parameters": [v.name for v in flat.brownian_parameters.values()],
        "discrete_parameters": [v.name for v in flat.discrete_parameters.values()],
        "equation_count": len(flat.equations),
        "equations": [
            {
                "lhs": _expr(eq.lhs),
                "rhs": _expr(eq.rhs),
                "source_system": eq.source_system,
                "contributions": [
                    {"rhs": _expr(c.expr), "origins": [o.to_json() for o in c.origins]}
                    for c in eq.contributions
                ],
            }
            for eq in flat.equations
        ],
        "continuous_events": [_event_record(e) for e in flat.continuous_events],
        "discrete_events": [_event_record(e) for e in flat.discrete_events],
        "domain": None
        if flat.domain is None
        else {
            "independent_variable": getattr(flat.domain, "independent_variable", None),
            "element_type": getattr(flat.domain, "element_type", None),
            "array_type": getattr(flat.domain, "array_type", None),
        },
        "metadata": {
            "source_systems": list(flat.metadata.source_systems),
            "coupling_rules": list(flat.metadata.coupling_rules),
            "operator_applies": list(flat.metadata.operator_applies),
            "callbacks": list(flat.metadata.callbacks),
        },
        "index_sets": list(flat.index_sets),
        "template_registry": list(flat.template_registry),
        "field_ics": [{"state": s, "expr": _expr(e)} for s, e in flat.field_ics],
        "loader_fields": [
            {
                "name": lf.name,
                "owner": lf.owner,
                "source": lf.subkey,
                "file_variable": lf.var,
                "cadence": lf.cadence,
            }
            for lf in flat.loader_fields
        ],
        "lifted_shapes": {k: list(v) for k, v in sorted(flat.lifted_shapes.items())},
    }


# --- self-assertions ---------------------------------------------------------


def _is_subsequence(sub: list[str], whole: list[str]) -> bool:
    it = iter(whole)
    return all(any(x == y for y in it) for x in sub)


def _check(case_id: str, rec: dict) -> None:
    names = lambda key: [v["name"] for v in rec[key]]  # noqa: E731

    parameters = names("parameters")
    brownian = rec["brownian_parameters"]
    discrete = rec["discrete_parameters"]

    # 1. The §6.3.1 partition: a wiener-updated entry IS a parameter. Rust and
    #    TypeScript drop it from `parameters`, which makes the parameter
    #    vector's LENGTH depend on whether the model is stochastic and leaves
    #    the four sets partitioning nothing.
    missing = (set(brownian) | set(discrete)) - set(parameters)
    if missing:
        raise AssertionError(
            f"{case_id}: brownian|discrete is not a subset of parameters; "
            f"missing from `parameters`: {sorted(missing)}"
        )
    # 2. ... and the two subsets do not overlap.
    both = set(brownian) & set(discrete)
    if both:
        raise AssertionError(f"{case_id}: {sorted(both)} is both brownian and discrete")

    # 3. An algebraic unknown is an unknown.
    unknowns = set(names("state_variables")) | set(names("observed_variables"))
    stray = set(rec["algebraic_variables"]) - unknowns
    if stray:
        raise AssertionError(
            f"{case_id}: algebraic_variables not among the unknowns: {sorted(stray)}"
        )

    # 4. Document order: a subset's order is its parent's order, restricted.
    #    This is the only form of the ordering rule a corpus can check without
    #    re-reading the source document, and it is enough to reject sorting.
    for label, subset, parent in (
        ("brownian_parameters", brownian, parameters),
        ("discrete_parameters", discrete, parameters),
        (
            "algebraic_variables",
            rec["algebraic_variables"],
            names("state_variables") + names("observed_variables"),
        ),
    ):
        if not _is_subsequence(subset, parent):
            raise AssertionError(
                f"{case_id}: {label} is not in document order relative to its "
                f"parent map: {subset} vs {parent}"
            )

    # 5. §6.3.1's system_kind derivation tests brownian FIRST.
    if rec["system_kind"] not in SYSTEM_KINDS:
        raise AssertionError(f"{case_id}: unknown system_kind {rec['system_kind']!r}")
    if brownian and rec["system_kind"] != "sde":
        raise AssertionError(
            f"{case_id}: brownian parameters {brownian} but system_kind is "
            f"{rec['system_kind']!r}; §6.3.1 row 1 makes it 'sde'"
        )

    # 6. The count is the count.
    if rec["equation_count"] != len(rec["equations"]):
        raise AssertionError(f"{case_id}: equation_count disagrees with equations")

    # 7. Dual membership is for the ARRAYED observed only. §4.7.5 step 4 says a
    #    scalar observed "is eliminated by substitution and is NOT in
    #    `state_variables`", so a shapeless name in both maps means the oracle
    #    filed an inlineable observed in the solved-for vector. One defined through
    #    an indexed left-hand side is arrayed whether or not it declares a shape.
    shapes = {v["name"]: v["shape"] for v in rec["state_variables"]}
    sides = [eq["lhs"] for eq in rec["equations"] if isinstance(eq["lhs"], dict)]
    bodies = [lhs["expr"] if lhs["op"] == "faq" else lhs for lhs in sides]
    indexed = {body["args"][0] for body in bodies if body["op"] == "index"}
    for v in rec["observed_variables"]:
        if v["name"] in shapes and not shapes[v["name"]] and v["name"] not in indexed:
            raise AssertionError(
                f"{case_id}: {v['name']} is in both state_variables and "
                f"observed_variables but is a scalar; only an ARRAYED "
                f"observed materializes into a buffer (§4.7.5 step 4)"
            )

    # 9. Per-term provenance: a contribution list per equation, origins
    #    non-empty, one-keyed, and deduplicated.
    for eq in rec["equations"]:
        contributions = eq["contributions"]
        if not contributions:
            raise AssertionError(f"{case_id}: {eq['lhs']} records no contributions")
        for c in contributions:
            origins = c["origins"]
            if not origins:
                raise AssertionError(f"{case_id}: {eq['lhs']}: a contribution has no origin")
            if any(len(o) != 1 or not ({"component", "coupling"} & set(o)) for o in origins):
                raise AssertionError(f"{case_id}: {eq['lhs']}: malformed origin in {origins}")
            if len({json.dumps(o, sort_keys=True) for o in origins}) != len(origins):
                raise AssertionError(f"{case_id}: {eq['lhs']}: repeated origin in {origins}")


# --- build -------------------------------------------------------------------


_EXPR_KEYS = {"lhs", "rhs", "expr", "lb", "ub", "conditions"}


def _dump(corpus) -> str:
    """The corpus, indented, with each expression object on one line: an
    expression tree pretty-printed is mostly indentation."""
    compact = []

    def mark(v, key=None):
        if key in _EXPR_KEYS:
            if isinstance(v, dict):
                compact.append(v)
                return f"\x00{len(compact) - 1}"
            if key == "conditions" and isinstance(v, list):
                return [mark(c, "expr") for c in v]
            return v
        if isinstance(v, dict):
            return {k: mark(x, k) for k, x in v.items()}
        if isinstance(v, list):
            return [mark(x) for x in v]
        return v

    text = json.dumps(mark(corpus), indent=2, ensure_ascii=False)
    return re.sub(
        r'"\\u0000(\d+)"',
        lambda m: json.dumps(compact[int(m.group(1))], ensure_ascii=False, separators=(", ", ": ")),
        text,
    )


def main() -> int:
    cases = []
    for tier, case_id, rel in CASES:
        path = os.path.join(ROOT, "tests", rel)
        if not os.path.isfile(path):
            raise SystemExit(f"fixture not found: {rel}")
        rec = _record(flatten(load_path(path)))
        # 7. Determinism: the oracle run twice must agree with itself before it
        #    may ask four other bindings to agree with it.
        again = _record(flatten(load_path(path)))
        if json.dumps(rec, sort_keys=True) != json.dumps(again, sort_keys=True):
            raise SystemExit(f"{case_id}: flatten is not deterministic")
        _check(case_id, rec)
        cases.append({"id": case_id, "tier": tier, "fixture": rel, **rec})

    for entry in REFUSALS:
        path = os.path.join(ROOT, "tests", entry["fixture"])
        if not os.path.isfile(path):
            raise SystemExit(f"refusal fixture not found: {entry['fixture']}")
        try:
            flatten(load_path(path))
        except Exception as exc:  # noqa: BLE001 - the class name is the contract
            actual = type(exc).__name__
            if actual != entry["error"]:
                raise SystemExit(
                    f"{entry['fixture']}: expected {entry['error']}, got {actual}"
                ) from exc
            # A load-time structural refusal carries its codes on its findings.
            codes = {getattr(exc, "code", None)} | {
                finding[0] for finding in getattr(exc, "findings", None) or []
            }
            if "code" in entry and entry["code"] not in codes:
                raise SystemExit(
                    f"{entry['fixture']}: expected code {entry['code']}, got {codes}"
                ) from exc
            missing = [name for name in entry.get("names", []) if name not in str(exc)]
            if missing:
                raise SystemExit(f"{entry['fixture']}: {exc} does not name {missing}") from exc
        else:
            raise SystemExit(f"{entry['fixture']}: expected the oracle to refuse it")

    corpus = {
        "$comment": (
            "Cross-language `flatten` conformance corpus. GENERATED by "
            "scripts/generate-flatten-corpus.py from the Python oracle - do not "
            "hand-edit. Each case pins the canonical FlattenedSystem field set of "
            "esm-libraries-spec §4.7.5 step 4 for one shared fixture: the ordered "
            "contents of every map, the per-variable metadata (units, default, "
            "shape, update kinds, distribution kind, and the bounds `lb` / `ub`: "
            "null when absent, the number, or the flattened reference - "
            'esm-libraries-spec §4.7.5, "Bounds follow the '
            'renaming"), every equation, and the derived system_kind. '
            "ORDER IS PART OF THE CONTRACT "
            "- a parameter vector is positional, so a binding that sorts or uses "
            "map-iteration order is non-conforming. The parameter subsets "
            "brownian_parameters / discrete_parameters PARTITION `parameters` "
            "(esm-spec §6.3.1); they are recorded as name lists because their full "
            "metadata is already in `parameters`, where each MUST also appear. "
            "`state_variables` and `observed_variables` are NOT a partition: "
            "`state_variables` is the solved-for vector and `observed_variables` "
            "is the §6.3.1 classification, so an ARRAYED observed - one an "
            "indexed LHS defines, which materializes into a buffer rather than "
            "being inlined - appears in BOTH, carrying the role `observed` in "
            "each (issue #270). "
            "Each equation's `contributions` is its per-term provenance "
            "(esm-libraries-spec §4.7.5): the ordered summands whose LEFT-FOLD sum "
            "is the right-hand side (the `faq` body for a pointwise-lifted "
            "equation), each carrying its origins, "
            '`{"component": <dotted path>}` or `{"coupling": <0-based index into '
            "the coupling sequence after coupling_import expansion>}`. Compared "
            "exactly and in order. "
            "A pointwise-lifted state (a key of `lifted_shapes`) carries the "
            "lift's index sets as its `shape`, and its lifted `faq` ranges read "
            '`{"from": <index set>}` '
            '(esm-libraries-spec §4.7.5, "Pointwise lift: index sets"). '
            "Every expression (an equation side, a summand, an event condition or "
            "affect side, a bound or default that is an expression, a field initial "
            "condition) is as `canonicalize_document` writes it (API_SPEC §5.4) and compares as "
            "a JSON value with every number in its canonical kind (§5.5.3.1). "
            "Entries in `refusals` must be rejected, with the named error type and, "
            "where an entry names a `code`, with that diagnostic code; the message "
            "contains each of its `names`."
        ),
        "oracle": "earthsci_ast.flatten (pkg/earthsci-ast-py)",
        "spec": "esm-libraries-spec §4.7.5 step 4; esm-spec §6.3.1",
        "expression_form": "canonicalize_document (API_SPEC §5.4)",
        "cases": cases,
        "refusals": REFUSALS,
        "uncovered_tiers": UNCOVERED_TIERS,
    }

    os.makedirs(OUT_DIR, exist_ok=True)
    out = os.path.join(OUT_DIR, "cases.json")
    with open(out, "w", encoding="utf-8") as fh:
        fh.write(_dump(corpus) + "\n")

    tiers: dict[str, int] = {}
    for c in cases:
        tiers[c["tier"]] = tiers.get(c["tier"], 0) + 1
    print(f"cases: {len(cases)}")
    for tier in sorted(tiers):
        print(f"  {tier}: {tiers[tier]}")
    print(f"refusals: {len(REFUSALS)}")
    print(f"uncovered tiers: {len(UNCOVERED_TIERS)}")
    print(f"-> {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
