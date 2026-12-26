"""``save(load(F))`` compared against **F itself**, over the shared corpus.

The existing round-trip checks cannot see a dropped field. The cross-binding
harness (``tests/conformance/round_trip/``) compares pass 2 against pass 3, and
``test_roundtrip.py`` asserts ``data2 == data3`` on hand-written inline literals
— the same shape. A serializer that silently forgets ``metadata.license`` is
perfectly idempotent about forgetting it, so both stay green. An empirical sweep
of ``save(load(F))`` against the ORIGINAL found 51 of the 94 ``tests/valid``
fixtures differing, one of which (``Parameter.update``) changed computed results
rather than merely losing annotation: an ``update`` block is the only channel
binding a parameter to a data source (esm-spec §5.4), so dropping it turned a
data-driven parameter into a constant.

This module closes that hole with the comparison the others cannot make.

Two tests, deliberately different in shape:

``test_save_load_reproduces_the_original``
    Full equality against the source document or its expected resolved form.
    Other transforming fixtures are NAMED with their reason (never
    glob-matched), so a new drop cannot hide by resembling one of them.

``test_no_fixture_loses_a_restored_field``
    Runs over ALL 94 fixtures, including the transforming ones, and asserts only
    that no key in the restored set disappears anywhere in the document. This is
    the half that still guards a fixture excluded above.
"""

from __future__ import annotations

import json
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from conftest import VALID_DIR, load_fixture

import earthsci_ast as ea
from earthsci_ast.parse import rewrite_old_spellings

# ---------------------------------------------------------------------------
# Fixtures whose load applies a transform the spec REQUIRES or explicitly
# permits, so `save(load(F)) == F` is the WRONG assertion for them. Named, never
# globbed: an entry states the exact transform, so the list cannot silently
# absorb an unrelated regression. Every one of these is verified below to
# actually differ — an entry that starts round-tripping cleanly is a stale
# exclusion and fails the test.
# ---------------------------------------------------------------------------
_CALL_REWRITE = (
    "a call spelled as an operator and a node a `match` rule rewrote are saved as "
    "references (esm-spec §9.6.4 rule 3), a rule nothing applied is dropped "
    "(rule 5), and old spellings are saved as the new ones (§9.6.12)"
)
_METAPARAMETER_FOLDING = "metaparameter folding on emit (esm-spec §9.7.6)"
_STDLIB_TEMPLATE_IMPORT = (
    "`expression_template_imports` of an `esm:std/...` library is consumed at "
    "load and the imported definitions the component uses join its `operators`, "
    "the same transform as template_import_minimal.esm (esm-spec §9.6.4 rule 5)"
)
_SUBSYSTEM_REF_RESOLUTION = (
    "subsystem `ref` resolution: the {ref} mount is replaced in place by the "
    "instantiated component (esm-spec §4.7)"
)
_EMPTY_EVENT_ARRAY = (
    "an empty `discrete_events` / `continuous_events` array is omitted on "
    "re-emit — explicitly allowed (tests/conformance/README.md: 'Optional / "
    "default-valued fields may be omitted on re-emit')"
)
# The seven `cadence/**` fixtures were excused here as `_EXPECT_CADENCE`, on the
# reading that Julia and Rust dropped the annotation too and only Go carried it,
# making the split a cross-binding question rather than a Python defect. That
# reading has been settled the other way: `expect_cadence` is AUTHORED content
# that all five bindings must round-trip, and Julia, Rust and Python now carry
# it. The excuse is gone, and those seven documents — the tier that exists to
# pin the §5.7 partition contract, with an assertion on every meaningful node —
# are held to full equality with everything else.

