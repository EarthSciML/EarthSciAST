#!/usr/bin/env python3
"""Compare Lean rewrite projections with the shared operator corpus."""

from __future__ import annotations

import argparse
import difflib
import json
import subprocess
import tempfile
from functools import partial
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "tests/conformance/expression_templates"
NESTED_MOUNTS = ROOT / "tests/fixtures/mount_edge_injection_nested"
REACTION_MOUNTS = ROOT / "tests/conformance/toplevel_reaction_system_ref"
INVALID = ROOT / "tests/invalid"
DEFAULT_ADAPTER = ROOT / "formal/.lake/build/bin/esm-lean"
EXPANDED = (
    "arrhenius_smoke",
    "constrained_match_scope",
    "faq_reduction_pattern",
    "fixpoint_nested_deriv",
    "godunov_beats_inner_deriv",
    "opacity_rule_replacement",
    "operator_call_by_name",
    "per_variable_scheme_literal_args",
    "ranges_from_param",
    "ranges_param",
    "rewrite_in_template_body",
    "rule_writes_reference",
    "scalar_field_param",
    "shadowed_match_scope",
    "where_reads_variables",
    "template_instance_variants",
    "time_axis_in_definition",
    "two_div_two_meshes",
    "where_priority_declaration_order",
)
ROOTS = (
    "placeholder_call",
    "reference_only_round_trip",
    "rewrite_in_template_body",
    "rule_writes_reference",
)
EMITTED = (
    "emit_materialized_registry",
    "emit_rename_dotted_keys",
    "old_names",
    "opacity_negative",
    "opacity_priority_shadowing",
    "opacity_rule_replacement",
    "placeholder_call",
    "reference_only_round_trip",
    "rewrite_in_template_body",
    "rewrite_shared_by_unreached_entry",
    "rule_writes_reference",
    "template_instance_variants",
    "vector_calculus_import",
)
IMPORTS = (
    "import_diamond",
    "import_library_enum",
    "import_rebind_keyed_factors",
    "import_rename_diamond",
    "import_rename_integral_axis",
    "import_rename_name_keyed_map_entries",
    "import_rename_two_instances",
    "import_smoke",
    "import_symbolic_binding",
    "import_where_rename_two_instances",
    "metaparam_axis_name_collision",
    "metaparam_structural_field_collision",
    "rewrite_shared_by_unreached_entry",
)
DOCUMENTS = (
    ("coupling_transform_expression", "expanded"),
    ("coupling_transform_expression", "emitted"),
    ("coupling_transform_rule_and_import", "expanded"),
    ("coupling_transform_rule_and_import", "emitted"),
    ("inject_coupling_entry", "expanded"),
    ("inject_subsystem_ref", "expanded"),
    ("mount_host_rule", "expanded"),
)
DOCUMENT_ERRORS = (
    ("operator_arity_mismatch/body_used_in_subsystem.esm", "operator_arity_mismatch"),
    ("coupling_transform_rule_and_import/axis_capture.esm", "unsupported_construct"),
    ("inject_coupling_entry/neg_target_unknown.esm", "operator_inject_target_unknown"),
    ("inject_coupling_entry/neg_target_is_loader.esm", "operator_inject_target_not_component"),
    ("inject_coupling_entry/neg_nested_mount_target.esm", "operator_inject_target_not_component"),
)
NESTED_MOUNT_PATHS = (
    ("nested_self_import.esm", "Leaf", ("sd",)),
    ("nested_model_mount.esm", "L", ("sd",)),
    ("nested_subsystem_mount.esm", "Root", ("L", "sd")),
    ("nested_depth2_mount.esm", "Root", ("L", "mid", "deep")),
)
ERRORS = (
    ("constraint_unknown_index_set", "fixture.esm", "error.json"),
    ("nonterminating_rewrite", "fixture.esm", "error.json"),
    ("operator_arity_mismatch", "fixture.esm", "error.json"),
    ("operator_defines_core_op", "fixture.esm", "error.json"),
    ("import_library_enum_undeclared", "fixture.esm", "error.json"),
    ("import_library_enum_undeclared", "fixture_importer_declares.esm", "error.json"),
    ("import_where_rename_unknown_index_set", "fixture.esm", "error.json"),
    ("rewrite_depth_through_bodies", "chain_depth_65.esm", "error_chain_depth_65.json"),
)
INVALID_LOAD = (
    "body_apply_cycle.esm",
    "body_chain_too_deep.esm",
    "import_cycle_a.esm",
    "import_name_conflict.esm",
    "import_not_library.esm",
    "import_unknown_only.esm",
    "index_set_conflict.esm",
    "makearray_region_defect_order.esm",
    "makearray_region_inverted.esm",
    "makearray_region_out_of_range.esm",
    "metaparameter_inexact_division.esm",
    "metaparameter_unbound.esm",
    "metaparameter_unbound_at_mount.esm",
    "mount_rename_unknown_index_set.esm",
    "mount_rename_unknown_index_set_toplevel.esm",
    "rebind_unknown_free_name.esm",
    "rename_collision.esm",
    "rename_invalid_identifier.esm",
    "rename_unknown_name.esm",
    "root_templates_with_models.esm",
    "subsystem_index_set_conflict.esm",
    "subsystem_ref_is_library.esm",
)
COLLECTIONS = ("equations", "initialization_equations", "reactions", "constraint_equations")


