"""esm-spec §9.6.11: an expression template applied with an array bound to a
scalar-role parameter is evaluated elementwise.

The nine single-model cases run as the ``template_array_args`` inline-test
conformance tier. This pins the coupled case (parameters the component declares
scalar, fed grid arrays by ``variable_map``) bit for bit between the two
compilers, the refusals (arrays over unrelated
index sets, an anonymous array argument), and what is not lifted: a template
whose operands its body takes whole, and a shaped read written by hand.
"""

from __future__ import annotations

import dataclasses
import json
from pathlib import Path

import numpy as np
import pytest

from earthsci_ast.elementwise_lift import ElementwiseLiftError, lift_elementwise_applications
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.flatten import _LiftGrid, _lift_rhs_to_cell, flatten
from earthsci_ast.parse import load_string
from earthsci_ast.problem import _rhs_of, esm_problem

ROOT = Path(__file__).resolve().parents[3]
COUPLED = ROOT / "tests" / "conformance" / "template_array_args" / "coupled"


def _rhs(path: Path | dict, compiler: str) -> dict[str, float]:
    prob = esm_problem(path if isinstance(path, dict) else str(path), (0.0, 1.0), compiler=compiler)
    rhs, y0, names = _rhs_of(prob)
    du = np.asarray(rhs(0.0, np.asarray(y0, dtype=float)), dtype=float)
    return dict(zip(names, du.tolist()))


def test_coupled_scalar_parameters_fed_grid_arrays_agree_across_compilers():
    ref = _rhs(COUPLED / "template.esm", "interpreter")
    got = _rhs(COUPLED / "template.esm", "native")
    assert len(ref) == 48
    assert got.keys() == ref.keys()
    for k, v in ref.items():
        assert np.float64(got[k]).tobytes() == np.float64(v).tobytes(), (k, got[k], v)


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_arrays_over_unrelated_index_sets_give_the_outer_product(compiler):
    """An undeclared result takes the union of its arguments' index sets
    (esm-spec §9.6.11, §4.3.4); a declared one must name all of them."""
    c = lambda v: {"op": "const", "args": [], "value": v}  # noqa: E731
    doc = {
        "esm": "1.2.0",
        "metadata": {"name": "taa_mismatch"},
        "index_sets": {"a": {"kind": "interval", "size": 2}, "b": {"kind": "interval", "size": 3}},
        "models": {
            "M": {
                "operator_imports": [{"ref": "esm:std/interp.esm", "only": ["bilinear"]}],
                "variables": {
                    "px": {"type": "parameter", "shape": ["a"], "default": [0.5, 1.5]},
                    "py": {"type": "parameter", "shape": ["b"], "default": [10.0, 15.0, 20.0]},
                    "B": {"type": "unknown"},
                    "s": {"type": "unknown", "default": 0.0},
                },
                "equations": [
                    {
                        "lhs": "B",
                        "rhs": {
                            "op": "apply_operator",
                            "args": [],
                            "name": "bilinear",
                            "bindings": {
                                "table": c([[1.0, 2.0], [3.0, 4.0]]),
                                "axis_x": c([0.0, 2.0]),
                                "axis_y": c([10.0, 20.0]),
                                "x": "px",
                                "y": "py",
                                "nx": 2,
                                "ny": 2,
                            },
                        },
                    },
                    {
                        "lhs": {"op": "D", "args": ["s"], "wrt": "t"},
                        "rhs": {
                            "op": "+",
                            "args": [{"op": "*", "args": [10, _ix("B", 1, 2)]}, _ix("B", 2, 3)],
                        },
                    },
                ],
            }
        },
    }
    # B[i, j] = 1 + px[i] + (py[j] - 10) / 10.
    assert _rhs(json.loads(json.dumps(doc)), compiler) == {"M.s": 23.5}

    doc["models"]["M"]["variables"]["B"]["shape"] = ["a"]
    flat = flatten(load_string(json.dumps(doc)))
    assert flat.equations[0].rhs.op != "faq"
    with pytest.raises(ElementwiseLiftError, match="array_shape_mismatch"):
        esm_problem(doc, (0.0, 1.0), compiler=compiler)


def _ix(name, *idx):
    return {"op": "index", "args": [name, *idx]}


def _const(v):
    return {"op": "const", "args": [], "value": v}


def _model_doc(variables, equations, templates=None, imports=None):
    model = {"variables": variables, "equations": equations}
    if templates is not None:
        model["operators"] = templates
    if imports is not None:
        model["operator_imports"] = imports
    return {
        "esm": "1.2.0",
        "metadata": {"name": "taa_probe"},
        "index_sets": {
            "c": {"kind": "interval", "size": 3},
            "verts": {"kind": "interval", "size": 4},
            "coord": {"kind": "interval", "size": 2},
        },
        "models": {"M": model},
    }


