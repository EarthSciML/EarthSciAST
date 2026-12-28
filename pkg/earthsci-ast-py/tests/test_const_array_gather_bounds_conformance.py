"""Cross-language conformance: an out-of-range const-array gather
(esm-spec §4.3.3, CONFORMANCE_SPEC §5.5.5 and §5.40).

The shared fixtures live under ``tests/conformance/const_array_gather_bounds/``
(repo root); the Julia runner (``conformance_const_array_gather_bounds_test.jl``)
and the Rust runner (``const_array_gather_bounds_conformance.rs``) gate the same
manifest. An ``index`` whose base is a ``const`` literal written inline, or an
observed defined by one, must fail with ``E_TREEWALK_CONSTARRAY_OOB`` when any
index lies outside its own axis.
"""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone
from pathlib import Path

import numpy as np
import pytest

from earthsci_ast.esm_types import ExprNode
from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.numpy_codegen import compile_box_body
from earthsci_ast.numpy_interpreter import (
    ConstArrayOutOfRangeError,
    EvalContext,
    NumpyInterpreterError,
    _compile_expr,
    _LoopGather,
    eval_expr,
)
from earthsci_ast.parse import load_string
from earthsci_ast.problem import ReturnCode, esm_problem, solve

_ROOT = Path(__file__).resolve().parents[3] / "tests" / "conformance" / "const_array_gather_bounds"


def _manifest() -> dict:
    return json.loads((_ROOT / "manifest.json").read_text())


def test_manifest_requires_python() -> None:
    m = _manifest()
    assert m["category"] == "const_array_gather_bounds"
    assert "python" in m["bindings_required"]
    outcomes = {f["outcome"] for f in m["fixtures"]}
    assert outcomes == {"pass", "error"}


@pytest.mark.parametrize("fixture", _manifest()["fixtures"], ids=lambda f: f["id"])
def test_fixture(fixture: dict) -> None:
    skip = fixture.get("skip_bindings", {}).get("python")
    if skip:
        pytest.skip(skip)
    results = run_inline_tests(str(_ROOT / fixture["path"]), model_name=fixture["model"])
    assert len(results) == 1
    r = results[0]
    if fixture["outcome"] == "pass":
        assert r.passed, r.message
        assert r.actual == fixture["expected"]
    else:
        assert not r.passed
        assert r.actual is None
        assert fixture["error_code"] in (r.message or ""), r.message


class _FixedColumn:
    def sample(self, t: float) -> np.ndarray:
        return np.ones(4)


class _RefreshedColumn(_FixedColumn):
    time_origin = datetime(2020, 1, 1, tzinfo=timezone.utc)

    def refresh_times(self) -> list[datetime]:
        return [self.time_origin + timedelta(seconds=0.5)]

    def refresh(self, when: datetime) -> np.ndarray:
        return np.full(4, 2.0)


def _supplied_column_problem():
    fixture = _ROOT / "fixtures" / "broadcast_parameter_1d_past_end.esm"
    doc = json.loads(fixture.read_text())
    param = doc["models"]["M"]["variables"]["p"]
    param.pop("default")
    param["update"] = {"kind": "data", "source": "src", "from": {"file_variable": "p"}}
    doc["data_sources"] = {"src": {"kind": "static", "source": {"url_template": "unused.parquet"}}}
    return load_string(json.dumps(doc))


@pytest.mark.parametrize("source", ["caller", "provider"])
def test_fixed_problem_inputs_get_const_bounds(source: str) -> None:
    file = _supplied_column_problem()
    if source == "caller":
        kwargs = {"const_arrays": {"M.p": np.ones(4)}}
    else:
        kwargs = {"providers": {"M.p": _FixedColumn()}}
    with pytest.raises(ConstArrayOutOfRangeError, match=r"E_TREEWALK_CONSTARRAY_OOB.*M\.p"):
        esm_problem(file, (0.0, 1.0), **kwargs)


def test_refreshed_problem_input_reads_zero_outside() -> None:
    pytest.importorskip("scipy")
    file = _supplied_column_problem()
    problem = esm_problem(file, (0.0, 1.0), providers={"M.p": _RefreshedColumn()})
    result = solve(problem, alg="RK45")
    assert result.retcode is ReturnCode.Success, result.message
    final = {name: series[-1] for name, series in zip(result.vars, result.y)}
    # D(u[i]) = p[i + 1], where every refresh gives p = 2.
    np.testing.assert_allclose([final[f"M.u[{i}]"] for i in range(1, 5)], [2.0, 2.0, 2.0, 0.0])


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
@pytest.mark.parametrize(("mode", "want"), [("periodic", 10.0), ("clamp", 40.0)])
def test_fixed_problem_input_uses_its_declared_boundary(compiler, mode, want):
    pytest.importorskip("scipy")
    problem = esm_problem(
        _supplied_column_problem(),
        (0.0, 1.0),
        compiler=compiler,
        const_arrays={"M.p": np.array([10.0, 20.0, 30.0, 40.0])},
        const_array_boundaries={"p": [mode]},
    )
    result = solve(problem, alg="RK45")
    assert result.retcode is ReturnCode.Success, result.message
    slot = next(i for i, name in enumerate(result.vars) if str(name).endswith("u[4]"))
    assert result.y[slot, -1] == pytest.approx(want)


