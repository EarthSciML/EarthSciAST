"""Mount-edge index-set renaming (esm-spec §4.7 "Mount-edge index-set renaming").

The fix for EarthSciML/EarthSciAST#198 item 4. ``index_sets`` is a
DOCUMENT-scoped registry, so a document that mounts a 59-layer atmospheric
column and a 4-layer soil column — both of which spell their axis ``lev``,
because both come from the same one-dimensional column family at different
lengths — hits the §4.7 deep-equal-or-error merge and fails with
``subsystem_index_set_conflict``. That scoping is load-bearing (``shape``,
``{"from"}``, ``from_faq``, §11.2 dimensionality, §9.6.1 ``where`` constraints
and §2.1 ``coordinates`` all resolve against the one registry), so the fix is
not to re-scope it but to let the ASSEMBLER say "this mount's ``lev`` is not
that mount's ``lev``" at the edge.
"""

from __future__ import annotations

import json
import os
import re
import shutil

import pytest

from earthsci_ast import load_path
from earthsci_ast.lower_expression_templates import ExpressionTemplateError
from earthsci_ast.parse import CircularReferenceError

TESTS = os.path.join(os.path.dirname(__file__), "..", "..", "..", "tests")


def _fixture(rel: str) -> str:
    return os.path.normpath(os.path.join(TESTS, rel))


def test_two_columns_with_one_axis_name_coexist_under_a_mount_rename():
    doc = load_path(_fixture("valid/mount_rename_two_columns.esm"))
    assert doc.index_sets["lev"]["size"] == 59, doc.index_sets
    assert doc.index_sets["soil_lev"]["size"] == 4, doc.index_sets


def test_mount_rename_rewrites_shape_and_range_in_the_mounted_component():
    # Transitivity (esm-spec §4.7): a `shape` list that still said `lev` would
    # resolve against the 59-layer axis and allocate 59 soil layers.
    doc = load_path(_fixture("valid/mount_rename_two_columns.esm"))
    host = doc.models["Host"]
    soil = host.subsystems["Soil"]
    assert soil.variables["Tsoil"].shape == ["soil_lev"]
    rhs = json.loads(json.dumps(soil.equations[0].rhs, default=lambda o: o.__dict__))
    assert "soil_lev" in json.dumps(rhs), rhs
    atm = host.subsystems["Atm"]
    assert atm.variables["T"].shape == ["lev"], "the un-renamed mount is untouched"


def test_without_the_rename_the_two_columns_still_collide(tmp_path):
    # The un-fixed behavior is preserved: the field is opt-in, and omitting it
    # leaves the §4.7 deep-equal-or-error merge exactly as it was.
    host = {
        "esm": "1.0.0",
        "metadata": {"name": "collide", "description": "no mount-edge rename"},
        "models": {
            "Host": {
                "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                        "rhs": {"op": "*", "args": [-0.5, "x"]},
                    }
                ],
                "subsystems": {
                    "Atm": {"ref": _fixture("valid/mount_rename_atm_column.esm")},
                    "Soil": {"ref": _fixture("valid/mount_rename_soil_column.esm")},
                },
            }
        },
    }
    p = tmp_path / "collide.esm"
    p.write_text(json.dumps(host))
    with pytest.raises(ExpressionTemplateError) as exc:
        load_path(str(p))
    assert exc.value.code == "subsystem_index_set_conflict"
    # The sharpened diagnostic names BOTH definitions and the remedy.
    msg = str(exc.value)
    assert "size=4" in msg and "size=59" in msg, msg
    assert "index_set_rename" in msg, msg


def test_mount_rename_unknown_index_set_is_a_loud_load_error():
    # Renames never invent names — the §9.7.7 rule at a mount edge.
    with pytest.raises(ExpressionTemplateError) as exc:
        load_path(_fixture("invalid/template_imports/mount_rename_unknown_index_set.esm"))
    assert exc.value.code == "subsystem_index_set_rename_unknown_name"
    assert "celsl" in str(exc.value)


