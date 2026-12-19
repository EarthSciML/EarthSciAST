"""Whole-box broadcast contraction path (:func:`_eval_faq_contraction_broadcast`).

The Python mirror of EarthSciAST.jl's affine-stencilizer contraction unroll
(fd81e922f): a PLAIN contraction (no join / filter / ragged range) whose body
the einsum decomposer rejects — affine subscripts, tent-weight ``max``/``min``
gates — must evaluate over the combined ``out × reduce`` box in one body walk
and ⊕-fold the reduce axes in ``_cartesian`` term order, bit-for-bit the
scalar loop's answer. The fixtures are duo-shaped: the esm-spec §9.6.8
halo-strip remap (reduced-rank ``output_idx`` with a literal-pinned singleton
axis, output ranges that do not start at 1, contracted ranges that start at 0,
a tent-basis ``max(0, min(...))`` body over affine gathers).

The scalar loop these compare against is reached by naming the compiler that
turns every fast tier off — ``compiler="interpreter"``, installed here as the
policy ``esm_problem`` installs — rather than by an environment switch or by
assigning to a module constant. Oracle selection is an argument
(esm-libraries-spec §2.5.10), so the reference is the one a caller gets.
"""

from __future__ import annotations

import tracemalloc

import numpy as np
import pytest
from test_numpy_interpreter import _ctx

import earthsci_ast.numpy_interpreter as NI
from earthsci_ast.compiler import CompilerPolicy, use_policy
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.numpy_interpreter import eval_expr


def _idx(name, *subs):
    return ExprNode(op="index", args=[name, *subs])


def _aff(sym, off):
    return ExprNode(op="+", args=[sym, off])


def _duo_strip_node(reduce_op: str | None = None) -> ExprNode:
    """A duo-halo-strip-shaped contraction: reduced-rank ``output_idx``
    ``[1, gi, gj]``; ``gi`` in 1..3, ``gj`` in 4..7 (not 1-based); ``k``, ``l``
    contracted over 0..5 (0-based); tent-weight body over affine gathers into
    the 1-D reference coordinates ``refx``/``refy`` and the donor field ``dt``.
    """

    # weight(c, ref, s) = max(0, 1 - |c - ref[s+2]|)  — a hat basis centred on
    # ref[s+2], nonzero for at most two consecutive s: a genuine gather-gate.
    def tent(coord, ref, sym):
        dist = ExprNode(op="abs", args=[ExprNode(op="-", args=[coord, _idx(ref, _aff(sym, 2))])])
        return ExprNode(op="max", args=[0.0, ExprNode(op="-", args=[1.0, dist])])

    body = ExprNode(
        op="*",
        args=[
            tent(ExprNode(op="-", args=["gj", 3]), "refx", "k"),
            tent("gi", "refy", "l"),
            _idx("dt", _aff("k", 1), _aff("l", 1)),
        ],
    )
    node = ExprNode(
        op="faq",
        args=[],
        output_idx=[1, "gi", "gj"],
        ranges={"gi": [1, 3], "gj": [4, 7], "k": [0, 5], "l": [0, 5]},
        expr=body,
    )
    if reduce_op is not None:
        node.reduce = reduce_op
    return node


def _strip_ctx():
    rng = np.random.default_rng(20260829)
    return _ctx(
        {
            "dt": rng.uniform(-2.0, 2.0, size=(6, 6)),
            "refx": np.linspace(0.3, 4.9, 8),
            "refy": np.linspace(0.1, 3.7, 8),
        }
    )


def _scalar_reference(node: ExprNode, ctx_factory) -> np.ndarray:
    """The scalar loop's answer for ``node``, under ``compiler="interpreter"``."""
    with use_policy(CompilerPolicy(compiler="interpreter", every_tier_off=True)):
        return eval_expr(node, ctx_factory())


@pytest.mark.parametrize(
    ("body", "reduce", "expected"),
    [
        (ExprNode(op="*", args=[_idx("c", "i"), 10.0, 0.1]), "+", 0.30000000000000004),
        (
            ExprNode(
                op="*",
                args=[ExprNode(op="*", args=[_idx("a", "i"), _idx("b", "i")]), _idx("c", "i")],
            ),
            "+",
            0.09000000000000001,
        ),
        (
            ExprNode(
                op="*",
                args=[_idx("a", "i"), ExprNode(op="*", args=[_idx("b", "i"), _idx("c", "i")])],
            ),
            "+",
            0.09,
        ),
        (ExprNode(op="*", args=[_idx("a", "i"), _idx("zero", "i")]), "*", -0.0),
    ],
)
def test_faq_product_keeps_written_order(body, reduce, expected):
    def ctx():
        values = {"a": 3.0, "b": 0.1, "c": 0.3, "zero": -0.0}
        return _ctx({name: np.array([v]) for name, v in values.items()})

    node = ExprNode(op="faq", output_idx=[], ranges={"i": [1, 1]}, expr=body, reduce=reduce)
    with use_policy(CompilerPolicy(compiler="native", strict=True)):
        native = eval_expr(node, ctx())
    ref = _scalar_reference(node, ctx)
    assert np.asarray(native, dtype=float).tobytes() == np.float64(expected).tobytes()
    assert np.asarray(native, dtype=float).tobytes() == np.asarray(ref, dtype=float).tobytes()