def component(document):
    components = document.get("models", {}) | document.get("reaction_systems", {})
    [(name, value)] = components.items()
    return name, value


def run(adapter, *args, timeout=None):
    return subprocess.run(
        [str(adapter), *map(str, args)], capture_output=True, check=False, timeout=timeout
    )


def rewrite(adapter, fixture, mode):
    document = json.loads(fixture.read_bytes())
    name = component(document)[0] if "models" in document or "reaction_systems" in document else "_"
    options = [f"--{mode}"] if mode != "roots" else []
    return run(adapter, "rewrite-templates", *options, fixture, name)


def compare(adapter, directory, fixture, expected, mode):
    actual = rewrite(adapter, directory / fixture, mode)
    if actual.returncode:
        raise AssertionError(actual.stderr.decode().strip())
    golden = run(adapter, "canon", directory / expected)
    if golden.returncode:
        raise AssertionError(golden.stderr.decode().strip())
    normalized = json.loads(golden.stdout)
    _, authored = component(normalized)
    projection = {key: authored[key] for key in COLLECTIONS if key in authored}
    result = json.loads(actual.stdout)
    if mode == "emitted":
        if "operators" in authored:
            projection["operators"] = authored["operators"]
        if "index_sets" in normalized:
            projection["index_sets"] = normalized["index_sets"]
    if result != projection:
        raise AssertionError(f"expected {projection!r}\nactual   {result!r}")
    if mode == "emitted":
        check_emitted(adapter, directory / expected, result, actual.stdout)


def check_emitted(adapter, golden, result, emitted_bytes):
    document = json.loads(golden.read_bytes())
    _, expected = component(document)
    definitions = expected.get("operators", expected.get("expression_templates", {}))
    names = list(result.get("operators", {}))
    if names != list(definitions):
        raise AssertionError(f"definition order: expected {list(definitions)}, got {names}")
    # Reload the actual projection in the golden's resolved document envelope.
    # The envelope supplies declarations whose projection this command omits.
    expected.pop("expression_templates", None)
    expected.update({key: value for key, value in result.items() if key != "index_sets"})
    if "index_sets" in result:
        document["index_sets"] = result["index_sets"]
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "emitted.esm"
        path.write_text(json.dumps(document, ensure_ascii=False), encoding="utf-8")
        reloaded = rewrite(adapter, path, "emitted")
    if reloaded.returncode:
        raise AssertionError(f"reload: {reloaded.stderr.decode().strip()}")
    if reloaded.stdout != emitted_bytes:
        raise AssertionError(f"reload changed emitted projection: {reloaded.stdout.decode()}")


def check_document(adapter, name, mode):
    directory = CORPUS / name
    command = ("rewrite-templates", f"--{mode}", "--document")
    actual = run(adapter, *command, directory / "fixture.esm")
    if actual.returncode:
        raise AssertionError(actual.stderr.decode().strip())
    golden = run(adapter, "canon", directory / f"{mode}.esm")
    if golden.returncode:
        raise AssertionError(golden.stderr.decode().strip())
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "resolved.esm"
        path.write_bytes(actual.stdout)
        normalized = run(adapter, "canon", path)
        reloaded = run(adapter, *command, path)
    if normalized.returncode:
        raise AssertionError(normalized.stderr.decode().strip())
    expected_doc = json.loads(golden.stdout)
    actual_doc = json.loads(normalized.stdout)
    if mode == "expanded":
        # Expanded goldens recorded the format revision current when produced.
        expected_doc.pop("esm")
        actual_doc.pop("esm")
    if actual_doc != expected_doc:
        expected_lines = json.dumps(expected_doc, indent=2, sort_keys=True).splitlines()
        actual_lines = json.dumps(actual_doc, indent=2, sort_keys=True).splitlines()
        diff = difflib.unified_diff(expected_lines, actual_lines, "expected", "actual", lineterm="")
        raise AssertionError("\n".join(diff))
    if reloaded.returncode:
        raise AssertionError(f"reload: {reloaded.stderr.decode().strip()}")
    if reloaded.stdout != actual.stdout:
        raise AssertionError("reload changed whole-document bytes")


