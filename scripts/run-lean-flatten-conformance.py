#!/usr/bin/env python3
"""Check the Lean flattener on shared ESM fixtures."""

from __future__ import annotations

import argparse
import json
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TESTS = ROOT / "tests"
DEFAULT_ADAPTER = ROOT / "formal/.lake/build/bin/esm-lean"


def run(adapter, *args):
    return subprocess.run([adapter, *args], capture_output=True, check=False, timeout=60)


def flatten(adapter, fixture):
    result = run(adapter, "flatten", TESTS / fixture)
    if result.returncode:
        raise AssertionError(f"{fixture}: {result.stderr.decode().strip()}")
    return json.loads(result.stdout)


def write_document(path, document):
    path.write_text(json.dumps(document), encoding="utf-8")
    return path


def expect_failure(adapter, fixture, code, *names):
    result = run(adapter, "flatten", fixture)
    assert result.returncode == 1, (code, result.stdout, result.stderr)
    error = json.loads(result.stderr)
    assert error["code"] == code, error
    assert all(name in error["detail"] for name in names), error


# Invalid documents inside the flattener's scope, each refused with a
# code `tests/invalid/expected_errors.json` pins for it.
INVALID_DOCUMENTS = (
    "conflicting_derivative.esm",
    "conflicting_derivative_separate_composes.esm",
    "circular_coupling.esm",
    "circular_coupling_subsystem.esm",
    "data_source_undefined_reference.esm",
    "dotted_declaration_key_model.esm",
    "dotted_declaration_key_variable.esm",
    "dotted_independent_variable.esm",
    "duplicate_component_key.esm",
    "data_source_url_env_var.esm",
    "enum_duplicate_value.esm",
    "empty_declaration_key.esm",
    "enum_duplicate_zero_value.esm",
    "equation_count_mismatch.esm",
    "equation_defines_parameter.esm",
    "event_var_undeclared.esm",
    "event_var_undeclared_affects.esm",
    "ic_in_reaction_system.esm",
    "invalid_discrete_param.esm",
    "invalid_discrete_param_not_parameter.esm",
    "observed_cycle_op_named_variable.esm",
    "reserved_variable_name_observed.esm",
    "reserved_variable_name_parameter.esm",
    "reserved_variable_name_renamed_independent.esm",
    "reserved_variable_name_species.esm",
    "reserved_variable_name_subsystem.esm",
    "subsystem_ref_ambiguous.esm",
    "template_imports/mount_forwarded_axis_size_conflict.esm",
    "template_imports/toplevel_ref_index_set_conflict.esm",
    "subsystem_ref_not_found.esm",
    "undefined_variable_in_initialization_equation.esm",
    "undefined_variable_in_nested_expr.esm",
    "undefined_variable_in_observed_expression.esm",
    "undefined_variable_in_reaction_system_constraint_equation.esm",
    "undefined_variable_in_rhs.esm",
    "undefined_variable_in_template.esm",
    "undefined_variable_in_template_bindings.esm",
    "undefined_variable_in_unit_conversion.esm",
    "undefined_variable_named_like_op.esm",
    "unknown_variable_ref.esm",
    "scoped_ref_local_head_no_fallback.esm",
    "scoped_ref_local_head_no_fallback_nested.esm",
    "undefined_variable_in_subsystem.esm",
    "undefined_variable_parent_name_in_subsystem.esm",
    "undefined_names_in_reaction_subsystem.esm",
    "unresolved_scoped_ref_in_reaction_rate.esm",
    "unresolved_scoped_ref.esm",
    "unresolved_scoped_ref_in_variable_map_transform.esm",
    "unresolved_scoped_ref_missing_system.esm",
    "unresolved_scoped_ref_missing_variable.esm",
    "variable_bound_unresolved.esm",
    "variable_map_transform_unscoped_reference.esm",
)


def check_invalid_documents(adapter):
    expected = json.loads((TESTS / "invalid/expected_errors.json").read_bytes())
    for name in INVALID_DOCUMENTS:
        entry = expected[Path(name).name]
        codes = {error["code"] for error in entry["structural_errors"]}
        codes.add(entry.get("resolver_error_code"))
        result = run(adapter, "flatten", TESTS / "invalid" / name)
        assert result.returncode == 1, (name, result.stdout[:200])
        code = json.loads(result.stderr)["code"]
        assert code in codes, (name, code, codes)


def check_duplicate_component_load_refusal(adapter):
    path = TESTS / "invalid/duplicate_component_key.esm"
    result = run(adapter, "rewrite-templates", "--document", path)
    assert result.returncode == 1, (result.stdout, result.stderr)
    assert json.loads(result.stderr) == {
        "code": "duplicate_component_key",
        "detail": "/reaction_systems/X",
    }


def check_load_refusals(adapter):
    # esm-spec §4.9.1.5 and §4.9.1.6: refused when the document is read, before
    # any flattening.
    for fixture, code, detail in (
        (
            "dotted_independent_variable.esm",
            "dotted_independent_variable",
            "/domain/independent_variable",
        ),
    ):
        result = run(adapter, "rewrite-templates", "--document", TESTS / "invalid" / fixture)
        assert result.returncode == 1, (fixture, result.stdout, result.stderr)
        assert json.loads(result.stderr) == {"code": code, "detail": detail}, result.stderr


def check_owner_relative_references(adapter):
    # esm-spec §4.6 (Q-132): `B.k` read in `A`, whose subsystem `B` lacks `k`,
    # never falls back to the top-level `B.k`; a name whose first segment is
    # not a local subsystem is read from the top level.
    expect_failure(
        adapter,
        TESTS / "invalid/scoped_ref_local_head_no_fallback.esm",
        "unresolved_scoped_ref",
        "A: B.k",
    )
    document = json.loads((TESTS / "invalid/scoped_ref_local_head_no_fallback.esm").read_text())
    del document["models"]["A"]["subsystems"]
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "top_level_reference.esm", document)
        result = run(adapter, "flatten", path)
    assert result.returncode == 0, result.stderr
    assert b'"B.k"' in result.stdout, result.stdout[:400]


def check_empty_key_refusals(adapter):
    # esm-spec §4.9.1.6: an empty walked key is refused at every depth, and the
    # code of an unresolved reference no longer depends on the owner's spelling.
    document = json.loads((TESTS / "invalid/dotted_declaration_key_model.esm").read_text())
    host = document["models"]["Host"]
    host["subsystems"] = {"": {"variables": {}, "equations": []}}
    del document["models"]["A.B"]
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "empty_subsystem_key.esm", document)
        expect_failure(adapter, path, "empty_declaration_key", "Host/subsystems/")
        host["subsystems"] = {}
        host["variables"][""] = {"type": "parameter", "default": 1.0}
        path = write_document(Path(directory) / "empty_variable_key.esm", document)
        expect_failure(adapter, path, "empty_declaration_key", "Host/variables/")