def test_refreshed_input_alias_uses_the_current_segment():
    from earthsci_ast.flatten import flatten
    from earthsci_ast.simulation_array import _build_numpy_rhs

    doc = json.loads((_ROOT / "fixtures" / "broadcast_parameter_1d_past_end.esm").read_text())
    # Use an in-range gather so both scopes can build and exercise the aliases.
    doc["models"]["M"]["equations"][0]["rhs"]["expr"]["args"][1] = "i"
    flat = flatten(load_string(json.dumps(doc)))
    loader_arrays = {"M.p": np.ones(4)}
    first = _build_numpy_rhs(flat, {}, {}, loader_arrays, refreshable_inputs=frozenset({"M.p"}))
    loader_arrays["M.p"] = np.full(4, 2.0)
    second = _build_numpy_rhs(flat, {}, {}, loader_arrays, refreshable_inputs=frozenset({"M.p"}))
    np.testing.assert_array_equal(first.input_arrays["p"], np.ones(4))
    np.testing.assert_array_equal(second.input_arrays["p"], np.full(4, 2.0))
    assert "p" not in second.const_array_names


def _ctx(const_names: frozenset[str] = frozenset()) -> EvalContext:
    return EvalContext(
        state_layout={},
        state_shapes={},
        param_values={},
        observed_values={},
        y=np.empty(0),
        t=0.0,
        derived_rings={"tbl": np.array([[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]])},
        const_array_names=const_names,
    )


_INLINE = ExprNode(op="const", args=[], value=[[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]])


@pytest.mark.parametrize("base", ["named", "inline"])
@pytest.mark.parametrize("idx", [(0, 1), (4, 1), (1, 0), (1, 3)])
def test_both_evaluators_raise_per_axis(base: str, idx: tuple[int, int]) -> None:
    """The tree walker and the compiled closure agree: out of range on either axis
    is the spec code, whether the table is named or written inline."""
    node = ExprNode(op="index", args=["tbl" if base == "named" else _INLINE, *idx])
    ctx = _ctx(frozenset({"tbl"}))
    for evaluate in (lambda: eval_expr(node, ctx), lambda: _compile_expr(node)(ctx)):
        with pytest.raises(NumpyInterpreterError, match="E_TREEWALK_CONSTARRAY_OOB"):
            evaluate()


def test_a_named_array_that_is_not_const_is_not_checked() -> None:
    """The rule follows the base: the same array under a name the context does not
    list as const reads 0 outside its extent."""
    for row, value in ((3, 6.0), (4, 0.0), (0, 0.0)):
        assert eval_expr(ExprNode(op="index", args=["tbl", row, 2]), _ctx()) == value


def test_hoisted_gather_checks_per_axis() -> None:
    ctx = _ctx(frozenset({"tbl"}))
    gather = _LoopGather([np.array([1.0, 4.0]), np.array([1.0, 1.0])])
    with pytest.raises(NumpyInterpreterError, match="E_TREEWALK_CONSTARRAY_OOB"):
        gather.read(ctx.derived_rings["tbl"], "tbl", ctx)


def test_full_elementwise_gather_compiles_only_the_selected_arm() -> None:
    condition = ExprNode(op="const", value=[[1, 0]])
    invalid = ExprNode(op="index", args=[_INLINE, 1, 0])
    branch = ExprNode(op="broadcast", fn="ifelse", args=[condition, "tbl", invalid])
    base = ExprNode(op="+", args=[branch, 1])
    gather = ExprNode(op="index", args=[base, 2, "column"])
    ctx = _ctx(frozenset({"tbl"}))
    generated = compile_box_body(gather, {})
    assert generated is not None
    for compiled in (_compile_expr(gather), generated):
        ctx.locals["column"] = 1
        assert compiled(ctx) == 4.0
        ctx.locals["column"] = 2
        with pytest.raises(NumpyInterpreterError, match="E_TREEWALK_CONSTARRAY_OOB.*dim 2"):
            compiled(ctx)


def test_partial_elementwise_gather_keeps_the_trailing_axes() -> None:
    condition = ExprNode(op="const", value=[[1, 0]])
    branch = ExprNode(op="broadcast", fn="ifelse", args=[condition, "tbl", 9])
    gather = ExprNode(op="index", args=[branch, 2])
    np.testing.assert_array_equal(_compile_expr(gather)(_ctx()), [3, 9])


@pytest.mark.parametrize(
    "producer",
    [
        ExprNode(op="concat", axis=0, args=[ExprNode(op="const", value=[7]), 8]),
        ExprNode(op="makearray", regions=[[[1, 1]], [[2, 2]]], values=[7, 8]),
    ],
    ids=["concat", "makearray"],
)
def test_full_gather_stays_lazy_with_whole_array_operands(producer: ExprNode) -> None:
    condition = ExprNode(op="const", value=[1, 0])
    invalid = ExprNode(op="index", args=[_INLINE, 1, 0])
    branch = ExprNode(op="broadcast", fn="ifelse", args=[condition, producer, invalid])
    gather = ExprNode(op="index", args=[branch, "position"])
    generated = compile_box_body(gather, {})
    assert generated is not None
    ctx = _ctx()
    for evaluate in (lambda ctx: eval_expr(gather, ctx), _compile_expr(gather), generated):
        ctx.locals["position"] = 1
        assert evaluate(ctx) == 7
        ctx.locals["position"] = 2
        with pytest.raises(NumpyInterpreterError, match="E_TREEWALK_CONSTARRAY_OOB.*dim 2"):
            evaluate(ctx)