def _spy_broadcast(monkeypatch):
    """Record every non-``None`` broadcast-contraction evaluation."""
    hits: list[tuple[int, ...]] = []
    orig = NI._eval_faq_contraction_broadcast

    def spy(*args, **kwargs):
        out = orig(*args, **kwargs)
        if out is not None:
            hits.append(tuple(np.shape(out)))
        return out

    monkeypatch.setattr(NI, "_eval_faq_contraction_broadcast", spy)
    return hits


def test_duo_strip_sum_bitwise_vs_scalar(monkeypatch) -> None:
    """⊕ = + : the broadcast path runs, and is bit-for-bit the scalar loop."""
    hits = _spy_broadcast(monkeypatch)
    node = _duo_strip_node()
    fast = eval_expr(node, _strip_ctx())
    assert hits == [(3, 4)], "broadcast contraction path did not serve the node"
    ref = _scalar_reference(node, _strip_ctx)
    assert fast.shape == ref.shape == (3, 4)
    assert np.array_equal(np.asarray(fast).view(np.uint64), np.asarray(ref).view(np.uint64))
    assert np.any(fast != 0.0)  # the tent gates admit real donor values


def test_duo_strip_max_bitwise_vs_scalar(monkeypatch) -> None:
    """⊕ = max (the duo ua/va rules' reducer): bit-for-bit the scalar loop."""
    hits = _spy_broadcast(monkeypatch)
    node = _duo_strip_node(reduce_op="max")
    fast = eval_expr(node, _strip_ctx())
    assert hits == [(3, 4)]
    ref = _scalar_reference(node, _strip_ctx)
    assert np.array_equal(np.asarray(fast).view(np.uint64), np.asarray(ref).view(np.uint64))


def test_duo_strip_hand_computed_value() -> None:
    """The strip equals the independently hand-vectorized tent remap."""
    node = _duo_strip_node()
    ctx = _strip_ctx()
    dt = ctx.y[ctx.state_layout["dt"]].reshape(6, 6)
    refx = ctx.y[ctx.state_layout["refx"]]
    refy = ctx.y[ctx.state_layout["refy"]]
    gi = np.arange(1, 4, dtype=float)[:, None, None, None]
    gj = np.arange(4, 8, dtype=float)[None, :, None, None]
    k = np.arange(0, 6, dtype=float)[None, None, :, None]
    ell = np.arange(0, 6, dtype=float)[None, None, None, :]
    # esm `index` is 1-based: ref[s+2] reads 0-based slot s+1, dt[k+1, l+1]
    # reads 0-based (k, l).
    wx = np.maximum(0.0, 1.0 - np.abs((gj - 3.0) - refx[(k + 1).astype(int)]))
    wy = np.maximum(0.0, 1.0 - np.abs(gi - refy[(ell + 1).astype(int)]))
    expected = np.sum(wx * wy * dt[k.astype(int), ell.astype(int)], axis=(2, 3))
    np.testing.assert_allclose(eval_expr(node, ctx), expected, rtol=0, atol=1e-14)


def test_empty_contracted_range_is_identity_fill(monkeypatch) -> None:
    """An empty reduce range fills with the semiring identity, as the scalar
    path does (RFC §5.1)."""
    hits = _spy_broadcast(monkeypatch)
    node = ExprNode(
        op="faq",
        args=[],
        output_idx=["i"],
        ranges={"i": [1, 3], "k": [2, 1]},  # k: hi < lo — empty
        expr=_idx("u", "k"),
    )
    out = eval_expr(node, _ctx({"u": np.array([5.0, 6.0, 7.0])}))
    assert hits == [(3,)]
    np.testing.assert_array_equal(out, np.zeros(3))


def test_over_cap_declines_to_scalar(monkeypatch) -> None:
    """A combined box over the cap declines; the scalar loop still answers."""
    hits = _spy_broadcast(monkeypatch)
    monkeypatch.setattr(NI, "_CONTRACTION_BOX_CAP", 8)  # (3,4) out × 36 reduce ≫ 8
    node = _duo_strip_node()
    out = eval_expr(node, _strip_ctx())
    assert hits == []  # declined — never returned a value
    ref = _scalar_reference(node, _strip_ctx)
    assert np.array_equal(np.asarray(out).view(np.uint64), np.asarray(ref).view(np.uint64))