def check_whole_system_balance(adapter):
    # esm-spec §4.9.4 (Q-134): the flattened system is counted once; a reaction
    # species no equation targets (esm-libraries-spec §4.6.1) is not counted.
    for fixture in (
        "mathematical_correctness/conservation_laws.esm",
        "simulation/performance_benchmarks.esm",
    ):
        result = run(adapter, "flatten", TESTS / fixture)
        assert result.returncode == 0, (fixture, result.stderr)
    document = json.loads((TESTS / "invalid/scoped_ref_local_head_no_fallback.esm").read_text())
    del document["models"]["A"]["subsystems"]
    document["models"]["B"]["variables"]["z"] = {"type": "unknown", "default": 0.0}
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "unbalanced_flat_system.esm", document)
        expect_failure(adapter, path, "equation_count_mismatch", "(1)", "(2)", "B.z")


def check_index_set_conflict_messages(adapter):
    # esm-spec §9.6.6: the message names both contributors, both definitions
    # and the index_set_rename remedy.
    for fixture, axis, contributors, sizes in (
        (
            "subsystem_index_set_conflict.esm",
            "cells",
            ("subsystem_index_set_conflict.esm", "subsystem_mesh_lib.esm"),
            (7, 5),
        ),
        (
            "toplevel_ref_index_set_conflict.esm",
            "cells",
            ("toplevel_ref_index_set_conflict.esm", "subsystem_mesh_lib.esm"),
            (7, 5),
        ),
        (
            "mount_forwarded_axis_size_conflict.esm",
            "lev",
            ("mount_forwarded_axis_column.esm", "mount_forwarded_axis_nested_4.esm"),
            (59, 4),
        ),
    ):
        result = run(adapter, "flatten", TESTS / "invalid/template_imports" / fixture)
        assert result.returncode == 1, (fixture, result.stdout[:200])
        error = json.loads(result.stderr)
        assert error["code"] == "subsystem_index_set_conflict", (fixture, error)
        detail = error["detail"]
        assert detail.startswith(f"{axis}: "), (fixture, detail)
        assert "index_set_rename" in detail, (fixture, detail)
        positions = [detail.index(name) for name in contributors]
        definitions = [detail.index(f'"size":{size}') for size in sizes]
        assert positions[0] < definitions[0] < positions[1] < definitions[1], (fixture, detail)


def check_scoped_refusals(adapter):
    # §10.4: a transform that never reads its source.
    expect_failure(
        adapter,
        TESTS / "coupling/variable_map_transform_missing_from.esm",
        "variable_map_transform_missing_from",
        "Src.F",
    )
    # CONFORMANCE §5.52: an unknown defined twice names itself and both equations.
    directory = TESTS / "conformance/doubly_defined_state/fixtures"
    expect_failure(
        adapter,
        directory / "scalar_differing_right_hand_sides.esm",
        "equation_count_mismatch",
        "ScalarDoublyDefinedState.x",
        '"op":"D"',
        '"op":"*"',
    )
    flatten(adapter, directory / "control_scalar_derivative_only.esm")
    # §4.6, §6.3.2: a reference in an equation or a bound that resolves nowhere.
    fixtures = TESTS / "conformance/flatten/fixtures"
    for name, detail in (
        ("undefined_bound_reference.esm", "nothere"),
        ("undefined_subsystem_bound_reference.esm", "vmax"),
        ("undefined_equation_reference.esm", "nothere"),
    ):
        expect_failure(adapter, fixtures / name, "undefined_variable", detail)
    # §4.9.1.3: a `coupling_roles` key is walked too, so it never contains `.`.
    document = json.loads((TESTS / "invalid/dotted_declaration_key_model.esm").read_text())
    document["models"] = {"Host": document["models"]["Host"]}
    document["coupling_roles"] = {"a.b": {}}
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "dotted_role.esm", document)
        expect_failure(adapter, path, "dotted_declaration_key", "/coupling_roles/a.b")


def check_translate_endpoints(adapter):
    """§10.2 (Q-154): once qualified, every translate endpoint names a declared
    variable; only a value of `_var` or `B._var` is exempt."""
    expect_failure(
        adapter,
        TESTS / "coupling" / "compose_translate_endpoint_unresolved.esm",
        "unresolved_scoped_ref",
        "ConflictingNamesSystem.nonexistent_var",
    )
    document = json.loads(
        (TESTS / "coupling" / "compose_translate_target_without_equation.esm").read_bytes()
    )
    entry = document["coupling"][0]
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "translate_endpoints.esm"
        for translate, missing in (
            ({"A.kk": "B.x"}, "A.kk"),
            ({"k": "xx"}, "B.xx"),
            ({"k": {"var": "B.xx", "factor": 2}}, "B.xx"),
            ({"k": "A._var"}, "A._var"),
        ):
            entry["translate"] = translate
            expect_failure(
                adapter, write_document(path, document), "unresolved_scoped_ref", missing
            )
        # The placeholder values are exempt; the entry may still fail later for
        # its own reasons (here, `operator_compose_ambiguous_bare_name`).
        for value in ("_var", "B._var"):
            entry["translate"] = {"k": value}
            result = run(adapter, "flatten", write_document(path, document))
            assert b"unresolved_scoped_ref" not in result.stderr, (value, result.stderr)


def check_couple_refusals(adapter):
    # §10.3 (Q-140): an additive or multiplicative connector needs a tendency
    # to change; with none, either transform is refused, whether the target is
    # an observed, an unknown with no equation or an undeclared name.
    for fixture, code, name in (
        (
            "couple_multiplicative_no_tendency.esm",
            "couple_multiplicative_no_tendency",
            "Surface.resistance",
        ),
        ("couple_additive_no_tendency.esm", "couple_additive_no_tendency", "Atm.ratio"),
        ("couple_additive_unknown_no_tendency.esm", "couple_additive_no_tendency", "Atm.O2"),
        # §10.3 (Q-141): a replacement needs an algebraic value to replace.
        ("couple_replacement_not_algebraic.esm", "couple_replacement_not_algebraic", "Atm.CO2"),
        # §10.3 (Q-148): nor onto an unknown that occurs in an implicit equation.
        ("couple_replacement_implicit.esm", "couple_replacement_not_algebraic", "Atm.c"),
    ):
        expect_failure(adapter, TESTS / "coupling" / fixture, code, name)
    implicit = json.loads((TESTS / "coupling/couple_replacement_implicit.esm").read_bytes())
    fixture = TESTS / "conformance/term_provenance/fixtures/couple_additive_tendency.esm"
    document = json.loads(fixture.read_bytes())
    connector = document["coupling"][1]["connector"]["equations"][0]
    with tempfile.TemporaryDirectory() as directory:
        # Q-148 also finds a target read only by a later operand of the residual.
        implicit["models"]["Atm"]["equations"][0]["rhs"]["args"].reverse()
        expect_failure(
            adapter,
            write_document(Path(directory) / "later_operand.esm", implicit),
            "couple_replacement_not_algebraic",
            "Atm.c",
        )
        path = Path(directory) / "connector_names.esm"
        # esm-libraries-spec §4.7.2: a `to` naming nothing declared has no
        # tendency, so it is refused by transform, not as an unresolved name.
        for transform, code in (
            ("additive", "couple_additive_no_tendency"),
            ("multiplicative", "couple_multiplicative_no_tendency"),
            ("replacement", "couple_replacement_not_algebraic"),
        ):
            undeclared = {**connector, "to": "Atm.Missing", "transform": transform}
            document["coupling"][1]["connector"]["equations"][0] = undeclared
            expect_failure(adapter, write_document(path, document), code, "Atm.Missing")
        document["coupling"][1]["connector"]["equations"][0] = connector
        # §10.3 (Q-127): a connector expression reads the systems by scoped
        # name; a bare name is `undefined_variable`, an unresolved scoped one
        # `unresolved_scoped_ref`, both at the expression.
        connector["expression"] = {"op": "*", "args": ["F", "t"]}
        expect_failure(
            adapter, write_document(path, document), "undefined_variable", "expression: F"
        )
        connector["expression"] = {"op": "*", "args": ["Ocean.Missing", "t"]}
        expect_failure(
            adapter,
            write_document(path, document),
            "unresolved_scoped_ref",
            "expression: Ocean.Missing",
        )
        connector["expression"] = {"op": "*", "args": ["Ocean.F", "t"]}
        flatten(adapter, write_document(path, document))