def check_nested_mount(adapter, fixture, model, path):
    actual = run(adapter, "rewrite-templates", "--expanded", "--document", NESTED_MOUNTS / fixture)
    if actual.returncode:
        raise AssertionError(actual.stderr.decode().strip())
    target = json.loads(actual.stdout)["models"][model]
    for subsystem in path:
        target = target["subsystems"][subsystem]
    expected = [{"lhs": "y", "rhs": {"op": "*", "args": [2, "x_in"]}}]
    if target["equations"] != expected:
        raise AssertionError(f"expected {expected!r}, got {target['equations']!r}")


def check_mounted_transform(adapter):
    directory = CORPUS / "coupling_transform_rule_and_import"
    for mode in ("--emitted", "--expanded"):
        command = ("rewrite-templates", mode, "--document")
        mounted = run(adapter, *command, directory / "mounted.esm")
        inline = run(adapter, *command, directory / "fixture.esm")
        if mounted.returncode or inline.returncode:
            raise AssertionError((mounted.stderr or inline.stderr).decode().strip())
        if mounted.stdout != inline.stdout:
            raise AssertionError(f"{mode}: mounted document differs from the inline document")
        with tempfile.TemporaryDirectory() as scratch:
            resolved = Path(scratch) / "resolved.esm"
            resolved.write_bytes(mounted.stdout)
            reloaded = run(adapter, *command, resolved)
        if reloaded.returncode or reloaded.stdout != mounted.stdout:
            raise AssertionError(f"{mode}: reload changed mounted rewrite bytes")


def check_bound_name_constraint(adapter):
    """A name its node binds (esm-spec §4.3 "Shadowing") names no declaration, so a
    `where` on the declared shape rejects it (§9.6.1)."""

    def sine(name):
        return {"op": "sin", "args": [name]}

    def fired(name):
        return {"op": "+", "args": [5, name]}

    def terms(free, bound):
        """`z` outside any binder, under two binders of it, and under a node of
        another operator, whose `var` binds nothing; and `y` beside a binder."""
        loop = {"output_idx": ["z"], "ranges": {"z": {"from": "c"}}}
        bounds = {"var": "z", "lower": 0, "upper": 1}
        return [
            free("z"),
            {"op": "faq", "args": [], "expr": bound("z"), **loop},
            {"op": "integral", "args": [bound("z")], **bounds},
            {"op": "integral", "args": [free("y")], **bounds},
            {"op": "transform", "args": [free("z")], "var": "z"},
        ]

    shaped = {"type": "unknown", "units": "1", "shape": ["c"]}
    rule = {
        "params": ["p"],
        "match": sine("p"),
        "where": {"p": {"shape": ["c"]}},
        "body": fired("p"),
    }
    document = {
        "esm": "2.7.0",
        "metadata": {"name": "bound_name_constraint"},
        "index_sets": {"c": {"kind": "interval", "size": 2}},
        "models": {
            "A": {
                "variables": {"u": shaped, "y": shaped, "z": shaped},
                "equations": [{"lhs": "u", "rhs": {"op": "+", "args": terms(sine, sine)}}],
                "operators": {"scoped": rule},
            }
        },
    }
    with tempfile.TemporaryDirectory() as scratch:
        path = Path(scratch) / "bound_name.esm"
        path.write_text(json.dumps(document))
        actual = rewrite(adapter, path, "expanded")
    if actual.returncode:
        raise AssertionError(actual.stderr.decode().strip())
    result = json.loads(actual.stdout)["equations"][0]["rhs"]["args"]
    expected = terms(fired, sine)
    if result != expected:
        raise AssertionError(f"expected {expected!r}, got {result!r}")