TRANSFORMING_FIXTURES: dict[str, str] = {
    "nonlinear_isorropia_shape.esm": (
        "the deprecated `initialization_equations` of a model with no time "
        "derivative are read as `guesses` entries, an existing entry kept, and "
        "the field does not survive into the emitted document (esm-spec §11.4.4)"
    ),
    "data_source_relative_url.esm": (
        "a scheme-less `source.url_template` is a filesystem path, and a "
        "relative one resolves at load against the directory of the file that "
        "declared it (esm-spec §8.2.1) -- the same base and the same timing "
        "rule §4.7 fixes for a `ref` -- so the emitted template is the resolved "
        "absolute `file://` URL. Machine-specific by nature, which is why the "
        "resolved values are pinned as repo-relative paths in "
        "tests/conformance/data_source_url/manifest.json (CONFORMANCE_SPEC "
        "§5.22) rather than as a golden here"
    ),
    "advection_reaction_loaded_ic_bc.esm": _CALL_REWRITE,
    "bare_index_definition_called.esm": _CALL_REWRITE,
    "derivative_trailing_boundary_operands.esm": _CALL_REWRITE,
    "expression_templates_arrhenius.esm": _CALL_REWRITE,
    "units_const_declared.esm": _CALL_REWRITE,
    "template_import_minimal.esm": (
        "`expression_template_imports` is consumed at load and the imported "
        "definitions the component uses join its `operators` (esm-spec §9.6.4 rule 5)"
    ),
    "cadence/pure_topology.esm": _STDLIB_TEMPLATE_IMPORT,
    "faq/edge_enumeration_area_eff.esm": _STDLIB_TEMPLATE_IMPORT,
    "faq/nearest_generator_argmin.esm": _STDLIB_TEMPLATE_IMPORT,
    "faq/nearest_generator_centroid.esm": _STDLIB_TEMPLATE_IMPORT,
    "faq/skolem_distinct_rank.esm": _STDLIB_TEMPLATE_IMPORT,
    "geometry/bin_skolem_spatial_join.esm": _STDLIB_TEMPLATE_IMPORT,
    "geometry/conservative_regrid_assembly.esm": _STDLIB_TEMPLATE_IMPORT,
    "geometry/polygon_intersection_area_padded_ring.esm": _STDLIB_TEMPLATE_IMPORT,
    "geometry/polygon_intersection_area_planar.esm": _STDLIB_TEMPLATE_IMPORT,
    "wildfire_atmosphere_ocean.esm": _STDLIB_TEMPLATE_IMPORT,
    "template_import_faq_axis.esm": (
        "`expression_template_imports` is consumed at load and the imported "
        "`lev` axis merges into the document's `index_sets` (esm-spec §9.7.5)"
    ),
    "data_sources_ingest_and_select.esm": _METAPARAMETER_FOLDING,
    "index_set_size_zero_folded.esm": _METAPARAMETER_FOLDING,
    "makearray_empty_region_min_extent.esm": _METAPARAMETER_FOLDING,
    "enums_categorical_lookup.esm": (
        "`enum` nodes are lowered to `const` against the document's top-level "
        "`enums` block at load (esm-spec §9.3)"
    ),
    "enums_zero_and_negative.esm": (
        "`enum` nodes are lowered to `const` against the document's top-level "
        "`enums` block at load (esm-spec §9.3)"
    ),
    "enums_symbol_template_binding.esm": (
        "the template call spelling the enum symbol is expanded (esm-spec §9.6.4 "
        "rule 3) and its `enum` node lowered to `const` at load (esm-spec §9.3)"
    ),
    "lib_solar_subsystem_inclusion.esm": _SUBSYSTEM_REF_RESOLUTION,
    "subsystem_index_set_merge.esm": (
        _SUBSYSTEM_REF_RESOLUTION
        + ", plus the referenced file's top-level `index_sets` merging into the "
        "importing document's registry"
    ),
    "mount_rename_two_columns.esm": (
        _SUBSYSTEM_REF_RESOLUTION
        + ", plus the referenced files' top-level `index_sets` merging into the "
        "importing document's registry -- one of them through a mount-edge "
        "`index_set_rename`, which is a load-time construct consumed at the "
        "edge (esm-spec 4.7 'Mount-edge index-set renaming', Round trip)"
    ),
    "mount_rename_two_columns_toplevel.esm": (
        "the same load-time transform as its `subsystems.<k>` twin above, at the "
        "top-level `models.<k>` mount form: each referenced component is spliced "
        "in under its mount key and the edge -- `ref` and `index_set_rename` "
        "alike -- is consumed at load (esm-spec 4.7 'Two mount forms, one "
        "mechanism', Round trip)"
    ),
    "mount_chain_inner.esm": (
        "a one-model ASSEMBLY: its single `models.<k>` is itself a mount edge, "
        "consumed at load (esm-spec 4.7 'Two mount forms, one mechanism')"
    ),
    "mount_chain_outer.esm": (
        "an assembly mounting an assembly -- the mount form composes with itself, "
        "so BOTH edges are consumed at load and neither survives the round trip "
        "(esm-spec 4.7 'Two mount forms, one mechanism')"
    ),
    "mount_chain_via_subsystem.esm": (
        "the same assembly-of-an-assembly reached at the `subsystems.<k>` "
        "attachment point; which point mounted a file does not change what it is, "
        "so its own top-level edge is consumed at load just the same "
        "(esm-spec 4.7 'Two mount forms, one mechanism')"
    ),
    "toplevel_ref_index_set_merge.esm": (
        "the top-level `models.<k>` twin of subsystem_index_set_merge.esm: the "
        "referenced component is spliced in under its mount key and its "
        "top-level `index_sets` merge into the importing document's registry "
        "(esm-spec 4.7 'Two mount forms, one mechanism')"
    ),
    "toplevel_ref_metaparameter_axis.esm": (
        "a top-level `models.<k>` mount consumed at load, whose leaf axis sized "
        "by the leaf's own metaparameter merges folded (esm-spec 4.7, 9.7.6)"
    ),
    "toplevel_ref_metaparameter_axis_lib.esm": _METAPARAMETER_FOLDING,
    "units_mount_subsystem_consistent.esm": _SUBSYSTEM_REF_RESOLUTION,
    "mounted_operator_application.esm": _SUBSYSTEM_REF_RESOLUTION,
    "version_gate_older_mounts_newer.esm": _SUBSYSTEM_REF_RESOLUTION,
    "units_array_mount_index_faq_consistent.esm": (
        "a top-level `models.<k>` mount consumed at load: the referenced "
        "component is spliced in under its mount key and its index sets merge "
        "(esm-spec 4.7)"
    ),
    "units_mount_toplevel_consistent.esm": (
        "a top-level `models.<k>` mount consumed at load: the referenced "
        "component is spliced in under its mount key (esm-spec 4.7)"
    ),
    "mount_forwarded_axis_column.esm": (
        "`expression_template_imports` is consumed at load and the imported "
        "library's axis, sized by the forwarded metaparameter, merges folded "
        "into this document's registry (esm-spec 9.7.5, 9.7.6)"
    ),
    "mount_forwarded_axis_nested.esm": (
        _SUBSYSTEM_REF_RESOLUTION + ", plus the referenced file's axis merging into the importing "
        "document's registry"
    ),
    "mount_forwarded_axis_nested_4.esm": (
        _SUBSYSTEM_REF_RESOLUTION
        + ", with the edge's `bindings` consumed at the edge and the referenced "
        "file's axis merging at the bound size"
    ),
    "mount_forwarded_axis_toplevel_beside_nested.esm": (
        "a top-level `models.<k>` mount beside a nested `subsystems.<k>` mount "
        "of the same component: both edges are consumed at load and the two "
        "contributions of the axis merge into one registry entry (esm-spec 4.7)"
    ),
    "events_discrete_periodic.esm": _EMPTY_EVENT_ARRAY,
    "events_discrete_preset_times.esm": _EMPTY_EVENT_ARRAY,
    "full_coupled.esm": _EMPTY_EVENT_ARRAY,
    "full_model_specification.esm": _EMPTY_EVENT_ARRAY,
    "tests_analyses_comprehensive.esm": (
        "the inline multi-series shorthand `y: [a, b]` is emitted in its "
        "desugared `y: a` + `series: [...]` form; esm-spec §6.7.4 states the two "
        "spellings ARE equivalent, and the round-trip contract permits "
        "normalization"
    ),
}