def check_dotted_key_before_coupling(adapter):
    """§4.9.1.3: diagnose a dotted subsystem key before walking a coupling path."""
    library = {
        "esm": "2.6.0",
        "metadata": {"name": "Wiring"},
        "coupling_roles": {"Src": {}, "Dst": {}},
        "coupling": [{"type": "variable_map", "from": "Src.x", "to": "Dst.y"}],
    }
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "DottedSubsystemKey"},
        "models": {
            "Outer": {
                "variables": {"x": {"type": "parameter", "default": 1}},
                "subsystems": {"In.ner": {"variables": {"y": {"type": "parameter", "default": 0}}}},
            }
        },
        "coupling": [
            {
                "type": "coupling_import",
                "ref": "./library.esm",
                "bind": {"Src": "Outer", "Dst": "Outer.In.ner"},
            }
        ],
    }
    with tempfile.TemporaryDirectory() as directory:
        write_document(Path(directory) / "library.esm", library)
        path = write_document(Path(directory) / "assembly.esm", document)
        expect_failure(adapter, path, "dotted_declaration_key", "In.ner")
        del document["coupling"]
        expect_failure(adapter, write_document(path, document), "dotted_declaration_key", "In.ner")
        document["coupling"] = [
            {
                "type": "variable_map",
                "from": "Outer.x",
                "to": "Outer.In.ner.y",
                "transform": {"op": "*", "args": [2, "Outer.x"]},
            }
        ]
        expect_failure(
            adapter,
            write_document(path, document),
            "dotted_declaration_key",
            "Outer/subsystems/In.ner",
        )
        document["coupling"][0]["operator_imports"] = {"Outer.In.ner": [{"ref": "./operators.esm"}]}
        expect_failure(
            adapter,
            write_document(path, document),
            "dotted_declaration_key",
            "Outer/subsystems/In.ner",
        )


def without_coupling_rules(flat):
    """The flattened system: everything but the authored coupling spelling.

    esm-spec §10.2: two `translate` maps are equivalent when they flatten to
    the same equations and declarations; `metadata.coupling_rules` keeps each
    rule as authored, so it is the one field allowed to differ.
    """
    flat = json.loads(json.dumps(flat))
    flat["metadata"].pop("coupling_rules")
    return flat


def check_indexed_connectors(adapter):
    cells = [f"cell_{i}" for i in range(128)]

    def lhs(name):
        return {"op": "D", "args": [name], "wrt": "t"}

    document = {
        "esm": "2.6.0",
        "metadata": {"name": "IndexedConnectors"},
        "models": {
            "Grid": {
                "variables": {name: {"type": "unknown", "default": 0} for name in cells},
                "equations": [{"lhs": lhs(name), "rhs": 1} for name in cells],
            },
            "Forcing": {
                "variables": {
                    "f": {"type": "parameter", "default": 1},
                    "out": {"type": "unknown"},
                    "new": {"type": "unknown"},
                },
                "equations": [{"lhs": "out", "rhs": 1}],
            },
        },
    }
    updates = [
        {"from": "Forcing.f", "to": f"Grid.{name}", "transform": "additive", "expression": 2}
        for name in cells
    ]
    updates.append({**updates[-1], "transform": "multiplicative", "expression": 3})
    updates.extend(
        {"from": "Forcing.f", "to": target, "transform": "replacement", "expression": value}
        for target, value in (("Forcing.new", 4), ("Forcing.out", 5), ("Forcing.new", 6))
    )
    document["coupling"] = [
        {
            "type": "couple",
            "systems": ["Grid", "Forcing"],
            "connector": {"equations": updates},
        }
    ]
    with tempfile.TemporaryDirectory() as directory:
        flat = flatten(adapter, write_document(Path(directory) / "connector.esm", document))
    assert [eq["lhs"] for eq in flat["equations"]] == [
        *(lhs(f"Grid.{name}") for name in cells),
        "Forcing.out",
        "Forcing.new",
    ]
    assert [eq["rhs"] for eq in flat["equations"]] == [
        *({"op": "+", "args": [1, 2]} for _ in cells[:-1]),
        {"op": "*", "args": [{"op": "+", "args": [1, 2]}, 3]},
        5,
        6,
    ]


