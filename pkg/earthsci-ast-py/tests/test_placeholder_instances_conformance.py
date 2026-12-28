"""Cross-language conformance for the intermediate equations of an operator model.

Drives the shared manifest at ``tests/conformance/placeholder_instances/``
(esm-spec §6.4, "Intermediate equations"; CONFORMANCE_SPEC §5.63): an observed
unknown of an operator model that depends on ``_var`` exists once per matched
state, in the instance scope of that state (``Advection.Chemistry.O3.flux``).

The tests below the manifest's pin what it leaves to each binding: that
``validate`` resolves an instance's name as ``flatten`` does, and that the
places outside an equation which can name an intermediate follow the same rule.
"""

from __future__ import annotations

import copy
import json
import warnings

import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast import canonicalize_document, flatten, load_path, load_string, validate
from earthsci_ast.flatten import (
    OperatorComposeNoMergeError,
    OperatorComposeUnresolvedTranslateError,
    PlaceholderInstanceAmbiguousError,
    PlaceholderScopeNameTakenError,
    PlaceholderUnknownNotRepeatedError,
    UnresolvedScopedRefError,
    VariableMapUnresolvedEndpointError,
)
from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.serialize import _serialize_expression

CATEGORY_DIR = CONFORMANCE_DIR / "placeholder_instances"
MANIFEST = json.loads((CATEGORY_DIR / "manifest.json").read_text(encoding="utf-8"))

ERROR_FOR_CODE = {
    error.code: error
    for error in (
        PlaceholderInstanceAmbiguousError,
        PlaceholderScopeNameTakenError,
        PlaceholderUnknownNotRepeatedError,
        OperatorComposeNoMergeError,
    )
}
# Two sites give one code: a `translate` endpoint, and any other reference.
ERROR_FOR_CODE["unresolved_scoped_ref"] = (
    OperatorComposeUnresolvedTranslateError,
    UnresolvedScopedRefError,
)


def _by_id(entries):
    return pytest.mark.parametrize("case", entries, ids=[c["id"] for c in entries])


def _flatten_reporting(file):
    """``file`` flattened, with the text of every warning flatten reports."""
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        flat = flatten(file)
    return flat, [str(w.message) for w in caught]


def _written(expr):
    """An expression as ``canonicalize_document`` writes it (API_SPEC §5.4)."""
    return canonicalize_document(_serialize_expression(expr))


def _equations(flat):
    return [{"lhs": _written(eq.lhs), "rhs": _written(eq.rhs)} for eq in flat.equations]


def test_the_manifest_is_in_scope_and_not_empty():
    assert "python" in MANIFEST["bindings_required"]
    assert MANIFEST["cases"] and MANIFEST["refusals"]
    assert {r["code"] for r in MANIFEST["refusals"]} == set(ERROR_FOR_CODE)


@_by_id(MANIFEST["cases"])
def test_the_flattened_system_is_the_recorded_one(case):
    path = CATEGORY_DIR / case["path"]
    file = load_path(str(path))
    result = validate(file)
    assert result.is_valid, result

    flat, messages = _flatten_reporting(file)

    solved_for = [n for n in flat.state_variables if n not in flat.observed_variables]
    assert solved_for == case["state_variables"]
    assert list(flat.observed_variables) == case["observed_variables"]
    assert _equations(flat) == canonicalize_document(case["equations"])
    assert flat.metadata.merged_variable_renames == case["merged_variable_renames"]
    assert flat.metadata.placeholder_instances == case["placeholder_instances"]
    for name, fields in case.get("declarations", {}).items():
        declared = flat.observed_variables[name]
        assert declared.name == name
        assert {f: getattr(declared, f) for f in fields} == fields

    if case["warning"] is None:
        assert messages == []
    else:
        (message,) = messages
        assert message.startswith(case["warning"])
        listed = message.split("unmatched dependent variable(s): ")[1].split(". The ")[0]
        assert listed.split(", ") == case["warning_names"]


@_by_id(MANIFEST["refusals"])
def test_the_refusal_is_the_recorded_one(case):
    file = load_path(str(CATEGORY_DIR / case["path"]))
    with pytest.raises(ERROR_FOR_CODE[case["code"]]) as refusal:
        _flatten_reporting(file)
    message = str(refusal.value)
    assert case["code"] in message
    at = [message.index(name) for name in case["message_names"]]
    assert at == sorted(at)


# --------------------------------------------------------------------------- #
# What the manifest leaves to each binding
# --------------------------------------------------------------------------- #