# ---------------------------------------------------------------------------
# Wire keys that MUST survive `load -> save` wherever they appear. Each was a
# measured drop against the corpus, or (the last four) a schema field with no
# corpus coverage that the Python-local fixtures below exercise instead.
# ---------------------------------------------------------------------------
RESTORED_KEYS: frozenset[str] = frozenset(
    {
        "reference",  # Model / ReactionSystem / Reaction
        "license",  # Metadata
        "notes",  # Reference
        "update",  # Parameter (a data binding, not an annotation)
        "distribution",  # Parameter
        "reinitialize",  # DiscreteEvent (an EXPLICIT false is not absence)
        "initial_offset",  # DiscreteEventTrigger (periodic)
        "coordinates",  # top-level registry
        "lifting",  # coupling[] (variable_map / couple / operator_compose)
        # ExpressionNode author annotations. `expect_cadence` guards the whole
        # §5.7 partition contract (CONFORMANCE_SPEC.md §5.7.6 rule 3) and is
        # corpus-covered by `cadence/**`; `attrs` carries an OPEN
        # rewrite-target op's scheme parameters (esm-spec §4.2) and has NO
        # corpus coverage in any binding, so the package-local documents below
        # are what exercise it.
        "expect_cadence",
        "attrs",
        "x_esd",  # Metadata — normatively preserve-verbatim
        "system_class",  # Metadata
        "dae_info",  # Metadata
        "discretized_from",  # Metadata
    }
)