def test_an_anonymous_array_argument_is_refused():
    doc = _model_doc(
        {"y": {"type": "unknown"}, "s": {"type": "unknown", "default": 0.0}},
        [
            {
                "lhs": "y",
                "rhs": {
                    "op": "apply_operator",
                    "args": [],
                    "name": "linear",
                    "bindings": {
                        "table": _const([1.0, 2.0, 4.0]),
                        "axis": _const([0.0, 1.0, 2.0]),
                        "x": _const([0.5, 1.5]),
                        "n": 3,
                    },
                },
            },
            {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 1.0},
        ],
        imports=[{"ref": "esm:std/interp.esm", "only": ["linear"]}],
    )
    with pytest.raises(ElementwiseLiftError, match="array_shape_mismatch: 'M.y'.*anonymous array"):
        esm_problem(doc, (0.0, 1.0), compiler="interpreter")


REFUSED = sorted((COUPLED.parent / "refused").glob("interval_faq_*.esm"))
REFUSED.append(COUPLED.parent / "refused" / "singleton_faq.esm")


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
@pytest.mark.parametrize("path", REFUSED, ids=lambda p: p.stem)
def test_an_anonymous_faq_argument_is_refused_with_the_remedy(path, compiler):
    with pytest.raises(
        ElementwiseLiftError,
        match="array_shape_mismatch: '.*over an inline interval.*over a declared index set",
    ):
        esm_problem(str(path), (0.0, 1.0), compiler=compiler)