def check_operator_compose(adapter):
    def derivative(name):
        return {"op": "D", "args": [name], "wrt": "t"}

    def decay(rate, name):
        return {"op": "*", "args": [{"op": "-", "args": [rate]}, name]}

    document = {
        "esm": "2.6.0",
        "metadata": {"name": "PlaceholderCompose"},
        "models": {
            "Chem": {
                "variables": {
                    "O3": {"type": "unknown", "default": 1},
                    "NO": {"type": "unknown", "default": 2},
                    "k": {"type": "parameter", "default": 0.1},
                },
                "equations": [
                    {"lhs": derivative("O3"), "rhs": decay("k", "O3")},
                    {"lhs": derivative("NO"), "rhs": decay("k", "NO")},
                ],
            },
            "Sink": {
                "variables": {"kd": {"type": "parameter", "default": 0.5}},
                "equations": [{"lhs": derivative("_var"), "rhs": decay("kd", "_var")}],
            },
        },
        "coupling": [{"type": "operator_compose", "systems": ["Chem", "Sink"]}],
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "placeholder.esm"
        # §4.9.1, §6.4: `_var` is never undeclared; it is cloned once per
        # ODE state of systems[0] and each clone merges into that state.
        chem = document["models"]["Chem"]
        cells = [f"cell_{i}" for i in range(128)]
        chem["variables"].update({cell: {"type": "unknown", "default": 0} for cell in cells})
        chem["equations"].extend(
            {"lhs": derivative(cell), "rhs": decay("k", cell)} for cell in cells
        )
        flat = without_coupling_rules(flatten(adapter, write_document(path, document)))
        state_names = ["Chem.O3", "Chem.NO", *(f"Chem.{cell}" for cell in cells)]
        assert [eq["lhs"] for eq in flat["equations"]] == [derivative(name) for name in state_names]
        assert [eq["rhs"] for eq in flat["equations"]] == [
            {"op": "+", "args": [decay("Chem.k", name), decay("Sink.kd", name)]}
            for name in state_names
        ], flat["equations"]
        # §10.2: a translate value of `B._var` is redundant.
        document["coupling"][0]["translate"] = {"O3": "Sink._var"}
        redundant = flatten(adapter, write_document(path, document))
        assert without_coupling_rules(redundant) == flat, redundant
        # §10.2: a bare translate endpoint means its scoped spelling.
        sink = document["models"]["Sink"]
        sink["variables"]["ozone"] = {"type": "unknown", "default": 3}
        sink["equations"] = [{"lhs": derivative("ozone"), "rhs": decay("kd", "ozone")}]
        merged = []
        for key, value in (("O3", "ozone"), ("Chem.O3", "Sink.ozone"), ("O3", "Sink.ozone")):
            document["coupling"][0]["translate"] = {key: value}
            document["coupling"][0]["require_match"] = True
            flat = flatten(adapter, write_document(path, document))
            assert flat["metadata"]["merged_variable_renames"] == {"Sink.ozone": "Chem.O3"}
            merged.append(without_coupling_rules(flat))
        assert merged[0] == merged[1] == merged[2], merged
        assert merged[0]["equations"][0]["rhs"] == {
            "op": "+",
            "args": [decay("Chem.k", "Chem.O3"), decay("Sink.kd", "Chem.O3")],
        }, merged[0]
        # A placeholder no operator_compose expands is refused, but never as
        # an undeclared name.
        document.pop("coupling")
        sink["equations"] = [{"lhs": derivative("_var"), "rhs": decay("kd", "_var")}]
        expect_failure(adapter, write_document(path, document), "unsupported_construct", "_var")
        # §4.9.1, §6.4: an event may write `_var`, which is never undeclared.
        sink["continuous_events"] = [
            {
                "conditions": [{"op": "-", "args": ["_var", 1]}],
                "affects": [{"lhs": "_var", "rhs": 0}],
            }
        ]
        expect_failure(adapter, write_document(path, document), "unsupported_construct", "events")


def check_initialization_coordinates(adapter):
    # §4.9.1 clause (iii): an undeclared name in any equation that mentions
    # `ic` is a coordinate, in an explicit initial condition, in one with `ic`
    # inside a side, and in the deprecated field the loader rewrites (§11.4.4).
    fixture = "valid/initial_conditions/coordinate_in_initialization_equation.esm"
    output = flatten(adapter, fixture)
    lon = {"op": "*", "args": [2, "lon"]}
    assert output["field_ics"] == [{"target": "M.u", "rhs": lon}], output["field_ics"]
    sides = [(eq["lhs"], eq["rhs"]) for eq in output["initialization_equations"]]
    assert sides == [
        ({"op": "*", "args": [{"op": "ic", "args": ["M.w"]}, 2]}, lon),
        ({"op": "+", "args": [{"op": "ic", "args": ["M.z"]}, "lon"]}, 0.0),
    ], sides
    document = json.loads((TESTS / fixture).read_bytes())
    model = document["models"]["M"]
    model["equations"] = model["equations"][:3]
    model["initialization_equations"] = [{"lhs": "u", "rhs": lon}]
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "deprecated.esm", document)
        result = run(adapter, "flatten", path)
        assert result.returncode == 0, result.stderr
        assert json.loads(result.stdout)["field_ics"] == [{"target": "M.u", "rhs": lon}]


def check_scoped_legacy_initialization(adapter):
    def derivative(name):
        return {"lhs": {"op": "D", "args": [name], "wrt": "t"}, "rhs": 0}

    document = {
        "esm": "2.6.0",
        "metadata": {"name": "ScopedLegacyInitialization"},
        "models": {
            "A": {
                "variables": {"u": {"type": "unknown"}},
                "equations": [derivative("u")],
                "initialization_equations": [{"lhs": "u", "rhs": "B.v"}],
            },
            "B": {
                "variables": {"v": {"type": "unknown", "default": 1}},
                "equations": [derivative("v")],
            },
        },
    }
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "scoped_legacy_init.esm", document)
        output = flatten(adapter, path)
    assert output["field_ics"] == [], output["field_ics"]
    assert [(eq["lhs"], eq["rhs"]) for eq in output["initialization_equations"]] == [
        ({"op": "ic", "args": ["A.u"]}, {"op": "ic", "args": ["B.v"]})
    ]

    document["models"]["A"]["initialization_equations"][0]["rhs"] = "Chemistry.water"
    document["reaction_systems"] = {
        "Chemistry": {
            "species": {"water": {"constant": True, "default": 1}},
            "parameters": {},
            "reactions": [],
        },
    }
    with tempfile.TemporaryDirectory() as directory:
        path = write_document(Path(directory) / "reservoir_legacy_init.esm", document)
        output = flatten(adapter, path)
    assert output["field_ics"] == [{"target": "A.u", "rhs": "Chemistry.water"}], output
    assert output["initialization_equations"] == [], output


def check_reaction_mount(adapter):
    directory = "conformance/toplevel_reaction_system_ref"
    mounted = flatten(adapter, f"{directory}/basic.esm")
    inline = flatten(adapter, f"{directory}/basic_inline.esm")
    assert mounted == inline, "mounted and inline documents flattened differently"
    assert list(mounted["state_variables"]) == ["Host.y", "Chem.A", "Chem.B"]
    assert list(mounted["parameters"]) == ["Chem.k"]
    assert [eq["lhs"]["args"][0] for eq in mounted["equations"]] == [
        "Host.y",
        "Chem.A",
        "Chem.B",
    ]