# `shape` is restored on `Parameter` but is NOT in RESTORED_KEYS: an expression
# node also carries a `shape`, and eager template expansion legitimately
# replaces whole nodes, so a document-wide "never drop `shape`" rule would fire
# on a sanctioned rewrite. Parameter shape is covered by the full-equality test.


def _corpus() -> list[Path]:
    return sorted(VALID_DIR.rglob("*.esm"))


def _rel(path: Path) -> str:
    return path.relative_to(VALID_DIR).as_posix()


def _reemit(path: Path) -> dict:
    """``save(load(F))``, back as parsed JSON."""
    return json.loads(ea.to_json(ea.load_path(path)))


def _dropped_keys(original: Any, reemitted: Any, path: str = "") -> Iterator[tuple[str, str]]:
    """Yield ``(wire_key, json_path)`` for every mapping key present in
    ``original`` and absent from ``reemitted``, recursively."""
    if isinstance(original, dict) and isinstance(reemitted, dict):
        for key, value in original.items():
            here = f"{path}.{key}"
            if key not in reemitted:
                yield key, here
            else:
                yield from _dropped_keys(value, reemitted[key], here)
    elif isinstance(original, list) and isinstance(reemitted, list):
        for i, (a, b) in enumerate(zip(original, reemitted)):
            yield from _dropped_keys(a, b, f"{path}[{i}]")


@pytest.mark.parametrize("fixture", _corpus(), ids=_rel)
def test_save_load_reproduces_the_original(fixture: Path) -> None:
    """Compare emitted JSON with the expected document in current ESM spellings.

    Fixtures listed in TRANSFORMING_FIXTURES must still differ from their
    source, so a stale entry also fails the test.
    """
    name = _rel(fixture)
    expected = load_fixture(fixture)
    if name == "mount_binds_open_metaparameter.esm":
        # Loading consumes the ref and edge bindings and inlines the model (esm-spec §4.7).
        subsystems = expected["models"]["Root"]["subsystems"]
        leaf = load_fixture(fixture.parent / subsystems["C"]["ref"])
        subsystems["C"] = leaf["models"]["M"]
    rewrite_old_spellings(expected)
    reemitted = _reemit(fixture)
    reason = TRANSFORMING_FIXTURES.get(name)

    if reason is None:
        assert reemitted == expected, (
            f"{name}: re-emit differs from the expected document. Check for fields "
            "being dropped or invented, or for a spec-required load-time transform."
        )
    else:
        assert reemitted != expected, (
            f"{name} now round-trips exactly, but is excluded as: {reason}. "
            f"Remove its TRANSFORMING_FIXTURES entry."
        )


@pytest.mark.parametrize("fixture", _corpus(), ids=_rel)
def test_no_fixture_loses_a_restored_field(fixture: Path) -> None:
    """No document in the corpus — transforming ones included — may lose a key
    from :data:`RESTORED_KEYS` anywhere in its tree."""
    original = json.loads(fixture.read_text(encoding="utf-8"))
    lost = [
        where for key, where in _dropped_keys(original, _reemit(fixture)) if key in RESTORED_KEYS
    ]
    assert not lost, f"{_rel(fixture)} dropped restored field(s) at: {lost}"