_SQUARE_A = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]]
_SQUARE_B = [[1.0, 1.0], [3.0, 1.0], [3.0, 3.0], [1.0, 3.0]]


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_a_template_over_geometry_operands_is_not_lifted(compiler):
    # Both rings are array-role (the body reads them only as `index` bases), so
    # binding arrays to them is not an elementwise application.
    doc = _model_doc(
        {
            "pa": {"type": "parameter", "shape": ["verts", "coord"], "default": _SQUARE_A},
            "pb": {"type": "parameter", "shape": ["verts", "coord"], "default": _SQUARE_B},
            "area": {"type": "unknown"},
            "s": {"type": "unknown", "default": 0.0},
        },
        [
            {
                "lhs": "area",
                "rhs": {
                    "op": "apply_operator",
                    "args": [],
                    "name": "overlap",
                    "bindings": {"a": "pa", "b": "pb"},
                },
            },
            {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": "area"},
        ],
        templates={
            "overlap": {
                "params": ["a", "b"],
                # The overlap of two axis-aligned box rings, read off their
                # corners: vertex 1 holds (x0, y0), vertex 3 holds (x1, y1).
                "body": {
                    "op": "*",
                    "args": [
                        {
                            "op": "-",
                            "args": [
                                {"op": "min", "args": [_ix("a", 3, d), _ix("b", 3, d)]},
                                {"op": "max", "args": [_ix("a", 1, d), _ix("b", 1, d)]},
                            ],
                        }
                        for d in (1, 2)
                    ],
                },
            }
        },
    )
    flat = flatten(load_string(json.dumps(doc)))
    assert lift_elementwise_applications(flat) is flat
    assert _rhs(doc, compiler) == {"M.s": 1.0}


def test_a_shaped_read_written_by_hand_is_not_lifted():
    # The same reduction the `linear` expansion holds, written by hand: no
    # template application, so nothing gives it a per-element meaning and it
    # is `faq_bare_array_operand` (esm-spec §4.3.1), not lifted.
    doc = _model_doc(
        {
            "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
            "tot": {"type": "unknown"},
            "s": {"type": "unknown", "default": 0.0},
        },
        [
            {
                "lhs": "tot",
                "rhs": {
                    "op": "faq",
                    "args": [],
                    "output_idx": [],
                    "ranges": {"k": {"from": "c"}},
                    "expr": "u",
                },
            },
            {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": "tot"},
        ],
    )
    with pytest.raises(Exception) as err:
        esm_problem(doc, (0.0, 1.0), compiler="interpreter")
    assert [code for code, _ in err.value.findings] == ["faq_bare_array_operand"]


def _names(expr) -> set[str]:
    """Every bare name ``expr`` holds in an expression field, at any depth."""
    if isinstance(expr, str):
        return {expr}
    out: set[str] = set()
    if isinstance(expr, (list, tuple)):
        for e in expr:
            out |= _names(e)
    elif dataclasses.is_dataclass(expr):
        for f in dataclasses.fields(expr):
            if f.metadata.get("kind") in ("expr", "expr_list"):
                out |= _names(getattr(expr, f.name))
    return out


def _unread_param_doc(n: int) -> dict:
    # Issue 844's repro: `double_b(a, b) = 2 b` never reads `a`, and `a` is
    # bound to the whole array `y`, at index-set size `n`.
    return {
        "esm": "2.6.0",
        "metadata": {"name": "unread_template_param"},
        "index_sets": {"lev": {"kind": "interval", "size": n}},
        "models": {
            "M": {
                "variables": {
                    "x": {
                        "type": "unknown",
                        "shape": ["lev"],
                        "default": [1.0 + 1.5 * k for k in range(n)],
                    },
                    "y": {"type": "parameter", "shape": ["lev"], "default": 5.0},
                    "z": {"type": "unknown", "shape": ["lev"]},
                },
                "equations": [
                    {
                        "lhs": "z",
                        "rhs": {
                            "op": "apply_operator",
                            "args": [],
                            "name": "double_b",
                            "bindings": {"a": "y", "b": "x"},
                        },
                    },
                    {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "z"},
                ],
                "operators": {
                    "double_b": {"params": ["a", "b"], "body": {"op": "*", "args": [2, "b"]}}
                },
            }
        },
    }


@pytest.mark.parametrize("n", [1, 3])
def test_an_array_bound_to_an_unread_parameter_leaves_no_whole_array(n):
    # This binding expands references at load, so the dead binding of `a`
    # vanishes with the expansion: the lifted right-hand side never names `y`.
    flat = lift_elementwise_applications(flatten(load_string(json.dumps(_unread_param_doc(n)))))
    (z,) = [e for e in flat.equations if e.lhs == "M.z"]
    assert "M.y" not in _names(z.rhs)


@pytest.mark.parametrize("n", [1, 3])
@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_an_array_bound_to_an_unread_parameter_evaluates_elementwise(n, compiler):
    doc = _unread_param_doc(n)
    x0 = doc["models"]["M"]["variables"]["x"]["default"]
    got = _rhs(doc, compiler)
    assert len(got) == n
    for k, v in enumerate(sorted(got.items())):
        assert np.float64(v[1]).tobytes() == np.float64(2 * x0[k]).tobytes(), (v, x0[k])


def _unread_foreign_doc(shape_a: list[str]) -> dict:
    # `double_b(a, b) = 2 b` applied with `w` (over `shape_a`) bound to the
    # unread `a` and `x` (over [lev]) to `b`, its result declared over [lev].
    doc = _unread_param_doc(3)
    m = doc["models"]["M"]
    doc["index_sets"]["other"] = {"kind": "interval", "size": 2}
    sizes = {"lev": 3, "other": 2}
    m["variables"]["w"] = {
        "type": "parameter",
        "shape": shape_a,
        "default": [5.0] * sizes[shape_a[0]],
    }
    m["equations"][0]["rhs"]["bindings"] = {"a": "w", "b": "x"}
    return doc


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_an_unread_parameters_array_binding_over_a_foreign_index_set_is_refused(compiler):
    # esm-spec §9.6.11: lifted for `b`, the application reads `a`'s binding at
    # the cell, so its index sets must be among the result's. This binding
    # drops the dead binding with the expansion at load, yet refuses it as the
    # reference-keeping bindings do.
    with pytest.raises(ElementwiseLiftError) as err:
        esm_problem(_unread_foreign_doc(["other"]), (0.0, 1.0), compiler=compiler)
    assert err.value.code == "array_shape_mismatch"
    assert "'w'" in str(err.value)


def test_an_unread_parameters_array_binding_over_the_results_index_set_builds():
    got = _rhs(_unread_foreign_doc(["lev"]), "interpreter")
    assert len(got) == 3


@pytest.mark.parametrize("computed", [False, True])
def test_unread_foreign_array_in_identity_definition(computed):
    doc = _unread_foreign_doc(["other"])
    model = doc["models"]["M"]
    model["operators"]["double_b"]["body"] = "b"
    if computed:
        model["equations"][0]["rhs"]["bindings"]["a"] = {
            "op": "faq",
            "args": [],
            "output_idx": ["i"],
            "ranges": {"i": {"from": "other"}},
            "expr": "i",
        }
    with pytest.raises(ElementwiseLiftError, match="array_shape_mismatch"):
        esm_problem(doc, (0.0, 1.0), compiler="interpreter")


def test_unread_nested_doubles_keep_one_record_per_computed_shape():
    doc = _unread_param_doc(3)
    model = doc["models"]["M"]
    model["operators"]["double"] = {"params": ["p"], "body": {"op": "+", "args": ["p", "p"]}}
    array = {
        "op": "faq",
        "args": [],
        "output_idx": ["i"],
        "ranges": {"i": {"from": "lev"}},
        "expr": "i",
    }
    arg = {"op": "+", "args": [array, {**array, "expr": 1}]}
    for _ in range(8):
        arg = {"op": "apply_operator", "args": [], "name": "double", "bindings": {"p": arg}}
    model["equations"][0]["rhs"]["bindings"]["a"] = arg
    rhs = load_string(json.dumps(doc)).models["M"].equations[0].rhs
    assert rhs.template_dead_shapes == [["<faq>", ["lev"]]]


def test_pointwise_lift_shares_reduction_body_and_subscript():
    shared = ExprNode(op="+", args=["x", 1])
    body = ExprNode(op="index", args=["table", shared, shared])
    reduction = ExprNode(
        op="faq",
        args=[],
        output_idx=[],
        ranges={"j": [1, 2]},
        expr=body,
        filter=shared,
        template_origin="f",
    )
    result = _lift_rhs_to_cell(reduction, {"x"}, {}, _LiftGrid(["i"], ["lev"], "y"))
    assert result.expr.args[1] is result.expr.args[2] is result.filter
    assert result.filter.args[0].args == ["x", "i"]