def check_mounted_data_sources(adapter):
    fixture = TESTS / "conformance/toplevel_reaction_system_ref/basic_inline.esm"
    inline = json.loads(fixture.read_bytes())
    leaf = {"esm": inline["esm"], "metadata": inline["metadata"]}
    leaf["reaction_systems"] = {"Chem": inline["reaction_systems"].pop("Chem")}
    leaf["reaction_systems"]["Chem"]["parameters"]["k"].update(
        shape=[], update={"kind": "data", "source": "rates", "from": {"file_variable": "k"}}
    )
    source = {"kind": "static", "source": {"url_template": "./data/../rates.nc"}}
    leaf["data_sources"] = {"rates": source}
    inline["reaction_systems"]["Chem"] = {"ref": "./leaf/chem.esm"}
    inline["models"]["Host"]["subsystems"] = {"Chem": {"ref": "./leaf/chem.esm"}}
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "leaf").mkdir()
        leaf_path = write_document(root / "leaf/chem.esm", leaf)
        host_path = write_document(root / "host.esm", inline)
        flat = flatten(adapter, host_path)
        assert [(field["name"], field["cadence"]) for field in flat["loader_fields"]] == [
            ("Host.Chem.k", "const"),
            ("Chem.k", "const"),
        ]
        result = run(adapter, "rewrite-templates", "--emitted", "--document", host_path)
        assert result.returncode == 0, result.stderr
        location = json.loads(result.stdout)["data_sources"]["rates"]["source"]["url_template"]
        assert location == leaf_path.with_name("rates.nc").resolve().as_uri(), location

        source["source"]["url_template"] = "./other.nc"
        write_document(root / "leaf/other.esm", leaf)
        inline["reaction_systems"]["Chem"]["ref"] = "./leaf/other.esm"
        write_document(host_path, inline)
        expect_failure(
            adapter, host_path, "data_source_merge_conflict", "rates", "Host.Chem", "Chem"
        )
        inline["data_sources"] = {
            "rates": {
                "kind": "grid",
                "source": {"url_template": "./override.nc"},
                "temporal": {"frequency": "PT1H"},
            }
        }
        flat = flatten(adapter, write_document(host_path, inline))
        assert [field["cadence"] for field in flat["loader_fields"]] == ["discrete", "discrete"]


def check_conflicting_derivatives(adapter):
    fixture = TESTS / "conformance/toplevel_reaction_system_ref/basic_inline.esm"
    document = json.loads(fixture.read_bytes())
    equations = document["models"]["Host"]["equations"]
    lhs = {"op": "D", "args": ["Chem.A"], "wrt": "t"}
    equations.append({"lhs": lhs, "rhs": 0})
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "conflict.esm"
        expect_failure(adapter, write_document(path, document), "conflicting_derivative", "Chem.A")
        reaction = document["reaction_systems"]["Chem"]["reactions"][0]
        reaction["products"].extend(reaction["substrates"])
        expect_failure(adapter, write_document(path, document), "conflicting_derivative", "Chem.A")
        lhs["args"] = ["y"]
        expect_failure(adapter, write_document(path, document), "conflicting_derivative", "Host.y")