def _document(name):
    return json.loads((CATEGORY_DIR / "fixtures" / f"{name}.esm").read_text(encoding="utf-8"))


def _flat(document):
    return _flatten_reporting(load_string(json.dumps(document)))[0]


def test_the_placeholder_stands_for_no_algebraic_unknown():
    """``_var`` stands for the target's ODE states only (esm-spec §6.4). It used
    to stand for ``Chem.h`` too: the operator then wrote a second equation for
    it, and the document was refused with ``equation_count_mismatch``."""
    document = _document("several_states")
    chem = document["models"]["Chem"]
    chem["variables"]["h"] = {"type": "unknown", "units": "1", "default": 1.0}
    chem["equations"].append({"lhs": 0, "rhs": {"op": "-", "args": ["h", "a"]}})
    flat = _flat(document)
    assert "Adv.Chem.a.flux" in flat.observed_variables
    assert not [n for n in flat.observed_variables if n.startswith("Adv.Chem.h")]
    assert list(flat.algebraic_variables) == ["Chem.h"]


def test_the_placeholder_stands_for_no_arrayed_observed():
    """An arrayed observed is in ``state_variables`` too, and ``_var`` used to
    stand for it: ``m[i] = i a`` silently became ``D(m) = i a + u m``."""

    def over_cells(body):
        return {"op": "faq", "args": [], "expr": body, "output_idx": ["i"], "ranges": {"i": [1, 2]}}

    document = _document("several_states")
    document["index_sets"] = {"x": {"kind": "interval", "size": 2}}
    chem, operator = document["models"]["Chem"], document["models"]["Adv"]
    chem["variables"]["m"] = {"type": "unknown", "units": "1", "shape": ["x"]}
    definition = {
        "lhs": over_cells({"op": "index", "args": ["m", "i"]}),
        "rhs": over_cells({"op": "*", "args": ["i", "a"]}),
    }
    chem["equations"].append(definition)
    operator["variables"] = {"u": operator["variables"]["u"]}
    operator["equations"] = [
        {
            "lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
            "rhs": {"op": "*", "args": ["u", "_var"]},
        }
    ]
    flat = _flat(document)
    assert list(flat.observed_variables) == ["Chem.m"]
    assert _equations(flat)[2] == json.loads(
        json.dumps(canonicalize_document(definition))
        .replace('"m"', '"Chem.m"')
        .replace('"a"', '"Chem.a"')
    )


@pytest.mark.parametrize("name", ["Adv.Chem.a.nothing", "Adv.Chem.z.flux", "Adv.Chem.flux"])
def test_a_coupling_endpoint_that_names_no_instance_is_refused(name):
    document = _document("read_by_full_name")
    document["coupling"][0]["from"] = name
    with pytest.raises(VariableMapUnresolvedEndpointError):
        _flat(document)


def test_an_event_that_names_no_instance_is_refused():
    document = _document("event_several_states")
    event = document["models"]["Adv"]["continuous_events"][0]
    event["conditions"][0]["args"][0] = "Adv.Chem.c.flux"
    with pytest.raises(UnresolvedScopedRefError, match="Adv.Chem.c.flux"):
        _flat(document)


def test_a_scope_that_a_merge_renames_onto_a_subsystem_is_refused():
    document = _document("state_merged_away_after")
    document["models"]["Adv"]["subsystems"] = {
        "Other": {"variables": {"p": {"type": "parameter", "default": 1.0}}, "equations": []}
    }
    with pytest.raises(PlaceholderScopeNameTakenError, match="Adv.Other"):
        _flat(document)


def test_two_states_merged_into_one_have_one_scope():
    """Both instances are then the same definition, and one stands for both."""
    document = _document("state_merged_away_after")
    document["coupling"].append(copy.deepcopy(document["coupling"][1]))
    document["coupling"][2]["translate"] = {"Other.y": "Chem.b"}
    del document["models"]["Diag"]
    flat = _flat(document)
    assert list(flat.observed_variables) == ["Adv.twice", "Adv.Other.y.flux", "Adv.Other.y.slope"]
    assert len(flat.equations) == 4
    renames = flat.metadata.merged_variable_renames
    assert renames["Adv.Chem.a.flux"] == renames["Adv.Chem.b.flux"] == "Adv.Other.y.flux"
    assert renames["Adv.flux"] == "Adv.Other.y.flux"