def test_every_transforming_fixture_exists() -> None:
    """The exclusion list names real files — a renamed fixture must not leave a
    dead entry silently excusing nothing."""
    present = {_rel(p) for p in _corpus()}
    assert not (set(TRANSFORMING_FIXTURES) - present)


# ---------------------------------------------------------------------------
# Schema fields with NO coverage anywhere in tests/valid. The shared corpus is
# owned by another work-stream (and four bindings read it), so these live here
# as package-local documents rather than as new corpus fixtures.
# ---------------------------------------------------------------------------

_METADATA_ONLY_FIELDS = {
    "esm": "1.0.0",
    "metadata": {
        "name": "MetadataPassthrough",
        "license": "AGPL-3.0-or-later",
        "system_class": "dae",
        "dae_info": {"algebraic_equation_count": 1, "per_model": {"M": 1}},
        "discretized_from": {"name": "SourceDocument"},
        # The schema's description is normative: "core tooling MUST NOT assign
        # meaning to them and MUST preserve them across parse -> emit like any
        # other metadata field." Deliberately nested and heterogeneous.
        "x_esd": {
            "catalog": "EarthSciDiscretizations",
            "version": 3,
            "rules": [{"id": "upwind", "order": 1}, {"id": "central", "order": 2}],
            "pushdown": {"applied": True},
        },
        "references": [{"citation": "Doe 2020", "notes": "the only field here"}],
    },
    "models": {
        "M": {
            "variables": {"x": {"type": "unknown", "units": "m"}},
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 1.0}],
            "reference": {"notes": "a component reference carrying only notes"},
        }
    },
}

_PARAMETER_VALUE_MACHINERY = {
    "esm": "1.0.0",
    "metadata": {"name": "ParameterValueMachinery"},
    "reaction_systems": {
        "chem": {
            "species": {"A": {"units": "ppb", "default": 1.0}},
            "parameters": {
                # `distribution` is mutually exclusive with `default`: with no
                # `update` the value is sampled once at setup and held for the
                # run. No corpus fixture puts one on a reaction-system parameter.
                # (`Parameter.update` and `Parameter.shape` ARE corpus-covered —
                # e.g. reaction_system_only.esm's `kind: data` photolysis rates.)
                "k": {
                    "units": "s^-1",
                    "description": "drawn, not fixed",
                    "distribution": {"kind": "normal", "mean": 0.5, "std": 0.1},
                },
                "T": {"units": "K", "default": 298.0, "shape": []},
            },
            "reactions": [
                {
                    "id": "R1",
                    "substrates": [{"species": "A", "stoichiometry": 1}],
                    "products": None,
                    "rate": "k",
                    "reference": {"citation": "Smith 1999", "notes": "per-reaction"},
                }
            ],
            "reference": {"notes": "a reaction-system reference"},
        }
    },
}


# An OPEN rewrite-target op (esm-spec §4.2) carries its SCHEME PARAMETERS in
# `attrs` rather than in dedicated schema slots — the whole configuration of
# `godunov_hamiltonian` below lives there. Nothing in `tests/valid` uses the
# field, in any binding, which is exactly why nothing caught Python and Julia
# dropping it on load: the op re-emitted as a bare `godunov_hamiltonian(phi)`
# with its configuration gone. This document declares no rewrite rule, so the op
# survives load (§4.2 makes loading permissive about an unlowered rewrite-target
# op) and the node must come back with `attrs` intact.
_OPEN_OP_ATTRS = {
    "esm": "1.0.0",
    "metadata": {"name": "OpenOpAttrs"},
    "models": {
        "HamiltonJacobi": {
            "variables": {
                "phi": {"type": "unknown", "units": "m", "default": 0.0},
                "H": {"type": "unknown", "units": "m/s"},
                "c": {"type": "parameter", "units": "m/s", "default": 1.0},
            },
            "equations": [
                {
                    "lhs": "H",
                    "rhs": {
                        "op": "godunov_hamiltonian",
                        "args": ["phi"],
                        # Heterogeneous on purpose: `attrs` values are named
                        # JSON scalars, not a string map.
                        "attrs": {
                            "gamma": 1.4,
                            "scheme": "lax_friedrichs",
                            "stencil_width": 3,
                            "entropy_fix": True,
                        },
                    },
                },
                {
                    "lhs": {"op": "D", "args": ["phi"], "wrt": "t"},
                    "rhs": {"op": "*", "args": ["c", "H"]},
                },
            ],
        }
    },
}