def test_two_rename_keys_onto_one_target_is_a_collision(tmp_path):
    # esm-spec §4.7 "Mount-edge index-set renaming", Checks: post-rename names
    # MUST be distinct within one edge. `subsystem_mesh_lib.esm` declares two
    # axes, so mapping both onto `merged` is the minimal violation. Without this
    # the second write would silently win and one axis would vanish from the
    # registry it was supposed to reach.
    host = {
        "esm": "1.0.0",
        "metadata": {"name": "rename_collision", "description": "two keys, one target"},
        "models": {
            "Host": {
                "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                        "rhs": {"op": "*", "args": [-0.5, "x"]},
                    }
                ],
                "subsystems": {
                    "M": {
                        "ref": _fixture("valid/subsystem_mesh_lib.esm"),
                        "index_set_rename": {"cells": "merged", "vertices": "merged"},
                    }
                },
            }
        },
    }
    p = tmp_path / "rename_collision.esm"
    p.write_text(json.dumps(host))
    with pytest.raises(ExpressionTemplateError) as exc:
        load_path(str(p))
    assert exc.value.code == "operator_import_rename_collision"
    assert "merged" in str(exc.value)


def _join_leaf() -> dict:
    """A leaf whose `aggregate` joins on a loop symbol against an index set.

    Modelled on ``tests/valid/faq/join_moves_running_exhaust.esm``: each
    ``on`` pair is ``[loop symbol, index set]``, which is exactly the mix the
    rename rule has to tell apart.
    """
    return {
        "esm": "1.1.0",
        "metadata": {"name": "join_leaf", "description": "aggregate join on an axis"},
        "index_sets": {
            "sourceType": {"kind": "categorical", "members": ["onroad", "nonroad"]},
        },
        "models": {
            "Leaf": {
                "variables": {
                    "e": {"type": "unknown", "units": "1", "shape": ["sourceType"], "default": 1.0}
                },
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["e"], "wrt": "t"},
                        "rhs": {
                            "op": "faq",
                            "args": [],
                            "output_idx": ["src"],
                            "semiring": "sum_product",
                            "reduce": "+",
                            "ranges": {"src": {"from": "sourceType"}},
                            "join": [{"on": [["src", "sourceType"]]}],
                            "expr": {
                                "op": "*",
                                "args": [-1.0, {"op": "index", "args": ["e", "src"]}],
                            },
                        },
                    }
                ],
            }
        },
    }


def test_mount_rename_rewrites_a_join_on_axis_but_not_its_loop_symbol(tmp_path):
    # esm-spec §4.7 transitivity list / §9.7.7: an `aggregate` `join` clause's
    # `on` key column follows the rename IFF it names a renamed index set. An
    # `on` pair here is [loop symbol, index set]: `src` is bound by the node's
    # own `ranges` and must stay, `sourceType` is the axis and must move. Left
    # unrewritten, the join would key against an axis the merged registry no
    # longer holds.
    leaf = tmp_path / "join_leaf.esm"
    leaf.write_text(json.dumps(_join_leaf()))
    host = {
        "esm": "1.0.0",
        "metadata": {"name": "join_host", "description": "renames the joined axis"},
        "models": {
            "Host": {
                "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                        "rhs": {"op": "*", "args": [-0.5, "x"]},
                    }
                ],
                "subsystems": {
                    "L": {
                        "ref": str(leaf),
                        "index_set_rename": {"sourceType": "atm_sourceType"},
                    }
                },
            }
        },
    }
    p = tmp_path / "join_host.esm"
    p.write_text(json.dumps(host))

    doc = load_path(str(p))
    assert "atm_sourceType" in doc.index_sets
    assert "sourceType" not in doc.index_sets

    sub = doc.models["Host"].subsystems["L"]
    assert sub.variables["e"].shape == ["atm_sourceType"]
    rhs = json.loads(json.dumps(sub.equations[0].rhs, default=lambda o: o.__dict__))
    emitted = json.dumps(rhs)
    # The axis moved; the loop symbol did not.
    assert '"atm_sourceType"' in emitted
    assert '"sourceType"' not in emitted.replace('"atm_sourceType"', "")
    assert '"src"' in emitted


def test_the_rename_applies_at_a_top_level_model_ref_mount_too():
    # esm-spec §4.7 "Where it applies": the field is normative at BOTH mount
    # forms, "with the same meaning and the same pipeline", because "a binding
    # MUST NOT make the two forms differ". This fixture is the assembly above
    # written at the other attachment point, so the two must come out the same
    # apart from where each component lands.
    doc = load_path(_fixture("valid/mount_rename_two_columns_toplevel.esm"))
    assert doc.index_sets["lev"]["size"] == 59, doc.index_sets
    assert doc.index_sets["soil_lev"]["size"] == 4, doc.index_sets
    # Each component lands as a TOP-LEVEL system under its mount key, which is
    # what makes a `Soil.Tsoil` coupling endpoint resolve with no rewriting.
    assert doc.models["Soil"].variables["Tsoil"].shape == ["soil_lev"]
    assert doc.models["Atm"].variables["T"].shape == ["lev"]


