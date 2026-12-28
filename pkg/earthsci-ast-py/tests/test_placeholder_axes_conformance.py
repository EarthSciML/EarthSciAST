"""Cross-language conformance for the axes of ``_var``.

Drives the shared manifest at ``tests/conformance/placeholder_axes/`` (esm-spec
§6.4, "Axes of `_var`" and "Another operator model's intermediate";
CONFORMANCE_SPEC §5.64).
"""

from __future__ import annotations

import json
import warnings

import numpy as np
import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast import esm_problem, flatten, load_path, load_string, validate
from earthsci_ast.inline_tests import run_inline_tests

CATEGORY_DIR = CONFORMANCE_DIR / "placeholder_axes"
MANIFEST = json.loads((CATEGORY_DIR / "manifest.json").read_text(encoding="utf-8"))


def _by_id(entries):
    return pytest.mark.parametrize("case", entries, ids=[c["id"] for c in entries])


def _flatten_reporting(file):
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        flat = flatten(file)
    return flat, [str(w.message) for w in caught]


def test_the_manifest_is_in_scope_and_not_empty():
    assert "python" in MANIFEST["bindings_required"]
    assert MANIFEST["cases"] and MANIFEST["refusals"]


@_by_id(MANIFEST["cases"])
def test_names_shapes_and_values(case):
    file = load_path(str(CATEGORY_DIR / case["path"]))
    result = validate(file)
    assert result.is_valid, result
    flat, messages = _flatten_reporting(file)
    solved_for = [n for n in flat.state_variables if n not in flat.observed_variables]
    assert solved_for == case["state_variables"]
    assert list(flat.observed_variables) == case["observed_variables"]
    variables = {**flat.state_variables, **flat.observed_variables}
    assert {n: variables[n].shape for n in case["shapes"]} == case["shapes"]
    assert [m.split(":")[0] for m in messages] == ([case["warning"]] if case["warning"] else [])

    rows = run_inline_tests(file)
    assert rows and [r for r in rows if not r.passed] == []


def test_same_shape_species_share_frame_and_lift_each_term_once(monkeypatch):
    from earthsci_ast.placeholder_axes import StateFrame

    path = CATEGORY_DIR / "fixtures" / "state_with_its_axes_in_another_order.esm"
    document = json.loads(path.read_text())
    chem = document["models"]["Chem"]
    chem["variables"]["m"] = chem["variables"]["n"]
    chem["equations"].append(json.loads(json.dumps(chem["equations"][0]).replace('"n"', '"m"')))

    calls = []
    lift = StateFrame.lift

    def counted(frame, *args):
        calls.append(frame)
        return lift(frame, *args)

    monkeypatch.setattr(StateFrame, "lift", counted)
    flatten(load_string(json.dumps(document)))
    assert len(set(calls)) == 1
    assert len(calls) == 2 * len(document["models"]["Adv"]["equations"])


@_by_id(MANIFEST["refusals"])
def test_the_refusal_is_the_recorded_one(case):
    with pytest.raises(Exception) as refusal:
        _flatten_reporting(load_path(str(CATEGORY_DIR / case["path"])))
    message = str(refusal.value)
    codes = [code for code, _ in getattr(refusal.value, "findings", [])]
    assert case["code"] in (message.strip("[").split("]")[0].split(":")[0], *codes)
    for name in case["message_names"]:
        assert name in message


# --------------------------------------------------------------------------- #
# A state with an added axis has, slice by slice, the tendency of separate states
# --------------------------------------------------------------------------- #

NX, NY, NBIN = 4, 3, 2
SIZES = {"x": NX, "y": NY, "x_stag": NX + 1, "bin": NBIN}
UNKNOWN = {"type": "unknown", "units": "1"}


def _op(op, *args, **fields):
    return {"op": op, "args": list(args), **fields}


def _ix(name, *subscripts):
    return _op("index", name, *subscripts)


def _faq(output, ranges, expr, **fields):
    return _op("faq", output_idx=output, ranges=ranges, expr=expr, **fields)


def _over(*axes):
    return {f"_{a}": {"from": a} for a in axes}


def _faces(name):
    """The mean of the two cells beside each face in ``x``, 0 at the two ends."""
    mean = _op("*", 0.5, _op("+", _ix(name, _op("-", "i", 1), "j"), _ix(name, "i", "j")))
    return _op(
        "makearray",
        regions=[[[1, NX + 1], [1, NY]], [[2, NX], [1, NY]]],
        values=[0.0, _faq(["i", "j"], {"i": [2, NX], "j": [1, NY]}, mean)],
    )