# The author cadence assertion (CONFORMANCE_SPEC.md §5.7.6 rule 3) on a node
# shape the `cadence/**` corpus tier does not reach: a nested arithmetic tree
# whose inner and outer nodes assert DIFFERENT classes. Corpus coverage proves
# the field survives where it is authored; this proves two annotations on one
# path do not collapse into each other.
_NESTED_EXPECT_CADENCE = {
    "esm": "1.0.0",
    "metadata": {"name": "NestedExpectCadence"},
    "models": {
        "Forced": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "default": 0.0},
                "k": {"type": "parameter", "units": "1/s", "default": 0.5},
            },
            "equations": [
                {
                    "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                    "rhs": {
                        "op": "*",
                        "args": [
                            {"op": "-", "args": [0.0, "k"], "expect_cadence": "const"},
                            "u",
                        ],
                        "expect_cadence": "continuous",
                    },
                }
            ],
        }
    },
}


@pytest.mark.parametrize(
    "document",
    [
        _METADATA_ONLY_FIELDS,
        _PARAMETER_VALUE_MACHINERY,
        _OPEN_OP_ATTRS,
        _NESTED_EXPECT_CADENCE,
    ],
    ids=[
        "metadata_and_reference_fields",
        "parameter_value_machinery",
        "open_op_attrs",
        "nested_expect_cadence",
    ],
)
def test_uncovered_schema_fields_survive_a_round_trip(document: dict) -> None:
    """Fields no corpus fixture exercises still survive ``load -> save``."""
    reemitted = json.loads(ea.to_json(ea.load_document(document)))
    assert reemitted == document


def test_an_attrs_key_binds_a_match_rule_param_to_the_matched_literal() -> None:
    """esm-spec §9.6.1: in a rewrite rule's ``match``, an ``attrs.<key>`` whose
    value is a BARE PARAM NAME binds that param to the matched literal.

    This is the half of ``attrs`` most likely to break silently — a rule that
    stops binding does not raise, it just stops firing, and the document then
    reaches evaluation with an unlowered op. Here ``g`` binds to ``1.4`` and
    ``f`` to the operand, so the custom op becomes a call of the rule with both.
    """
    document = {
        "esm": "1.0.0",
        "metadata": {"name": "AttrsMatchBinding"},
        "models": {
            "HamiltonJacobi": {
                "variables": {
                    "phi": {"type": "unknown", "units": "m", "default": 0.0},
                    "H": {"type": "unknown", "units": "m/s"},
                },
                "equations": [
                    {
                        "lhs": "H",
                        "rhs": {
                            "op": "godunov_hamiltonian",
                            "args": ["phi"],
                            "attrs": {"gamma": 1.4},
                        },
                    },
                    {"lhs": {"op": "D", "args": ["phi"], "wrt": "t"}, "rhs": "H"},
                ],
                "operators": {
                    "lower_godunov": {
                        "params": ["f", "g"],
                        "match": {
                            "op": "godunov_hamiltonian",
                            "args": ["f"],
                            "attrs": {"gamma": "g"},
                        },
                        "body": {"op": "*", "args": ["g", "f"]},
                    }
                },
            }
        },
    }
    model = json.loads(ea.to_json(ea.load_document(document)))["models"]["HamiltonJacobi"]
    rhs = next(eq["rhs"] for eq in model["equations"] if eq["lhs"] == "H")
    assert rhs == {
        "op": "apply_operator",
        "args": [],
        "name": "lower_godunov",
        "bindings": {"f": "phi", "g": 1.4},
    }
    # §9.6.4 rule 5: a rule that fired is saved as a reference-only definition.
    rule = model["operators"]["lower_godunov"]
    assert rule["reference_only"] is True
    assert "match" not in rule