def test_the_authored_name_in_a_coupling_entry_names_the_one_instance():
    document = _document("ambiguous_in_variable_map")
    chem = document["models"]["Chem"]
    del chem["variables"]["b"], chem["equations"][1]
    flat = _flat(document)
    (kept,) = (eq for eq in flat.equations if eq.lhs == "Diag.kept")
    assert _written(kept.rhs) == {"op": "*", "args": [5, "Adv.Chem.a.flux"]}


def _with_event(document):
    """``document`` with the event of the ``event_several_states`` fixture."""
    source = _document("event_several_states")["models"]["Adv"]
    operator = document["models"]["Adv"]
    operator["variables"]["count"] = source["variables"]["count"]
    operator["equations"].append(source["equations"][-1])
    operator["continuous_events"] = source["continuous_events"]
    return document


def test_an_event_reads_the_one_instance_by_the_authored_name():
    flat = _flat(_with_event(_document("one_state")))
    (event,) = flat.continuous_events
    assert event.conditions[0].args[0] == "Adv.Chem.a.flux"


def test_an_event_reads_an_instance_by_its_full_name():
    document = _document("event_several_states")
    event = document["models"]["Adv"]["continuous_events"][0]
    event["conditions"][0]["args"][0] = "Adv.Chem.b.flux"
    (flattened,) = _flat(document).continuous_events
    assert flattened.conditions[0].args[0] == "Adv.Chem.b.flux"


@pytest.mark.parametrize(
    "update",
    [
        {"kind": "condition", "when": {"op": ">", "args": ["flux", 1]}, "expression": 2},
        {"kind": "schedule", "times": [1], "expression": "flux"},
        {
            "kind": "schedule",
            "times": [1],
            "handler": {"handler_id": "h", "read_vars": ["flux"], "read_params": []},
        },
    ],
    ids=["when", "expression", "read_vars"],
)
def test_an_update_of_the_operator_that_reads_a_repeated_unknown_is_refused(update):
    def updating(document):
        document["index_sets"] = {"cell": {"kind": "interval", "size": 2}}
        document["models"]["Adv"]["variables"]["held"] = {
            "type": "parameter",
            "units": "1/s",
            "shape": ["cell"],
            "default": 0.0,
            "update": copy.deepcopy(update),
        }
        return document

    with pytest.raises(PlaceholderUnknownNotRepeatedError, match="Adv.flux"):
        _flat(updating(_document("several_states")))
    rule = _flat(updating(_document("one_state"))).parameters["Adv.held"].update
    document, _ = _without_matched_states()
    with pytest.raises(UnresolvedScopedRefError, match=r"Adv\.flux"):
        _flat(updating(document))
    if "handler" not in update:
        named = rule.expression if update["kind"] == "schedule" else rule.when.args[0]
        assert named == "Adv.Chem.a.flux"


def test_a_guess_and_a_bound_follow_the_instances():
    document = _document("several_states")
    operator = document["models"]["Adv"]
    operator["variables"]["flux"]["ub"] = "slope"
    operator["guesses"] = {"flux": {"op": "*", "args": [2, "slope"]}}
    flat = _flat(document)
    assert flat.observed_variables["Adv.Chem.b.flux"].ub == "Adv.Chem.b.slope"
    assert {n: _written(g) for n, g in flat.guesses.items()} == {
        f"Adv.Chem.{x}.flux": {"op": "*", "args": [2, f"Adv.Chem.{x}.slope"]} for x in "ab"
    }


def test_the_order_of_the_entries_does_not_matter():
    document = _document("read_by_full_name")
    first = _flat(document)
    document["coupling"].reverse()
    second = _flat(document)
    assert _equations(first) == _equations(second)


def _asserted(document, component, assertion):
    """The one row of a test of ``component`` with ``assertion`` at time 0."""
    document["models"][component]["tests"] = [
        {
            "id": "t",
            "time_span": {"start": 0, "end": 0.1},
            "assertions": [{"time": 0, "expected": 0, **assertion}],
        }
    ]
    file = load_string(json.dumps(document))
    assert validate(file).is_valid
    (row,) = run_inline_tests(file)
    return row


@pytest.mark.parametrize("component", ["Adv", "Chem"])
def test_a_test_reads_an_instance_by_its_full_name(component):
    row = _asserted(_document("several_states"), component, {"variable": "Adv.Chem.b.flux"})
    assert row.actual == pytest.approx(6.0)
    at = {"variable": "Adv.Chem.a.flux", "coords": {"x": 1}}
    assert _asserted(_document("arrayed"), component, at).actual == pytest.approx(0.5)