def test_an_unknown_rename_key_is_refused_at_a_top_level_model_ref_mount_too():
    with pytest.raises(ExpressionTemplateError) as excinfo:
        load_path(_fixture("invalid/template_imports/mount_rename_unknown_index_set_toplevel.esm"))
    assert "subsystem_index_set_rename_unknown_name" in str(excinfo.value)
    assert "celsl" in str(excinfo.value)
    # The diagnostic says which mount form it is talking about.
    assert "top-level model ref" in str(excinfo.value)


def test_a_mounted_assembly_resolves_through_at_a_top_level_model_ref():
    # esm-spec §4.7 "Two mount forms, one mechanism": the top-level form lands
    # its component as a TOP-LEVEL system, which is exactly what the form
    # mounts — so it has to compose with itself. A binding that resolves one
    # level deep picks the leaf's own UNRESOLVED ``{"ref": ...}`` dict out of
    # its ``models`` and treats it as the component; here that used to be
    # ``AttributeError: 'dict' object has no attribute 'name'``.
    doc = load_path(_fixture("valid/mount_chain_outer.esm"))
    assert doc.models["Deep"].variables["Tsoil"].shape == ["soil_lev"]
    # The axis name the INNER edge chose reaches the OUTER document's registry.
    assert doc.index_sets["soil_lev"]["size"] == 4, doc.index_sets
    assert "lev" not in doc.index_sets, doc.index_sets


def test_a_mounted_assembly_resolves_through_at_a_subsystem_ref_too():
    # Which attachment point mounted a file cannot change what that file IS.
    doc = load_path(_fixture("valid/mount_chain_via_subsystem.esm"))
    deep = doc.models["Host"].subsystems["Deep"]
    assert not isinstance(deep, dict), f"a bare mount edge was spliced in: {deep}"
    assert deep.variables["Tsoil"].shape == ["soil_lev"]
    assert doc.index_sets["soil_lev"]["size"] == 4, doc.index_sets


def test_a_mount_cycle_across_the_chain_is_reported(tmp_path):
    # Composition without cycle detection is unbounded recursion. The chain is
    # path-scoped, so the same component file may be mounted by several keys —
    # only a cycle ALONG THE CURRENT PATH is the error.
    def doc(name: str, ref: str) -> str:
        return json.dumps(
            {
                "esm": "1.0.0",
                "metadata": {"name": name, "description": "mount cycle probe"},
                "models": {"M": {"ref": ref}},
            }
        )

    (tmp_path / "a.esm").write_text(doc("a", "./b.esm"))
    (tmp_path / "b.esm").write_text(doc("b", "./a.esm"))
    (tmp_path / "root.esm").write_text(doc("root", "./a.esm"))

    with pytest.raises(CircularReferenceError) as excinfo:
        load_path(str(tmp_path / "root.esm"))
    assert "ircular" in str(excinfo.value)


def test_toplevel_reaction_system_ref_is_mounted():
    """esm-spec §4.7 "Two mount forms, one mechanism": a top-level
    ``reaction_systems.<k>`` ``{ref}`` mounts the leaf's reaction system under the
    key, through the same edge pipeline as a top-level ``models.<k>`` ``{ref}``.
    The shared contract for the form is
    ``tests/conformance/toplevel_reaction_system_ref/``."""
    fixture = os.path.join(
        TESTS, "fixtures", "mount_form_unsupported", "toplevel_reaction_system_ref.esm"
    )
    rs = load_path(fixture).reaction_systems["Chem"]
    assert sorted(s.name for s in rs.species) == ["A", "B"]
    assert len(rs.reactions) == 1


def _toplevel_rs_components(path: str) -> tuple:
    """The ``models`` and ``reaction_systems`` blocks of ``path`` after load and emit."""
    from earthsci_ast.serialize import to_json

    doc = json.loads(to_json(load_path(path)))
    return doc.get("models"), doc.get("reaction_systems")