@pytest.mark.parametrize(
    ("j_range", "rows", "expected"),
    [
        # Carry 1e16 into the block with [-1e16, 1]; summing blocks separately loses the 1.
        ([1, 2], [[0.0, 1e16, 0.0], [-1e16, 1.0, 0.0]], 1.0),
        # Visit j = 1 first, so (-1e16 + 1) + 1e16 rounds to zero.
        ([2, -1, 1], [[-1e16, 1.0, 0.0], [0.0, 1e16, 0.0]], 0.0),
    ],
)
def test_multi_axis_contraction_carries_sum_between_blocks(
    monkeypatch, j_range, rows, expected
) -> None:
    monkeypatch.setattr(NI, "_CONTRACTION_BOX_CAP", 4)
    node = ExprNode(
        op="faq",
        output_idx=["i"],
        ranges={"i": [1, 2], "j": j_range, "k": [1, 3]},
        expr=ExprNode(
            op="*",
            args=[_idx("a", "i"), _idx("b", "j", "k"), _idx("c", "k")],
        ),
    )

    def ctx():
        return _ctx({"a": np.ones(2), "b": np.array(rows), "c": np.ones(3)})

    with use_policy(CompilerPolicy(compiler="native", strict=True)):
        result = eval_expr(node, ctx())
    np.testing.assert_array_equal(result, [expected, expected])
    np.testing.assert_array_equal(result, _scalar_reference(node, ctx))


def test_two_gather_contraction_bounds_scratch_and_preserves_fold_order() -> None:
    node = ExprNode(
        op="faq",
        output_idx=["i"],
        ranges={"i": [1, 64], "j": [1, 256], "k": [1, 256]},
        expr=ExprNode(op="*", args=[_idx("a", "i", "j"), _idx("b", "i", "k")]),
    )
    a = np.zeros((64, 256))
    b = np.zeros_like(a)
    a[:, 127:129] = [-1e16, 1e16]
    b[:, :2] = [1.0, 1e-16]
    ctx = _ctx({"a": a, "b": b})
    policy = CompilerPolicy(compiler="native", strict=True)
    tracemalloc.start()
    try:
        with use_policy(policy):
            result = eval_expr(node, ctx)
        _, peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    assert policy.report.tiers().get("einsum")
    assert peak < 4 * 1024**2  # A whole product box alone would cost 32 MiB.
    np.testing.assert_array_equal(result, np.ones(64))


@pytest.mark.parametrize(("cmp", "expected"), [("<=", [1.0, 0.0, 1e16]), (">=", [1.0, -1e16, 0.0])])
def test_scans_keep_fold_direction_with_descending_ranges(cmp, expected) -> None:
    node = ExprNode(
        op="faq",
        output_idx=["i"],
        ranges={"i": [3, -1, 1], "j": [3, -1, 1]},
        expr=_idx("u", "j"),
        filter=ExprNode(op=cmp, args=["j", "i"]),
    )

    def ctx():
        return _ctx({"u": np.array([1e16, -1e16, 1.0])})

    policy = CompilerPolicy(compiler="native", strict=True)
    with use_policy(policy):
        result = eval_expr(node, ctx())
    assert policy.report.tiers().get("prefix-scan")
    np.testing.assert_array_equal(result, expected)
    np.testing.assert_array_equal(_scalar_reference(node, ctx), expected)


@pytest.mark.parametrize("reducer", ["min", "max"])
def test_plain_extrema_fold_two_term_slabs_directly(monkeypatch, reducer) -> None:
    node = ExprNode(
        op="faq",
        output_idx=["i"],
        ranges={"i": [1, 4], "j": [1, 2]},
        expr=_idx("a", "i", "j"),
        reduce=reducer,
    )
    values = np.array([[-0.0, 0.0], [0.0, -0.0], [np.nan, 1.0], [1.0, np.nan]])
    step = NI._reduce_step_box
    calls = []

    def count_step(op, acc, term):
        calls.append(None)
        np.testing.assert_array_equal(acc, values[:, 0])
        np.testing.assert_array_equal(term, values[:, 1])
        return step(op, acc, term)

    monkeypatch.setattr(NI, "_reduce_step_box", count_step)
    with use_policy(CompilerPolicy(compiler="native", strict=True)):
        result = eval_expr(node, _ctx({"a": values}))
    assert len(calls) == 1
    np.testing.assert_array_equal(result, [0.0, 0.0, np.nan, np.nan])
    # IEEE 754-2019 orders -0.0 below +0.0 (esm-spec §4.2), whatever the order.
    np.testing.assert_array_equal(np.signbit(result[:2]), [reducer == "min"] * 2)


@pytest.mark.parametrize("reducer", ["min", "max"])
def test_plain_extrema_vectorize_and_order_signed_zeros(monkeypatch, reducer) -> None:
    node = ExprNode(
        op="faq",
        output_idx=[],
        ranges={"i": [1, 1_000_000]},
        expr=_idx("a", "i"),
        reduce=reducer,
    )
    values = np.full(1_000_000, 1.0 if reducer == "min" else -1.0)
    values[[1, -2]] = [-0.0, 0.0]
    step = NI._reduce_step_box
    calls = []

    def count_step(*args):
        calls.append(None)
        assert len(calls) <= 2
        return step(*args)

    monkeypatch.setattr(NI, "_reduce_step_box", count_step)
    with use_policy(CompilerPolicy(compiler="native", strict=True)):
        result = eval_expr(node, _ctx({"a": values}))
        assert result == 0.0 and np.signbit(result) == (reducer == "min")
        values[-1] = np.nan
        assert np.isnan(eval_expr(node, _ctx({"a": values})))