def check_observed_cycles(adapter):
    model = {
        "variables": {"x": {"type": "unknown"}, "p": {"type": "parameter", "default": 0}},
        "equations": [{"lhs": "x", "rhs": "p"}],
    }
    edge = {
        "type": "variable_map",
        "from": "M.x",
        "to": "M.p",
        "transform": {"op": "+", "args": ["M.x", 1]},
    }
    document = {
        "esm": "2.4.0",
        "metadata": {"name": "ObservedCycle"},
        "models": {"M": model},
        "coupling": [edge],
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "cycle.esm"
        expect_failure(adapter, write_document(path, document), "observed_cycle", "M.p → M.x → M.p")
        model["variables"].pop("p")
        document["models"]["Other"] = {"variables": {"p": {"type": "parameter", "default": 0}}}
        edge["to"] = "Other.p"
        model["equations"][0]["rhs"] = "Other.p"
        expect_failure(
            adapter, write_document(path, document), "circular_dependency", "M.x → Other.p → M.x"
        )


def check_pre_update(adapter):
    fixture = TESTS / "conformance/classification/fixtures/parameter_cadences.esm"
    document = json.loads(fixture.read_bytes())
    variables = document["models"]["M"]["variables"]
    for name in ("p_data", "p_remesh", "p_handler"):
        variables.pop(name)
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / fixture.name
        flat = flatten(adapter, write_document(path, document))
        for name in ("p_sched", "p_preset"):
            expression = flat["discrete_parameters"][f"M.{name}"]["update"]["expression"]
            assert expression["args"][0] == {"op": "Pre", "args": [f"M.{name}"]}
        variables["p_sched"]["update"]["expression"] = {"op": "Pre", "args": ["p_const"]}
        document["coupling"] = [
            {
                "type": "variable_map",
                "from": "M.p_sampled",
                "to": "M.p_const",
                "transform": "conversion_factor",
                "factor": 2,
            }
        ]
        flat = flatten(adapter, write_document(path, document))
        expression = flat["discrete_parameters"]["M.p_sched"]["update"]["expression"]
        assert expression == {"op": "*", "args": [2, {"op": "Pre", "args": ["M.p_sampled"]}]}


def check_coupled_tendency(adapter):
    def derivative(name):
        return {"op": "D", "args": [name], "wrt": "t"}

    model = {
        "variables": {
            "x": {"type": "unknown", "default": 0},
            "y": {"type": "unknown"},
            "z": {"type": "unknown"},
            "k": {"type": "parameter", "default": 1},
        },
        "equations": [
            {"lhs": derivative("x"), "rhs": 2},
            {"lhs": "y", "rhs": {"op": "*", "args": ["k", "x"]}},
            {"lhs": "z", "rhs": derivative("y")},
        ],
    }
    document = {
        "esm": "2.4.0",
        "metadata": {"name": "Tendency"},
        "models": {"M": model},
        "coupling": [
            {"type": "variable_map", "from": "M.x", "to": "M.k", "transform": "param_to_var"}
        ],
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "tendency.esm"
        flat = flatten(adapter, write_document(path, document))
        term = {"op": "*", "args": [2, "M.x"]}
        rhs = {"op": "+", "args": [term, term]}
        assert flat["equations"][2]["contributions"] == [
            {"expr": rhs, "origins": [{"component": "M"}]}
        ]
        model["equations"][0]["rhs"] = derivative("x")
        expect_failure(
            adapter, write_document(path, document), "unlowered_operator", "cyclic", "M.x"
        )


def check_reaction_parameter_updates(adapter):
    fixture = "valid/reaction_system_only.esm"
    authored = json.loads((TESTS / fixture).read_bytes())["reaction_systems"]["PureChemistry"]
    flat = flatten(adapter, fixture)
    assert list(flat["state_variables"]) == [
        f"PureChemistry.{name}" for name in authored["species"]
    ]
    assert list(flat["parameters"]) == [f"PureChemistry.{name}" for name in authored["parameters"]]
    updated = {
        f"PureChemistry.{name}": var["update"]
        for name, var in authored["parameters"].items()
        if "update" in var
    }
    assert list(flat["discrete_parameters"]) == list(updated)
    fields = flat["loader_fields"]
    assert [field["name"] for field in fields] == list(updated)
    for field in fields:
        name = field["name"]
        assert flat["parameters"][name]["update"] == updated[name]
        assert field["owner"] == "PureChemistry"
        assert field["source"] == updated[name]["source"]
        assert field["file_variable"] == updated[name]["from"]["file_variable"]
    ozone = next(eq for eq in flat["equations"] if eq["lhs"]["args"] == ["PureChemistry.O3"])
    assert '"PureChemistry.jO3"' in json.dumps(ozone["rhs"])


# Every case and refusal of the shared corpora is scored unless it is listed
# here, with the code Lean refuses it with. A listed one that starts to flatten,
# or is refused with another code, fails the check: move it to the scored set.
UNLOWERED = "an operator no document definition lowers; the golden keeps it, Lean refuses it"
EVENTS = "events are not modelled in the flattener"
HANDLER = "a registered update handler is outside the document"
UNSCORED_CASES = {
    "advanced_coupling": ("unlowered_operator", UNLOWERED),
    "axis_shares_a_variable_name": ("unlowered_operator", UNLOWERED),
    "chained_operator_compose": ("unlowered_operator", UNLOWERED),
    "complete_coupling_types": ("unlowered_operator", UNLOWERED),
    "coupled_atmospheric_system": ("unlowered_operator", UNLOWERED),
    "definition_binds_its_argument": ("unlowered_operator", UNLOWERED),
    "loop_binder_shadowing_edges": ("unlowered_operator", UNLOWERED),
    "metadata_inheritance_coupled": ("unlowered_operator", UNLOWERED),
    "minimal_chemistry": ("unlowered_operator", UNLOWERED),
    "operator_compose_translate": ("unlowered_operator", UNLOWERED),
    "term_provenance_placeholder_expansion": ("unlowered_operator", UNLOWERED),
    "bare_reference_resolution": ("event_affects_parameter", EVENTS),
    "full_coupled": ("unsupported_construct", EVENTS),
    "nested_event_scopes": ("unsupported_construct", EVENTS),
    "nonlinear_isorropia_shape": ("unsupported_construct", "a model's `guesses` are not modelled"),
    "reaction_system_continuous_event": ("unsupported_construct", EVENTS),
    "reaction_system_discrete_event": ("unsupported_construct", EVENTS),
    "parameter_cadences": ("unsupported_construct", HANDLER),
    "term_provenance_couple_replacement_indexed": (
        "unsupported_construct",
        "a `couple` equation written element by element is not modelled",
    ),
}
UNSCORED_WIRE_CASES = {
    "template_time_derivative_unanswered": (
        "unlowered_operator",
        "the golden leaves the unanswered derivative for the build to refuse; Lean refuses it",
    ),
}
# The refusal code Lean gives for each error of the flatten corpus's refusals.
REFUSAL_CODES = {
    "ConflictingDerivativeError": "conflicting_derivative",
    "CoupleMultiplicativeNoTendencyError": "couple_multiplicative_no_tendency",
    "DimensionPromotionError": "dimension_promotion_error",
    "EquationCountMismatchError": "equation_count_mismatch",
    "VariableMapShapeConflictError": "variable_map_shape_conflict",
}
# Refused by Lean too, but at an earlier step than the binding names.
REFUSAL_CODES_BY_FIXTURE = {
    "coupling/coupling_resolution_edge_cases.esm": "operator_compose_no_merge",
    "valid/template_import_lib.esm": "invalid_document",
    "conformance/expression_templates/nonterminating_rewrite/fixture.esm": "rewrite_rule_nonterminating",
}


def respell(tree, names):
    """`tree` with every string and key in `names` replaced."""
    if isinstance(tree, dict):
        return {names.get(key, key): respell(value, names) for key, value in tree.items()}
    if isinstance(tree, list):
        return [respell(item, names) for item in tree]
    return names.get(tree, tree) if isinstance(tree, str) else tree


def normalize(tree):
    """`tree` without a `faq`'s `reduce: "+"`, which is what an omitted one means."""
    if isinstance(tree, dict):
        return {
            key: normalize(value) for key, value in tree.items() if (key, value) != ("reduce", "+")
        }
    return [normalize(item) for item in tree] if isinstance(tree, list) else tree


def shared_corpus():
    return json.loads((TESTS / "conformance/flatten/cases.json").read_bytes())


def check_shared_case(adapter, expected):
    flat = flatten(adapter, expected["fixture"])
    for key in ("system_kind", "independent_variables", "lifted_shapes"):
        assert flat[key] == expected[key], f"{key}: expected {expected[key]}, got {flat[key]}"
    assert flat["field_ics"] == [
        {"target": entry["state"], "rhs": entry["expr"]} for entry in expected["field_ics"]
    ], "field_ics"
    assert list(flat["index_sets"]) == expected["index_sets"], "index_sets"
    for key in ("algebraic_variables", "brownian_parameters", "discrete_parameters"):
        assert list(flat[key]) == expected[key], f"{key}: {expected[key]}, got {list(flat[key])}"
    for key in ("state_variables", "parameters", "observed_variables"):
        # The corpus writes `shape: []`, a scalar, as no shape.
        got = [(name, item.get("shape") or None) for name, item in flat[key].items()]
        want = [(item["name"], item["shape"]) for item in expected[key]]
        assert got == want, f"{key}: expected {want}, got {got}"
    assert len(flat["equations"]) == expected["equation_count"], "equation_count"
    for got, want in zip(flat["equations"], normalize(expected["equations"]), strict=True):
        got = normalize(got)
        # An equation a coupling entry writes for a subsystem's variable: the bindings
        # file it under the top-level component, Lean under the variable's own.
        if all("coupling" in origin for term in got["contributions"] for origin in term["origins"]):
            got["source_system"] = got["source_system"].split(".")[0]
        for key in ("lhs", "rhs", "source_system"):
            assert got[key] == want[key], (
                f"{want['lhs']} {key}: expected {want[key]}, got {got[key]}"
            )
        contributions = [
            {"rhs": term["expr"], "origins": term["origins"]} for term in got["contributions"]
        ]
        assert contributions == want["contributions"], f"{want['lhs']} contributions"


def check_wire_case(adapter, case):
    """`tests/conformance/flatten_wire`: the flattened system after `Expand`."""
    directory = TESTS / "conformance/flatten_wire"
    want = json.loads((directory / case["golden"]).read_bytes())
    flat = flatten(adapter, directory / case["fixture"])
    equations = [{"lhs": eq["lhs"], "rhs": eq["rhs"]} for eq in flat["equations"]]
    assert normalize(equations) == normalize(want["equations"]), "equations"
    assert normalize(flat["field_ics"]) == normalize(want["field_ics"]), "field_ics"
    shapes = {
        name: item.get("shape")
        for key in ("state_variables", "parameters", "observed_variables")
        for name, item in flat[key].items()
    }
    assert shapes == want["shapes"], "shapes"


def check_corpus(adapter, corpus, cases, key, unscored, check):
    """Score every case: all but `unscored` match, and those fail as listed."""
    unknown = unscored.keys() - {case[key] for case in cases}
    assert not unknown, f"{corpus}: unscored cases that no longer exist: {sorted(unknown)}"
    failures = []
    for case in cases:
        try:
            if case[key] in unscored:
                code, _ = unscored[case[key]]
                fixture = TESTS / "conformance/flatten_wire" if check is check_wire_case else TESTS
                expect_failure(adapter, fixture / case["fixture"], code)
            else:
                check(adapter, case)
        except (AssertionError, KeyError) as error:
            failures.append(f"{case[key]}: {str(error)[:600]}")
    assert not failures, "\n".join([f"{corpus}: {len(failures)} failed", *failures])
    print(f"{corpus}: {len(cases) - len(unscored)} of {len(cases)} cases match")
    for name, (code, reason) in unscored.items():
        print(f"  not scored: {name} ({code}): {reason}")


def check_shared_corpora(adapter):
    corpus = shared_corpus()
    check_corpus(adapter, "flatten", corpus["cases"], "id", UNSCORED_CASES, check_shared_case)
    wire = json.loads((TESTS / "conformance/flatten_wire/cases.json").read_bytes())["cases"]
    check_corpus(adapter, "flatten_wire", wire, "name", UNSCORED_WIRE_CASES, check_wire_case)
    for case in corpus["refusals"]:
        fixture = case["fixture"]
        code = (
            REFUSAL_CODES_BY_FIXTURE.get(fixture)
            or case.get("code")
            or REFUSAL_CODES[case["error"]]
        )
        expect_failure(adapter, TESTS / fixture, code)
    print(f"flatten: {len(corpus['refusals'])} refusals match")


def check_join_names(adapter):
    """CONFORMANCE §5.5.6: join names are references, and loop symbols are not."""

    def at(name, *loops):
        return {"op": "index", "args": [name, *loops]}

    # `src` is a parameter and also a loop symbol of the node that joins on it;
    # `cells` is an index set; `W` and `k` are parameters.
    body = {
        "op": "faq",
        "args": ["W"],
        "output_idx": ["src"],
        "ranges": {"src": {"from": "recs"}, "c": {"from": "cells"}},
        "join": [
            {"on": [["src", "k"], ["cells", "In.k2"]]},
            {"overlap": {"src_env": ["W", "W"], "tgt_env": ["E", "E"], "eps": 0.0}},
        ],
        "expr": {"op": "*", "args": [at("W", "src"), at("E", "c"), "q"]},
    }

    def parameter(shape):
        return {"type": "parameter", "shape": shape, "default": 1}

    document = {
        "esm": "2.6.0",
        "metadata": {"name": "JoinNames"},
        "index_sets": {
            "cells": {"kind": "interval", "size": 4},
            "recs": {"kind": "interval", "size": 3},
        },
        "models": {
            "A": {
                "variables": {
                    "y": {"type": "unknown", "shape": ["recs"]},
                    "src": {"type": "parameter", "default": 1},
                    "q": {"type": "parameter", "default": 1},
                    "W": parameter(["recs"]),
                    "E": parameter(["cells"]),
                    "k": parameter(["cells"]),
                },
                "equations": [{"lhs": "y", "rhs": body}],
                "subsystems": {"In": {"variables": {"k2": parameter(["cells"])}}},
            },
            "B": {"variables": {"edge": parameter(["cells"])}},
        },
    }
    want = {
        **body,
        "args": ["A.W"],
        "join": [
            {"on": [["src", "A.k"], ["cells", "A.In.k2"]]},
            {"overlap": {"src_env": ["A.W", "A.W"], "tgt_env": ["A.E", "A.E"], "eps": 0.0}},
        ],
        "expr": {"op": "*", "args": [at("A.W", "src"), at("A.E", "c"), "A.q"]},
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "join_names.esm"
        got = flatten(adapter, write_document(path, document))["equations"][0]["rhs"]
        assert got == want, got
        # A removing variable_map carries the join names with it.
        for transform in ({"transform": "param_to_var"}, {}):
            edge = {"type": "variable_map", "from": "B.edge", "to": "A.E", **transform}
            document["coupling"] = [edge]
            flat = flatten(adapter, write_document(path, document))
            got = flat["equations"][0]["rhs"]
            assert got == respell(want, {"A.E": "B.edge"}), (transform, got)
            assert "A.E" not in json.dumps(got) and "A.E" not in flat["parameters"]


def check_child_fields(adapter):
    """§4.9.5: a name is resolved in every field that holds an expression.

    An `integral`, whose bounds are two more, is refused before resolution.
    """

    def model(rhs):
        return {
            "esm": "2.6.0",
            "metadata": {"name": "ChildFields"},
            "index_sets": {"x": {"kind": "interval", "size": 3}},
            "models": {
                "M": {
                    "variables": {
                        "y": {"type": "unknown", "shape": ["x"]},
                        "a": {"type": "parameter", "shape": ["x"], "default": 1},
                    },
                    "equations": [{"lhs": "y", "rhs": rhs}],
                }
            },
        }

    element = {"op": "index", "args": ["a", "i"]}
    node = {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}}}
    fields = {
        "expr": {**node, "expr": "nothere"},
        "filter": {**node, "expr": element, "filter": {"op": ">", "args": ["nothere", 0]}},
        "key": {**node, "expr": element, "key": "nothere"},
        "values": {
            "op": "makearray",
            "args": [],
            "output_idx": ["i"],
            "regions": [[[1, 3]]],
            "values": ["nothere"],
        },
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "child_field.esm"
        for rhs in fields.values():
            expect_failure(
                adapter, write_document(path, model(rhs)), "undefined_variable", "nothere"
            )
        # Its declared twin resolves, so the field and not the form is refused.
        for field in ("expr", "filter"):
            rhs = json.loads(json.dumps(fields[field]).replace('"nothere"', json.dumps(element)))
            flatten(adapter, write_document(path, model(rhs)))


def check_region_cover(adapter):
    """§4.9.4: the refusal names the unknown and the element."""
    fixtures = TESTS / "conformance/array_region_cover/fixtures"
    flatten(adapter, fixtures / "cover_exact.esm")
    for name in ("cover_gap.esm", "cover_overlap.esm"):
        expect_failure(adapter, fixtures / name, "equation_count_mismatch", "Rod.u[9]")
    flatten(adapter, fixtures / "cover_stepped_exact.esm")
    for name, element in (("cover_stepped_gap.esm", "2"), ("cover_stepped_overlap.esm", "1")):
        expect_failure(adapter, fixtures / name, "equation_count_mismatch", f"Rod.u[{element}]")
    # The gap again, its interior subscript `i + 1` respelled `1 * i + 1`: that
    # form is not analysed, so the cover is not checked and nothing is refused.
    document = json.loads((fixtures / "cover_gap.esm").read_bytes())
    equations = document["models"]["Rod"]["equations"]
    interior = next(eq for eq in equations if eq["lhs"]["op"] == "faq")
    subscript = interior["lhs"]["expr"]["args"][0]["args"][1]
    subscript["args"][0] = {"op": "*", "args": [1, subscript["args"][0]]}
    with tempfile.TemporaryDirectory() as directory:
        flatten(adapter, write_document(Path(directory) / "scaled.esm", document))


def check_reaction_forms(adapter):
    corpus = json.loads((TESTS / "conformance/reactions/lowering_form.json").read_bytes())
    for case in corpus["cases"]:
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory) / f"{case['name']}.esm"
            fixture.write_text(json.dumps(case["document"]), encoding="utf-8")
            flat = flatten(adapter, fixture)
        assert len(flat["equations"]) == len(case["flatten"]), case["name"]
        for got, want in zip(flat["equations"], case["flatten"], strict=True):
            # A lifted equation carries the lift's own wrapper and the operator's
            # term; the corpus pins only the reaction system's contribution.
            if case["lifted"]:
                own = [{"component": case["system"]}]
                got["contributions"] = [c for c in got["contributions"] if c["origins"] == own]
                got["rhs"] = got["contributions"][0]["expr"]
            else:
                lhs = {"op": "D", "args": [want["species"]], "wrt": "t"}
                assert got["lhs"] == lhs, case["name"]
            # A JSON integer and float compare equal in Python, but the lowering
            # contract also pins the literal kind.
            assert json.dumps(got["rhs"], sort_keys=True) == json.dumps(
                want["contribution"], sort_keys=True
            ), (case["name"], want["species"], got["rhs"])
            assert got["contributions"] == [
                {"expr": got["rhs"], "origins": [{"component": case["system"]}]}
            ], (case["name"], want["species"])


def check_expanded_transform_provenance(adapter):
    fixture = TESTS / "conformance/expression_templates/coupling_transform_expression/fixture.esm"
    document = json.loads(fixture.read_bytes())
    document["models"]["Sink"]["expression_templates"]["double_plus"]["body"] = "x"
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / fixture.name
        path.write_text(json.dumps(document), encoding="utf-8")
        flat = flatten(adapter, path)
    assert "Sink.F_in" in flat["observed_variables"]
    target = next(eq for eq in flat["equations"] if eq["lhs"] == "Sink.F_in")
    assert target["rhs"] == "Src.F"
    assert target["contributions"] == [{"expr": "Src.F", "origins": [{"coupling": 0}]}]


def check_nested_transform_order(adapter):
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "NestedTransformOrder"},
        "models": {
            "Parent": {
                "subsystems": {
                    "Child": {
                        "variables": {"q": {"type": "unknown"}, "gain": {"type": "parameter"}},
                        "equations": [{"lhs": "q", "rhs": "gain"}],
                    },
                    "LaterSibling": {
                        "variables": {"q": {"type": "unknown"}},
                        "equations": [{"lhs": "q", "rhs": 0}],
                    },
                },
            },
            "Source": {"variables": {"x": {"type": "parameter", "default": 1}}},
        },
        "coupling": [
            {
                "type": "variable_map",
                "from": "Source.x",
                "to": "Parent.Child.gain",
                "transform": {"op": "+", "args": ["Source.x", 1]},
            }
        ],
    }
    with tempfile.TemporaryDirectory() as directory:
        flat = flatten(adapter, write_document(Path(directory) / "nested.esm", document))
    assert [eq["lhs"] for eq in flat["equations"]] == [
        "Parent.Child.q",
        "Parent.Child.gain",
        "Parent.LaterSibling.q",
    ]