TOPLEVEL_RS_DIR = os.path.join(TESTS, "conformance", "toplevel_reaction_system_ref")
with open(os.path.join(TOPLEVEL_RS_DIR, "expected.json")) as _f:
    TOPLEVEL_RS_EXPECTED = json.load(_f)


@pytest.mark.parametrize("fixture", sorted(TOPLEVEL_RS_EXPECTED["loads"]))
def test_toplevel_reaction_system_ref_loads_as_if_written_inline(fixture):
    """``tests/conformance/toplevel_reaction_system_ref/`` ``loads``: each mount
    loads to the same ``models`` and ``reaction_systems`` as its inline twin."""
    assert "python" in TOPLEVEL_RS_EXPECTED["implemented_by"]
    inline = TOPLEVEL_RS_EXPECTED["loads"][fixture]
    got = _toplevel_rs_components(os.path.join(TOPLEVEL_RS_DIR, fixture))
    want = _toplevel_rs_components(os.path.join(TOPLEVEL_RS_DIR, inline))
    assert got == want


@pytest.mark.parametrize("fixture", sorted(TOPLEVEL_RS_EXPECTED["load_errors"]))
def test_toplevel_reaction_system_ref_bad_mount_is_refused(fixture):
    """``load_errors``: each listed binding refuses the fixture with that code."""
    want = TOPLEVEL_RS_EXPECTED["load_errors"][fixture]
    code = next((c for c, bindings in want.items() if "python" in bindings), None)
    with pytest.raises(Exception) as info:
        load_path(os.path.join(TOPLEVEL_RS_DIR, fixture))
    if code is not None:
        assert getattr(info.value, "code", None) == code, info.value
        assert info.value.path.startswith("/reaction_systems/"), info.value.path


def test_toplevel_reaction_system_ref_runs_the_edge_pipeline(tmp_path):
    """The reaction-system form runs the whole edge pipeline (esm-spec §4.7): the
    edge's ``bindings`` close the leaf, its ``index_sets`` merge into the mounting
    document, and ``index_set_rename`` applies."""
    leaf = {
        "esm": "1.0.0",
        "metadata": {"name": "rs_leaf", "description": "probe"},
        "metaparameters": {"N": {"type": "integer", "default": 2}},
        "index_sets": {"x": {"kind": "interval", "size": "N"}},
        "reaction_systems": {
            "Chem": {
                "species": {"A": {"units": "1", "default": 1.0}},
                "parameters": {"k": {"units": "1/s", "default": 0.3}},
                "reactions": [
                    {
                        "id": "R1",
                        "substrates": [{"species": "A", "stoichiometry": 1}],
                        "products": None,
                        "rate": "k",
                    }
                ],
            }
        },
    }
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))

    def load(edge):
        host = {
            "esm": "1.0.0",
            "metadata": {"name": "rs_host", "description": "probe"},
            "reaction_systems": {"Chem": {"ref": "./leaf.esm", **edge}},
        }
        (tmp_path / "host.esm").write_text(json.dumps(host))
        return load_path(str(tmp_path / "host.esm"))

    assert load({}).index_sets["x"]["size"] == 2
    assert load({"bindings": {"N": 5}}).index_sets["x"]["size"] == 5
    renamed = load({"index_set_rename": {"x": "y"}}).index_sets
    assert "x" not in renamed and renamed["y"]["size"] == 2


# The shared flatten corpus holds the renames that are accepted (tier `mount_rename`).
@pytest.mark.parametrize(
    "name", ["rename_scope_nested_only_axis.esm", "rename_scope_nested_only_axis_toplevel.esm"]
)
def test_a_rename_of_an_axis_only_a_nested_mount_declares_is_refused(name):
    # That axis is renamed at its own edge (esm-spec §4.7).
    with pytest.raises(ExpressionTemplateError, match="index_set_rename_unknown_name"):
        load_path(_fixture(f"fixtures/mount_edge_rename_nested_scope/{name}"))


# --- Issue #1230: a diagnostic about an axis only a nested mount contributes
# points to that mount's edge, the one place a rename is accepted.


@pytest.fixture
def nested_axis_dir(tmp_path):
    """A copy of the shared fixtures a test may edit."""
    root = tmp_path / "docs"
    shutil.copytree(_fixture("fixtures/mount_nested_axis_messages"), root)
    return root