def test_a_node_carrying_an_annotation_has_no_canonical_form() -> None:
    """``tests/conformance/canonical/README.md``: a node carrying any field
    outside ``{op, args, wrt, dim, fn, name, value, units}`` must make
    ``canonical_json`` raise ``E_CANONICAL_UNSUPPORTED_FIELD``, and it names
    ``expect_cadence`` explicitly. The requirement was unreachable while
    ``ExprNode`` dropped both annotations at parse — the emitter never saw one.
    """
    from earthsci_ast.canonicalize import UnsupportedFieldError, canonical_json
    from earthsci_ast.esm_types import ExprNode

    for kwargs in ({"expect_cadence": "const"}, {"attrs": {"gamma": 1.4}}):
        with pytest.raises(UnsupportedFieldError) as excinfo:
            canonical_json(ExprNode(op="sin", args=["a"], **kwargs))
        assert excinfo.value.code == "E_CANONICAL_UNSUPPORTED_FIELD"
        assert excinfo.value.field == next(iter(kwargs))

    # The positive control: the same node without them still canonicalizes, so
    # the two additions cannot have shifted the canonical bytes of any node
    # that does not carry one.
    assert canonical_json(ExprNode(op="sin", args=["a"])) == '{"args":["a"],"op":"sin"}'


def test_a_reaction_without_a_name_does_not_gain_one() -> None:
    """The schema requires `id` and makes `name` an optional human-readable
    label. Parsing defaults `name` to `id` for downstream convenience; emit must
    not turn that default into a key the author never wrote."""
    document = {
        "esm": "1.0.0",
        "metadata": {"name": "NoReactionName"},
        "reaction_systems": {
            "chem": {
                "species": {"A": {"default": 1.0}},
                "parameters": {},
                "reactions": [
                    {
                        "id": "R1",
                        "substrates": [{"species": "A", "stoichiometry": 1}],
                        "products": None,
                        "rate": 1.0,
                    }
                ],
            }
        },
    }
    reemitted = json.loads(ea.to_json(ea.load_document(document)))
    assert "name" not in reemitted["reaction_systems"]["chem"]["reactions"][0]

    # ... and an authored `name` — even one equal to `id` — is kept.
    document["reaction_systems"]["chem"]["reactions"][0]["name"] = "R1"
    kept = json.loads(ea.to_json(ea.load_document(document)))
    assert kept["reaction_systems"]["chem"]["reactions"][0]["name"] == "R1"


def test_an_explicit_false_reinitialize_is_not_erased() -> None:
    """`reinitialize: false` is the schema default but is still the document's
    own text; absence and an explicit `false` stay distinguishable."""

    def doc(event: dict) -> dict:
        return {
            "esm": "1.0.0",
            "metadata": {"name": "ExplicitFalse"},
            "models": {
                "M": {
                    "variables": {"x": {"type": "unknown"}},
                    "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 1.0}],
                    "discrete_events": [event],
                }
            },
        }

    spelled = {
        "name": "tick",
        "trigger": {"type": "periodic", "interval": 1.0, "initial_offset": 0.0},
        "affects": [{"lhs": "x", "rhs": 0.0}],
        "reinitialize": False,
    }
    unspelled = {
        "name": "tick",
        "trigger": {"type": "periodic", "interval": 1.0},
        "affects": [{"lhs": "x", "rhs": 0.0}],
    }

    loaded_spelled = ea.load_document(doc(spelled))
    ev = json.loads(ea.to_json(loaded_spelled))["models"]["M"]["discrete_events"][0]
    assert ev["reinitialize"] is False
    assert ev["trigger"]["initial_offset"] == 0.0

    loaded_unspelled = ea.load_document(doc(unspelled))
    ev = json.loads(ea.to_json(loaded_unspelled))["models"]["M"]["discrete_events"][0]
    assert "reinitialize" not in ev
    assert "initial_offset" not in ev["trigger"]

    # The two spellings differ on the wire but agree on the EFFECTIVE flag,
    # which is what every consumer wants and what `.reinitializes` returns.
    assert loaded_spelled.models["M"].discrete_events[0].reinitialize is False
    assert loaded_unspelled.models["M"].discrete_events[0].reinitialize is None
    assert loaded_spelled.models["M"].discrete_events[0].reinitializes is False
    assert loaded_unspelled.models["M"].discrete_events[0].reinitializes is False