def check_called_bodies(case, adapter):
    """The calls refused for what the called body does with them (esm-spec §9.6.3
    constraint 5)."""
    directory = CORPUS / case
    want = json.loads((directory / "expected.json").read_bytes())
    refused = {name: want["code"] for name in want["load_refuses"]}
    for name in want["load_refuses"] + want["valid"]:
        actual = run(adapter, "rewrite-templates", "--document", directory / name)
        code = json.loads(actual.stderr)["code"] if actual.returncode else None
        if code != refused.get(name):
            raise AssertionError(f"{name}: expected {refused.get(name)}, got {code}")
    for name in want["flatten_refuses"]:
        actual = run(adapter, "flatten", directory / name)
        if not actual.returncode or json.loads(actual.stderr)["code"] != want["code"]:
            raise AssertionError(f"{name}: expected {want['code']} at flatten")


def check_reaction_mounts(adapter):
    cases = json.loads((REACTION_MOUNTS / "expected.json").read_bytes())
    command = ("rewrite-templates", "--emitted", "--document")
    for fixture, inline in cases["loads"].items():
        actual = run(adapter, *command, REACTION_MOUNTS / fixture)
        expected = run(adapter, *command, REACTION_MOUNTS / inline)
        if actual.returncode or expected.returncode:
            raise AssertionError(
                f"{fixture}: {(actual.stderr or expected.stderr).decode().strip()}"
            )
        actual_doc = json.loads(actual.stdout)
        expected_doc = json.loads(expected.stdout)
        for key in ("models", "reaction_systems"):
            if actual_doc.get(key) != expected_doc.get(key):
                raise AssertionError(f"{fixture}: mounted {key} differ from {inline}")
    for fixture in cases["load_errors"]:
        actual = run(adapter, *command, REACTION_MOUNTS / fixture)
        try:
            check_error(actual, "unresolved_subsystem_ref")
        except (AssertionError, KeyError, ValueError) as error:
            raise AssertionError(f"{fixture}: {error}") from error


def check_forwarded_axis_conflict(adapter):
    fixtures = ROOT / "tests/valid"
    command = ("rewrite-templates", "--emitted", "--document")
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        for name in ("column", "grid_lib", "nested", "nested_4"):
            filename = f"mount_forwarded_axis_{name}.esm"
            (root / filename).write_bytes((fixtures / filename).read_bytes())
        large = root / "mount_forwarded_axis_nested.esm"
        small = root / "mount_forwarded_axis_nested_4.esm"
        host = root / "host.esm"
        host.write_text(
            json.dumps(
                {
                    "esm": "1.1.0",
                    "metadata": {"name": "forwarded_axis_conflict"},
                    "models": {"A": {"ref": large.name}, "B": {"ref": small.name}},
                }
            )
        )
        conflict = run(adapter, *command, host)
        check_error(conflict, "subsystem_index_set_conflict")
        detail = json.loads(conflict.stderr)["detail"]
        remedy = f"Set index_set_rename at {large.resolve()}:Wrap.col or {small.resolve()}:Wrap.col"
        assert remedy in detail, detail
        assert (root.resolve() / "mount_forwarded_axis_column.esm").as_posix() in detail, detail

        wrapper = json.loads(small.read_text())
        wrapper["models"]["Wrap"]["subsystems"]["col"]["index_set_rename"] = {"lev": "soil_lev"}
        small.write_text(json.dumps(wrapper))
        resolved = run(adapter, *command, host)
        assert resolved.returncode == 0, resolved.stderr.decode()
        axes = json.loads(resolved.stdout)["index_sets"]
        assert (axes["lev"]["size"], axes["soil_lev"]["size"]) == (59, 4), axes


def compare_error(adapter, fixture, diagnostic):
    actual = rewrite(adapter, fixture, "expanded")
    check_error(actual, diagnostic)


def check_index_set_sizes(adapter):
    """A negative size is refused, and a root's open one; 0 and a library's open size are not."""
    command = ("rewrite-templates", "--expanded", "--document")
    for case in ("literal", "folded", "mounted"):
        fixture = INVALID / f"index_set_size_negative_{case}.esm"
        check_error(run(adapter, *command, fixture), "index_set_size_negative")
    fixture = INVALID / "index_set_size_undeclared_metaparameter.esm"
    check_error(run(adapter, *command, fixture), "metaparameter_unbound")
    for case in ("zero_folded", "open_library"):
        fixture = ROOT / "tests/valid" / f"index_set_size_{case}.esm"
        loaded = run(adapter, *command, fixture)
        if loaded.returncode:
            raise AssertionError(f"{fixture.name}: {loaded.stderr.decode().strip()}")


