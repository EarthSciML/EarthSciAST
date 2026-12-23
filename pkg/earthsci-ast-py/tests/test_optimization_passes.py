"""Named, switchable optimization passes (esm-libraries-spec §2.5.14): the
registry, the switches and the report of which passes ran."""

from __future__ import annotations

import pytest

from earthsci_ast import optimization_passes, pass_switches
from earthsci_ast.problem import esm_problem


def _doc():
    return {
        "esm": "2.0.0",
        "metadata": {"name": "passes"},
        "models": {
            "M": {
                "variables": {"x": {"type": "unknown", "default": 1.0}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                        "rhs": {"op": "*", "args": [-0.5, "x"]},
                    }
                ],
            }
        },
    }


def test_registry():
    passes = optimization_passes()
    names = [p.name for p in passes]
    assert len(set(names)) == len(names)
    assert names[0] == "projection_pushdown"
    for p in passes:
        assert p.level in ("document", "backend")
        if p.level == "document":
            assert p.backends == ()
        else:
            assert p.may_change == "nothing"
    assert passes[0].default_on is False


def test_report_names_every_document_pass():
    prob = esm_problem(_doc(), (0.0, 1.0))
    pushdown, power, simplification = prob.compiler_report.passes
    assert (pushdown.name, pushdown.level, pushdown.backend, pushdown.ran) == (
        "projection_pushdown",
        "document",
        None,
        False,
    )
    # Power lowering is on by default; the document has no power to rewrite.
    assert (power.name, power.level, power.backend, power.ran, power.fired) == (
        "power_lowering",
        "document",
        None,
        True,
        0,
    )
    # Simplification is on by default too; nothing here to rewrite either.
    assert (
        simplification.name,
        simplification.level,
        simplification.ran,
        simplification.fired,
    ) == ("simplification", "document", True, 0)


def test_switch_off_builds_the_same():
    # The pass off (its default) and the text form both build.
    for passes in ({"projection_pushdown": False}, "projection_pushdown=off"):
        prob = esm_problem(_doc(), (0.0, 1.0), passes=passes)
        assert not prob.compiler_report.passes[0].ran


@pytest.mark.parametrize(
    "passes",
    [
        {"no_such_pass": False},
        "projection_pushdown=maybe",
        "projection_pushdown",
        {"projection_pushdown": 1},
    ],
)
def test_bad_switches_are_refused(passes):
    with pytest.raises(ValueError):
        esm_problem(_doc(), (0.0, 1.0), passes=passes)
    # The same switches are refused without building anything.
    with pytest.raises(ValueError):
        pass_switches(passes)


def test_pass_switches_checks_without_building():
    assert pass_switches("projection_pushdown=on") == {"projection_pushdown": True}
    assert pass_switches({"projection_pushdown": False}) == {"projection_pushdown": False}
    assert pass_switches(None) == {}


def test_pushdown_rewrite_and_the_pass_off_contradict():
    with pytest.raises(ValueError, match="one switch"):
        esm_problem(
            _doc(), (0.0, 1.0), pushdown_rewrite=True, passes={"projection_pushdown": False}
        )


def test_a_non_object_document_keeps_the_loader_diagnostic(tmp_path):
    # With the pushdown pass on, a document that is not a JSON object reaches
    # the loader, which reports it, rather than failing in the model lookup.
    path = tmp_path / "array.esm"
    path.write_text("[]")
    with pytest.raises(Exception) as err:
        esm_problem(str(path), (0.0, 1.0), passes={"projection_pushdown": True})
    assert not isinstance(err.value, AttributeError)