DIVERGENCE = _faq(
    ["i", "j"],
    {"i": {"from": "x"}, "j": {"from": "y"}},
    _op("-", _ix("flux", "i", "j"), _ix("flux", _op("+", "i", 1), "j")),
)
FLUX = {**UNKNOWN, "shape": ["x_stag", "y"]}
RATE = {"type": "parameter", "units": "1/s", "shape": ["x"], "default": [0.1, 0.2, 0.3, 0.4]}
D_VAR = _op("D", "_var", wrt="t")
SUM = _faq([], {"k": {"from": "y"}}, _ix("_var", "i", "k"))
OPERATORS = {
    "elementwise": ({"rate": RATE}, [(D_VAR, _op("*", "rate", _op("exp", "_var")))]),
    "faces": ({"flux": FLUX}, [(D_VAR, DIVERGENCE), ("flux", _faces("_var"))]),
    "no declared shape": (
        {"rate": RATE, "loss": UNKNOWN},
        [(D_VAR, "loss"), ("loss", _op("*", "rate", "_var"))],
    ),
    "a sum over a used axis": (
        {"col": {**UNKNOWN, "shape": ["x"]}},
        [(D_VAR, _op("-", "col", "_var")), ("col", _faq(["i"], {"i": {"from": "x"}}, SUM))],
    ),
    "a scalar": (
        {"total": {**UNKNOWN, "shape": []}},
        [
            (D_VAR, _op("*", "total", "_var")),
            (
                "total",
                _faq([], {"i": {"from": "x"}, "k": {"from": "y"}}, _ix("_var", "i", "k")),
            ),
        ],
    ),
    "a makearray in an expression": (
        {"flux": FLUX},
        [(D_VAR, DIVERGENCE), ("flux", _op("*", 2.0, _faces("_var")))],
    ),
    "per cell": (
        {},
        [
            (
                _faq(["i", "j"], _over_cells := {"i": {"from": "x"}, "j": {"from": "y"}}, None),
                _faq(["i", "j"], _over_cells, _op("^", _ix("_var", "i", "j"), 2)),
            )
        ],
    ),
}
OPERATORS["per cell"][1][0][0]["expr"] = _op("D", _ix("_var", "i", "j"), wrt="t")


def _tendencies(states, operator, extra=None, **model):
    """``dx/dt`` of each of ``states`` (name to shape and values) under ``operator``."""
    variables, equations = operator
    document = {
        "esm": "2.8.0",
        "metadata": {"name": "slices"},
        "index_sets": {n: {"kind": "interval", "size": size} for n, size in SIZES.items()},
        "models": {
            "Chem": {
                "variables": {
                    n: {**UNKNOWN, "shape": shape, "default": v.tolist()}
                    for n, (shape, v) in states.items()
                },
                "equations": [
                    {"lhs": _op("D", n, wrt="t"), "rhs": _op("*", -0.1, n)} for n in states
                ],
            },
            "Op": {
                "variables": variables,
                "equations": [{"lhs": lhs, "rhs": rhs} for lhs, rhs in equations],
                **model,
            },
            **(extra or {}),
        },
        "coupling": [{"type": "operator_compose", "systems": ["Chem", "Op"]}],
    }
    problem = esm_problem(load_string(json.dumps(document)), (0.0, 1.0), compiler="interpreter")
    du = problem.build.rhs_function(0.0, problem.build.y0)
    out = {n: np.empty(v.shape) for n, (_, v) in states.items()}
    for slot, name in enumerate(problem.build.elem_names):
        base, _, cell = name.partition("[")
        index = tuple(int(i) - 1 for i in cell[:-1].split(","))
        out[base.split(".")[-1]][index] = du[slot]
    return out


FIELD = np.random.default_rng(1).uniform(0.5, 1.5, (NX, NY, NBIN))


@pytest.mark.parametrize("order", [("x", "y", "bin"), ("bin", "x", "y"), ("x", "bin", "y")])
@pytest.mark.parametrize("declared", [False, True])
@pytest.mark.parametrize("operator", OPERATORS.values(), ids=OPERATORS)
def test_each_slice_is_a_state_of_its_own(operator, declared, order):
    model = {"placeholder": {"shape": ["x", "y"]}} if declared else {}
    apart = _tendencies(
        {f"s{b}": (["x", "y"], FIELD[..., b]) for b in range(NBIN)}, operator, **model
    )
    axes = [("x", "y", "bin").index(a) for a in order]
    whole = _tendencies({"n": (list(order), FIELD.transpose(axes))}, operator, **model)["n"]
    for b in range(NBIN):
        np.testing.assert_allclose(
            np.take(whole, b, axis=order.index("bin")), apart[f"s{b}"], rtol=1e-14
        )


def test_a_gather_of_an_expression_reads_another_component_at_the_cell():
    """``index(Met.v * _var, i, j)``: ``Met.v`` has the added axis ``bin``."""
    speed = np.random.default_rng(2).uniform(0.5, 1.5, (NX, NY, NBIN))
    met = {"type": "parameter", "units": "1/s", "shape": ["x", "y", "bin"]}
    whole = {"Met": {"variables": {"v": {**met, "default": speed.tolist()}}, "equations": []}}
    loops = {"i": {"from": "x"}, "j": {"from": "y"}}
    loss = _faq(["i", "j"], loops, _ix(_op("*", "Met.v", "_var"), "i", "j"))
    operator = ({"loss": {**UNKNOWN, "shape": ["x", "y"]}}, [(D_VAR, "loss"), ("loss", loss)])
    found = _tendencies({"n": (["x", "y", "bin"], FIELD)}, operator, whole)["n"]
    np.testing.assert_allclose(found, -0.1 * FIELD + speed * FIELD, rtol=1e-14)


@pytest.mark.parametrize("per_cell", [False, True])
def test_time_by_another_name(per_cell):
    document = json.loads(
        (CATEGORY_DIR / "fixtures" / "gains_the_axes_of_the_state.esm")
        .read_text(encoding="utf-8")
        .replace('"wrt": "t"', '"wrt": "s"')
    )
    document["domain"] = {"independent_variable": "s"}
    if per_cell:
        loops = {"i": {"from": "x"}}
        document["models"]["Adv"]["equations"][0] = {
            "lhs": _faq(["i"], loops, _op("D", _ix("_var", "i"), wrt="s")),
            "rhs": _faq(["i"], loops, _op("-", _ix("flux", "i"))),
        }
    flat, _ = _flatten_reporting(load_string(json.dumps(document)))
    assert flat.observed_variables["Adv.Chem.n.flux"].shape == ["x", "bin"]