def _follow_nested_axis_advice(message):
    """Write the edge ``message`` suggests into the file it names; returns both."""
    found = re.search(
        r"nested mount's edge, in (.+), not at the outer edge: (\{.*?\}\})\.", message
    )
    assert found, message
    file, edge = found[1], json.loads(found[2])

    def put(node):
        if not isinstance(node, dict):
            return
        if node.get("ref") == edge["ref"]:
            node.update(edge)
        for value in node.values():
            put(value)

    with open(file) as f:
        doc = json.load(f)
    put(doc)
    with open(file, "w") as f:
        json.dump(doc, f)
    return file, edge


@pytest.mark.parametrize(
    ("root", "through", "holder", "to"),
    [
        ("conflict_nested.esm", "./sub.esm", "sub.esm", "src_cells_2"),
        ("conflict_nested_subsystem.esm", "./sub.esm", "sub.esm", "src_cells_2"),
        ("conflict_nested_twice.esm", "./mid.esm", "sub.esm", "src_cells_2"),
        ("conflict_nested_renamed.esm", "./sub_cells.esm", "sub_cells.esm", "cells_2"),
    ],
)
def test_a_conflict_over_a_nested_axis_points_to_the_edge_that_can_rename_it(
    nested_axis_dir, root, through, holder, to
):
    path = str(nested_axis_dir / root)
    with pytest.raises(ExpressionTemplateError) as err:
        load_path(path)
    assert err.value.code == "subsystem_index_set_conflict"
    assert f"from subsystem ref '{through}'" in str(err.value)
    file, edge = _follow_nested_axis_advice(str(err.value))
    assert file == str(nested_axis_dir / holder)
    assert edge == {"ref": "./leaf.esm", "index_set_rename": {"src_cells": to}}
    assert load_path(path).index_sets[to]["size"] == 77


def test_a_conflict_over_an_own_axis_suggests_this_edge(nested_axis_dir):
    with pytest.raises(ExpressionTemplateError) as err:
        load_path(str(nested_axis_dir / "conflict_direct.esm"))
    assert str(err.value).endswith(
        ', e.g. {"ref": "./leaf.esm", "index_set_rename": {"src_cells": "src_cells_2"}}.'
    )


def test_renaming_a_nested_axis_on_the_outer_edge_points_to_the_nested_edge(nested_axis_dir):
    with pytest.raises(ExpressionTemplateError) as err:
        load_path(str(nested_axis_dir / "rename_nested.esm"))
    assert err.value.code == "subsystem_index_set_rename_unknown_name"
    file, edge = _follow_nested_axis_advice(str(err.value))
    assert file == str(nested_axis_dir / "sub.esm")
    assert edge == {"ref": "./leaf.esm", "index_set_rename": {"src_cells": "src_cells_leaf"}}
    # The same document without the outer rename.
    fixed = load_path(str(nested_axis_dir / "conflict_nested.esm"))
    assert fixed.index_sets["src_cells_leaf"]["size"] == 77


def test_a_refused_rename_whose_nested_mount_does_not_resolve_keeps_its_code(nested_axis_dir):
    # The search for the nested edge fails; the refusal is reported without it.
    (nested_axis_dir / "leaf.esm").unlink()
    with pytest.raises(ExpressionTemplateError) as err:
        load_path(str(nested_axis_dir / "rename_nested.esm"))
    assert err.value.code == "subsystem_index_set_rename_unknown_name"
    assert "nested mount's edge" not in str(err.value)


def test_shared_nested_axis_requires_both_renames(nested_axis_dir):
    path = str(nested_axis_dir / "conflict_shared.esm")
    with pytest.raises(ExpressionTemplateError) as err:
        load_path(path)
    message = str(err.value)
    assert "Rename all contributing edges together" in message
    edits = [
        _follow_nested_axis_advice(part)
        for part in message.splitlines()
        if "nested mount's edge" in part
    ]
    assert {file for file, _ in edits} == {
        str(nested_axis_dir / name) for name in ("shared.esm", "sub_cells.esm")
    }
    assert load_path(path).index_sets["cells_2"]["size"] == 77


def test_rename_example_escapes_ref():
    from earthsci_ast.template_imports import rename_example

    ref = r'..\mesh\a"leaf.esm'
    assert json.loads(rename_example(ref, "cells", "cells_2"))["ref"] == ref