@pytest.mark.parametrize("name", ["Adv.Chem.a.flux", "Adv.Other.y.flux"])
def test_a_test_reads_the_instance_of_a_merged_state_by_either_name(name):
    row = _asserted(_document("state_merged_away_after"), "Adv", {"variable": name})
    assert row.actual == pytest.approx(9.0), row


@pytest.mark.parametrize("name", ["flux", "Adv.flux"])
def test_a_test_reads_the_authored_name_when_it_has_one_instance(name):
    assert _asserted(_document("one_state"), "Adv", {"variable": name}).actual == pytest.approx(3.0)
    row = _asserted(_document("several_states"), "Adv", {"variable": name})
    assert row.actual is None
    assert "placeholder_instance_ambiguous" in row.message


def _without_matched_states():
    document = _document("state_merged_away_after")
    diag = document["models"].pop("Diag")
    chem = document["models"]["Chem"]
    del chem["variables"]["b"], chem["equations"][1]
    document["coupling"].reverse()
    document["coupling"][1]["require_match"] = False
    return document, diag


def test_no_instances_after_the_only_state_is_merged_away():
    document, diag = _without_matched_states()
    flat = _flat(document)
    assert list(flat.observed_variables) == ["Adv.twice"]
    assert len(flat.equations) == 2
    assert "_var" not in json.dumps(_equations(flat))

    document["models"]["Diag"] = {
        "variables": {"new": diag["variables"]["new"]},
        "equations": [{"lhs": "new", "rhs": "Adv.flux"}],
    }
    with pytest.raises(UnresolvedScopedRefError, match=r"Adv\.flux"):
        _flat(document)


def test_each_event_reads_its_local_observed_despite_a_removed_intermediate():
    document, _ = _without_matched_states()
    for name in ("First", "Second"):
        source = _document("event_several_states")["models"]["Adv"]
        source["continuous_events"][0]["name"] = name
        document["models"][name] = {
            "variables": {key: source["variables"][key] for key in ("count", "flux")},
            "equations": [source["equations"][-1], {"lhs": "flux", "rhs": 1}],
            "continuous_events": source["continuous_events"],
        }
    events = _flat(document).continuous_events
    assert [event.conditions[0].args[0] for event in events] == ["First.flux", "Second.flux"]


@pytest.mark.parametrize(
    "owner, ref, error",
    [
        ("Chem", "Adv.flux", PlaceholderInstanceAmbiguousError),
        ("Adv", "flux", PlaceholderUnknownNotRepeatedError),
    ],
)
def test_conversion_reads_an_intermediate(owner, ref, error):
    def updating(case):
        document = _document(case)
        document["data_sources"] = {
            "load": {"kind": "static", "source": {"url_template": "file:///unused.nc"}}
        }
        document["models"][owner]["variables"]["held"] = {
            "type": "parameter",
            "units": "1/s",
            "update": {
                "kind": "data",
                "source": "load",
                "from": {
                    "file_variable": "held",
                    "unit_conversion": {"op": "*", "args": ["held", ref]},
                },
            },
        }
        return _flat(document)

    with pytest.raises(error, match="Adv.flux"):
        updating("several_states")
    rule = updating("one_state").parameters[f"{owner}.held"].update
    assert list(rule.from_source.unit_conversion.args) == ["held", "Adv.Chem.a.flux"]


def test_long_dependency_chain_preserves_declaration_order():
    document = _document("several_states")
    adv = document["models"]["Adv"]
    for i in reversed(range(100)):
        name = f"step{i}"
        adv["variables"][name] = {"type": "unknown", "units": "1"}
        adv["equations"].append({"lhs": name, "rhs": f"step{i - 1}" if i else "_var"})
    flat = _flat(document)
    assert list(flat.observed_variables)[-200:] == [
        f"Adv.Chem.{state}.step{i}" for i in reversed(range(100)) for state in "ab"
    ]


def test_ambiguity_reports_first_declared_matching_intermediate():
    document = _document("several_states")
    document["models"]["Chem"]["guesses"] = {"a": {"op": "+", "args": ["Adv.slope", "Adv.flux"]}}
    with pytest.raises(PlaceholderInstanceAmbiguousError) as caught:
        _flat(document)
    assert caught.value.name == "Adv.flux"


def test_successful_expansion_skips_zero_state_cleanup():
    from importlib import import_module
    from unittest.mock import patch

    module = import_module("earthsci_ast.flatten")
    file = load_path(str(CATEGORY_DIR / "fixtures" / "several_states.esm"))
    with patch.object(module, "_expand_onto_states", wraps=module._expand_onto_states) as expand:
        flatten(file)
    expand.assert_called_once()