def check_last_cell_transform_order(adapter):
    cells = {
        f"Cell{i:04}": {
            "variables": {"q": {"type": "unknown"}},
            "equations": [{"lhs": "q", "rhs": 0}],
        }
        for i in range(2048)
    }
    last = next(reversed(cells))
    cells[last]["variables"]["gain"] = {"type": "parameter"}
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "LastCellTransform"},
        "models": {
            "Parent": {"subsystems": cells},
            "Source": {"variables": {"x": {"type": "parameter", "default": 1}}},
        },
        "coupling": [
            {
                "type": "variable_map",
                "from": "Source.x",
                "to": f"Parent.{last}.gain",
                "transform": {"op": "+", "args": ["Source.x", 1]},
            }
        ],
    }
    with tempfile.TemporaryDirectory() as directory:
        flat = flatten(adapter, write_document(Path(directory) / "cells.esm", document))
    assert [eq["lhs"] for eq in flat["equations"]] == [
        *(f"Parent.{name}.q" for name in cells),
        f"Parent.{last}.gain",
    ]


def check_coupled_mount(adapter):
    directory = "conformance/expression_templates/coupling_transform_rule_and_import"
    mounted = flatten(adapter, f"{directory}/mounted.esm")
    inline = flatten(adapter, f"{directory}/fixture.esm")
    assert mounted == inline, "mounting the receiver changed the flattened system"
    target = next(eq for eq in mounted["equations"] if eq["lhs"] == "Sink.F_in")
    assert target["contributions"] == [{"expr": target["rhs"], "origins": [{"coupling": 0}]}]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adapter", type=Path, default=DEFAULT_ADAPTER)
    args = parser.parse_args()
    check_reaction_mount(args.adapter)
    check_mounted_data_sources(args.adapter)
    check_conflicting_derivatives(args.adapter)
    check_observed_cycles(args.adapter)
    check_pre_update(args.adapter)
    check_coupled_tendency(args.adapter)
    check_reaction_parameter_updates(args.adapter)
    check_reaction_forms(args.adapter)
    check_expanded_transform_provenance(args.adapter)
    check_coupled_mount(args.adapter)
    check_invalid_documents(args.adapter)
    check_duplicate_component_load_refusal(args.adapter)
    check_load_refusals(args.adapter)
    check_owner_relative_references(args.adapter)
    check_empty_key_refusals(args.adapter)
    check_whole_system_balance(args.adapter)
    check_index_set_conflict_messages(args.adapter)
    check_scoped_refusals(args.adapter)
    check_couple_refusals(args.adapter)
    check_translate_endpoints(args.adapter)
    check_dotted_key_before_coupling(args.adapter)
    check_indexed_connectors(args.adapter)
    check_nested_transform_order(args.adapter)
    check_last_cell_transform_order(args.adapter)
    check_operator_compose(args.adapter)
    check_initialization_coordinates(args.adapter)
    check_scoped_legacy_initialization(args.adapter)
    check_shared_corpora(args.adapter)
    check_region_cover(args.adapter)
    check_join_names(args.adapter)
    check_child_fields(args.adapter)
    print("Lean flattening conformance passed")


if __name__ == "__main__":
    main()