def check_error(actual, diagnostic):
    if actual.returncode != 1 or json.loads(actual.stderr)["code"] != diagnostic:
        raise AssertionError(f"expected {diagnostic}, got {actual.stderr.decode().strip()}")


def check_shared_bodies(adapter):
    def reference(index):
        return {"op": "apply_operator", "args": [], "name": f"node_{index}", "bindings": {}}

    # The 24 shared bodies describe more than 16 million leaves if expanded.
    operators = {
        f"node_{index}": {
            "params": [],
            "body": {"op": "+", "args": [reference(index + 1), reference(index + 1)]},
        }
        for index in range(24)
    }
    # k is undeclared, so its capture must survive as one candidate through
    # the DAG without rejecting the document or duplicating it at each level.
    operators["over"] = {
        "params": ["p"],
        "body": {"op": "integral", "var": "k", "lower": 0, "upper": 1, "args": ["p"]},
    }
    operators["node_24"] = {
        "params": [],
        "body": {"op": "apply_operator", "args": [], "name": "over", "bindings": {"p": "k"}},
    }
    equations = [{"lhs": "out", "rhs": reference(0)}]
    document = {
        "esm": "2.4.0",
        "metadata": {"name": "SharedRewriteBodies"},
        "models": {
            "Probe": {
                "variables": {"out": {"type": "unknown"}},
                "operators": operators,
                "equations": equations,
            }
        },
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "shared_bodies.esm"
        path.write_text(json.dumps(document), encoding="utf-8")
        actual = run(adapter, "rewrite-templates", path, "Probe", timeout=30)
    if actual.returncode or json.loads(actual.stdout) != {"equations": equations}:
        raise AssertionError(f"reference-preserving rewrite failed: {actual.stderr.decode()}")


def check_imported_dependency_of_unused_definition(adapter):
    helper = {"params": [], "body": 3}
    unused = {
        "params": [],
        "body": {"op": "apply_operator", "args": [], "name": "helper", "bindings": {}},
    }
    document = {
        "esm": "2.4.0",
        "metadata": {"name": "UnusedDefinitionDependency"},
        "models": {
            "Probe": {
                "operators": {"unused": unused},
                "operator_imports": [{"ref": "library.esm"}],
                "variables": {"out": {"type": "unknown"}},
                "equations": [{"lhs": "out", "rhs": 7}],
            }
        },
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "fixture.esm"
        library = {"esm": "2.4.0", "metadata": {"name": "Library"}, "operators": {"helper": helper}}
        (path.parent / "library.esm").write_text(json.dumps(library), encoding="utf-8")
        path.write_text(json.dumps(document), encoding="utf-8")
        actual = rewrite(adapter, path, "emitted")
        if actual.returncode:
            raise AssertionError(actual.stderr.decode().strip())
        _, model = component(document)
        model.pop("operator_imports")
        model["operators"]["helper"] = helper
        path.write_text(json.dumps(document), encoding="utf-8")
        check_emitted(adapter, path, json.loads(actual.stdout), actual.stdout)


def check_unused_symbolic_import_binding(adapter):
    document = {
        "esm": "2.4.0",
        "metadata": {"name": "UnusedSymbolicImportBinding"},
        "metaparameters": {"D": {"type": "integer", "default": 2}},
        "models": {
            "Probe": {
                "operator_imports": [{"ref": "wrapper.esm", "bindings": {"K": "D"}}],
                "variables": {"out": {"type": "unknown"}},
                "equations": [{"lhs": "out", "rhs": 7}],
            }
        },
    }
    library = {
        "esm": "2.4.0",
        "metadata": {"name": "Library"},
        "metaparameters": {"N": {"type": "integer"}},
        "operators": {
            "helper": {"params": [], "body": 3},
            "filtered": {"params": [], "body": "N"},
        },
    }
    wrapper = {
        "esm": "2.4.0",
        "metadata": {"name": "Wrapper"},
        "metaparameters": {"K": {"type": "integer"}},
        "operators": {},
        "operator_imports": [
            {
                "ref": "library.esm",
                "only": ["helper"],
                "bindings": {"N": {"op": "/", "args": [2, "K"]}},
            }
        ],
    }
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "fixture.esm"
        (path.parent / "library.esm").write_text(json.dumps(library), encoding="utf-8")
        (path.parent / "wrapper.esm").write_text(json.dumps(wrapper), encoding="utf-8")
        path.write_text(json.dumps(document), encoding="utf-8")
        actual = rewrite(adapter, path, "expanded")
        if actual.returncode:
            raise AssertionError(actual.stderr.decode().strip())
        document["metaparameters"]["D"]["default"] = 0
        path.write_text(json.dumps(document), encoding="utf-8")
        compare_error(adapter, path, "metaparameter_type_error")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adapter", type=Path, default=DEFAULT_ADAPTER)
    args = parser.parse_args()
    cases = [
        *((name, "fixture.esm", "expanded.esm", "expanded") for name in EXPANDED + IMPORTS),
        (
            "import_library_enum",
            "fixture_importer_redeclares.esm",
            "expanded_importer_redeclares.esm",
            "expanded",
        ),
        *((name, "fixture.esm", "emitted.esm", "roots") for name in ROOTS),
        *((name, "fixture.esm", "emitted.esm", "emitted") for name in EMITTED),
        *(
            ("import_order_determinism", f"fixture_{case}.esm", f"expanded_{case}.esm", "expanded")
            for case in ("import_order", "priority_override")
        ),
        (
            "rewrite_depth_through_bodies",
            "chain_depth_64.esm",
            "expanded_chain_depth_64.esm",
            "expanded",
        ),
    ]
    failed = []
    for name, fixture, expected, mode in cases:
        try:
            compare(args.adapter, CORPUS / name, fixture, expected, mode)
        except (AssertionError, ValueError) as error:
            failed.append(f"{name}/{expected} ({mode}): {error}")
    for name, mode in DOCUMENTS:
        try:
            check_document(args.adapter, name, mode)
        except (AssertionError, KeyError, ValueError) as error:
            failed.append(f"{name} (whole document, {mode}): {error}")
    for fixture, model, path in NESTED_MOUNT_PATHS:
        try:
            check_nested_mount(args.adapter, fixture, model, path)
        except (AssertionError, KeyError, ValueError) as error:
            failed.append(f"{fixture} (nested mount): {error}")
    for fixture, diagnostic in DOCUMENT_ERRORS:
        try:
            actual = run(
                args.adapter, "rewrite-templates", "--expanded", "--document", CORPUS / fixture
            )
            check_error(actual, diagnostic)
        except (AssertionError, KeyError, ValueError) as error:
            failed.append(f"{fixture} (whole-document diagnostic): {error}")
    errors = [
        (CORPUS / name / fixture, json.loads((CORPUS / name / expected).read_bytes())["code"])
        for name, fixture, expected in ERRORS
    ]
    invalid_diagnostics = json.loads((INVALID / "expected_errors.json").read_bytes())
    errors.extend(
        (INVALID / "template_imports" / file, invalid_diagnostics[file]["resolver_error_code"])
        for file in INVALID_LOAD
    )
    for fixture, diagnostic in errors:
        try:
            compare_error(args.adapter, fixture, diagnostic)
        except (AssertionError, ValueError) as error:
            failed.append(f"{fixture.relative_to(ROOT)}: {error}")
    checks = {
        "coupling transform using mounted receiver operators": check_mounted_transform,
        "`where` on a name its node binds": check_bound_name_constraint,
        "variables a loop captures": partial(check_called_bodies, "captured_free_name"),
        "arguments a loop captures": partial(check_called_bodies, "captured_argument"),
        "calls in scalar fields": partial(check_called_bodies, "call_in_scalar_field"),
        "top-level reaction mounts": check_reaction_mounts,
        "conflict between forwarded mount axes": check_forwarded_axis_conflict,
        "negative index-set sizes": check_index_set_sizes,
        "shared body DAG": check_shared_bodies,
        "unused definition's imported dependency": check_imported_dependency_of_unused_definition,
        "unused symbolic import binding": check_unused_symbolic_import_binding,
    }
    for name, check in checks.items():
        try:
            check(args.adapter)
        except (AssertionError, ValueError, subprocess.TimeoutExpired) as error:
            failed.append(f"{name}: {error}")
    for failure in failed:
        print(failure)
    total = (
        len(cases)
        + len(DOCUMENTS)
        + len(NESTED_MOUNT_PATHS)
        + len(DOCUMENT_ERRORS)
        + len(errors)
        + len(checks)
    )
    print(f"Lean rewrite conformance: {total - len(failed)}/{total} passed")
    return bool(failed)


if __name__ == "__main__":
    raise SystemExit(main())
