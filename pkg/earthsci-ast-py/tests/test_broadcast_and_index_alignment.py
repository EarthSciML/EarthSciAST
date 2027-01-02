"""Two silent-wrong-answer defects in the array evaluator, and their fixes.

Both were found by a cross-binding audit of GitHub issues #100 / #101 (filed
against Rust; Python was affected too, and for #100 it corrupted in the OPPOSITE
direction from Rust).

**#101 — a one-operand ``broadcast`` discarded its ``fn``.** ``_eval_broadcast``
folded pairwise starting from ``args[0]``, so a single-element ``args`` never
entered the loop and the node evaluated to its operand UNCHANGED.
``{"op": "broadcast", "fn": "-", "args": ["x"]}`` was therefore ``+x`` — a
dropped sign, silently. Nothing validated ``fn`` either: it lived in a FIELD, and
every arity/vocabulary check read ``args`` only, so ``fn: "not_a_real_op"``
returned ``is_valid=True`` and became a run-time table miss much later.

**#100 — array-level operands were aligned POSITIONALLY.** NumPy right-aligns
shapes, so a ``[lat]`` field used in a ``[lon, lat, lev]`` result was replicated
along ``lon``/``lat`` and varied along ``lev`` — an axis it was never declared
over — with ``valid=True``, ``success=True`` and zero warnings. Whether the
mistake was even visible depended on arithmetic luck: a mismatched element count
raised, a matching one corrupted. The equal-rank case silently TRANSPOSED.

The oracle throughout is the explicit ``faq`` spelling with written-out
indices, which was already correct and is not changed by any of this. Every
Bug-2 test below asserts the bare array-level form equals its aggregate form
exactly.
"""

from __future__ import annotations

import json

import numpy as np
import pytest

from earthsci_ast.esm_types import ExprNode
from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.numpy_interpreter import EvalContext, NumpyInterpreterError, eval_expr
from earthsci_ast.parse import load_string
from earthsci_ast.problem import ReturnCode, esm_problem, solve
from earthsci_ast.validation import validate_text


def _verdict(doc: dict):
    """Structural verdict for a document held as a ``dict``.

    ``validate`` takes a typed ``EsmFile`` (API_SPEC.md §8 item 13); the two
    untyped entry points are ``validate_path`` and ``validate_text``. These
    tests build documents as plain dicts, so they go in through ``validate_text``
    -- which also turns a LOAD failure into a ``ValidationResult`` rather than
    raising, which is what a test asserting ``is_valid`` is after.
    """
    return validate_text(doc)


# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------

#: lon=3, lat=2, lev=2 — the grid the audit measured both defects on. The axis
#: extents are deliberately DIFFERENT from one another where it matters and
#: EQUAL (lat/lev = 2) where a positional rule could silently "work", which is
#: what let the #100 mis-broadcast go unnoticed.
GRID = {
    "lon": {"kind": "interval", "size": 3},
    "lat": {"kind": "interval", "size": 2},
    "lev": {"kind": "interval", "size": 2},
}


def _ctx(values: dict[str, np.ndarray]) -> EvalContext:
    return EvalContext(
        state_layout={},
        state_shapes={},
        param_values={},
        observed_values={},
        y=np.zeros(0),
        t=0.0,
        derived_rings={k: v for k, v in values.items() if isinstance(v, np.ndarray)},
    )


def _const(value) -> dict:
    return {"op": "const", "args": [], "value": value}


def _makearray(regions, value) -> dict:
    return {"op": "makearray", "args": [], "regions": [regions], "values": [_const(value)]}


def _doc(variables: dict, equations: list, index_sets: dict | None = None) -> str:
    """Build a one-model document.

    A variable entry may carry the helper-only key ``defined_by``. esm 1.0.0
    declares only ``unknown`` and ``parameter``: an *observed* unknown is one
    whose defining equation has a bare-variable LHS, so ``_doc`` lifts
    ``defined_by`` off the variable and appends ``{"lhs": name, "rhs": expr}``
    to the model's ``equations``. Nothing about the variable DECLARATION says
    "observed" any more — the equation set does.
    """
    variables = {k: dict(v) for k, v in variables.items()}
    equations = list(equations)
    for name, var in variables.items():
        expr = var.pop("defined_by", None)
        if expr is not None:
            equations.append({"lhs": name, "rhs": expr})
    return json.dumps(
        {
            "esm": "1.1.0",
            "metadata": {"name": "AlignmentFixture"},
            "index_sets": dict(index_sets or GRID),
            "models": {"M": {"variables": variables, "equations": equations}},
        }
    )


def _run(doc: str, shape: tuple[int, ...]) -> np.ndarray:
    """Integrate ``doc`` over t in [0, 1] and return the final state, reshaped.

    Every fixture here uses a constant RHS from a zero initial condition, so the
    final state IS the RHS — which makes the assertions read as direct
    comparisons of the two spellings' values.
    """
    result = solve(
        esm_problem(load_string(doc), (0.0, 1.0)), alg="LSODA", reltol=1e-10, abstol=1e-12
    )
    assert result.retcode is ReturnCode.Success, result.message
    return np.asarray(result.y[: int(np.prod(shape)), -1]).reshape(shape)


def _errors(doc: str) -> list[str]:
    report = validate_text(doc)
    return [e.message for e in (report.schema_errors or []) + (report.structural_errors or [])]


def _codes(doc: str) -> set[str]:
    report = validate_text(doc)
    return {e.code for e in (report.schema_errors or []) + (report.structural_errors or [])}


# ===========================================================================
# BUG 1 (#101) — `broadcast` with one operand must APPLY `fn`
# ===========================================================================

#: Unary ops a one-operand `broadcast` must apply. `-` and `neg` are the two
#: spellings of negation (`canonicalize()` rewrites the former into the latter);
#: the rest are elementary functions. `0.7` is chosen so every one of them —
#: including `log`, `sqrt` and the inverse trig — is defined on it.
UNARY_FNS = ["-", "neg", "log", "exp", "sqrt", "abs", "sin", "cos"]


@pytest.mark.parametrize("fn", UNARY_FNS)
def test_one_operand_broadcast_equals_the_bare_op(fn: str) -> None:
    """``broadcast(fn=F, [x])`` computes exactly ``{"op": F, "args": [x]}``.

    The regression: with one operand the old pairwise fold never ran, so the
    node returned ``x`` and ``F`` was silently discarded.
    """
    x = np.array([0.7, 1.3, 2.5])
    ctx = _ctx({"x": x})
    broadcast = eval_expr(ExprNode(op="broadcast", args=["x"], fn=fn), ctx)
    direct = eval_expr(ExprNode(op=fn, args=["x"]), ctx)
    np.testing.assert_array_equal(broadcast, np.asarray(direct, dtype=float))
    # ...and is genuinely the operator applied, not a pass-through of the
    # operand. (`abs` is the identity on this all-positive input, so the
    # equality above is the only claim that can be made for it.)
    if fn != "abs":
        assert not np.array_equal(broadcast, x)


def test_one_operand_broadcast_negation_is_not_the_identity() -> None:
    """The exact shape of issue #101: ``fn: "-"`` over one operand must NEGATE.

    Pinned separately from the parametrized case because this is the spelling
    the issue reported and the one whose failure was invisible: a dropped sign
    keeps the magnitudes plausible.
    """
    ctx = _ctx({"x": np.array([0.25, -4.0])})
    out = eval_expr(ExprNode(op="broadcast", args=["x"], fn="-"), ctx)
    np.testing.assert_array_equal(out, np.array([-0.25, 4.0]))


@pytest.mark.parametrize("fn", ["+", "*", "min", "max"])
def test_nary_broadcast_still_folds(fn: str) -> None:
    """Making one operand work must not stop n-ary ``fn``s from folding."""
    ctx = _ctx({"a": np.array([1.0, 5.0]), "b": np.array([2.0, 3.0]), "c": np.array([7.0, 4.0])})
    args = ["a", "b", "c"]
    got = eval_expr(ExprNode(op="broadcast", args=args, fn=fn), ctx)
    want = eval_expr(ExprNode(op=fn, args=args), ctx)
    np.testing.assert_array_equal(got, np.asarray(want, dtype=float))


def test_broadcast_end_to_end_matches_the_bare_operator() -> None:
    """The audit's measured case: ``D(dp) = -div_h`` with ``div_h = a*dp``,
    ``a = -0.3``, so ``dp(1) = exp(0.3)``.

    Spelled as ``{"op": "-"}`` this was always right; spelled as
    ``broadcast(fn="-")`` it returned ``exp(-0.3) = 0.741`` — the sign dropped.
    """
    variables = {
        "dp": {"type": "unknown", "shape": ["lon", "lat", "lev"], "default": 1.0},
        "a": {"type": "parameter", "default": -0.3},
        "div_h": {
            "type": "unknown",
            "shape": ["lon", "lat", "lev"],
            "defined_by": {"op": "*", "args": ["a", "dp"]},
        },
    }

    def final(rhs):
        doc = _doc(variables, [{"lhs": {"op": "D", "args": ["dp"], "wrt": "t"}, "rhs": rhs}])
        result = solve(
            esm_problem(load_string(doc), (0.0, 1.0)), alg="LSODA", reltol=1e-10, abstol=1e-12
        )
        assert result.retcode is ReturnCode.Success, result.message
        return float(result.y[0, -1])

    bare = final({"op": "-", "args": ["div_h"]})
    broadcast = final({"op": "broadcast", "fn": "-", "args": ["div_h"]})
    assert broadcast == pytest.approx(bare, rel=1e-9)
    assert broadcast == pytest.approx(np.exp(0.3), rel=1e-7)
    # The old answer was exp(-0.3) = 0.7408 — the sign silently dropped.
    assert broadcast != pytest.approx(np.exp(-0.3), rel=1e-3)


# --- `fn` is now VALIDATED, not discovered at run time ---------------------


def _broadcast_doc(node: dict) -> str:
    return _doc(
        {
            "dp": {"type": "unknown", "shape": ["lon", "lat", "lev"], "default": 1.0},
            "q": {
                "type": "unknown",
                "shape": ["lon", "lat", "lev"],
                "defined_by": {"op": "*", "args": [2.0, "dp"]},
            },
        },
        [{"lhs": {"op": "D", "args": ["dp"], "wrt": "t"}, "rhs": node}],
    )


def test_unregistered_broadcast_fn_is_a_validation_error() -> None:
    """``fn: "not_a_real_op"`` used to validate CLEAN and fail only at run time."""
    doc = _broadcast_doc({"op": "broadcast", "fn": "not_a_real_op", "args": ["q"]})
    report = validate_text(doc)
    assert not report.is_valid
    assert "invalid_broadcast_fn" in _codes(doc)
    assert any("not_a_real_op" in e and "not a registered operator" in e for e in _errors(doc))


def test_missing_broadcast_fn_is_a_validation_error() -> None:
    """A ``broadcast`` with no ``fn`` names no operator at all.

    The JSON Schema already makes ``fn`` required on a ``broadcast`` node, so
    this one is caught before the structural pass — which is why the assertion
    is on ``validate()``'s verdict rather than on a particular code. The
    structural check still covers it for callers that reach it with the schema
    gate bypassed, and the evaluator keeps its own backstop.
    """
    doc = _broadcast_doc({"op": "broadcast", "args": ["q"]})
    assert not validate_text(doc).is_valid
    assert any("fn" in e for e in _errors(doc))


@pytest.mark.parametrize("fn", ["faq", "index", "makearray", "reshape", "concat"])
def test_non_scalar_broadcast_fn_is_a_validation_error(fn: str) -> None:
    """``fn`` must name a SCALAR operator (esm-spec §4.3.4).

    An array op reshapes or re-indexes its operands rather than combining them
    cell-wise, so it cannot be the element-wise operator of a ``broadcast``.
    """
    doc = _broadcast_doc({"op": "broadcast", "fn": fn, "args": ["q"]})
    assert not validate_text(doc).is_valid
    assert any("non-scalar" in e and fn in e for e in _errors(doc))


def test_broadcast_fn_arity_mismatch_is_a_validation_error() -> None:
    """An ``fn``/operand-count mismatch is an error, not a degenerate fold.

    ``min`` is n-ary with a SPEC-MANDATED floor of two operands (esm-spec §4.2:
    "Conforming bindings MUST reject `min`/`max` nodes with fewer than two
    arguments"); handed one it used to return that operand unchanged, which
    looks exactly like a correct answer.
    """
    doc = _broadcast_doc({"op": "broadcast", "fn": "min", "args": ["q"]})
    assert not validate_text(doc).is_valid
    assert any("requires at least 2 operand" in e for e in _errors(doc))


@pytest.mark.parametrize("fn", ["+", "*"])
def test_one_operand_nary_arithmetic_is_legal_and_is_the_identity(fn: str) -> None:
    """``+`` and ``*`` accept ONE operand and fold to the identity.

    The contrast with ``min``/``max`` above is deliberate and cross-binding:
    esm-spec §4.2 floors ``min``/``max`` at two explicitly but says only
    "n-ary" for ``+``/``*``, and ``+(x)`` genuinely IS ``x``. Rust and Julia
    both allow one operand here; Python's registry pinned ``(2, None)`` and was
    the outlier, which only became load-bearing once ``broadcast``'s ``fn``
    arity started deriving from the registry.

    Two shared property-corpus fixtures depend on this —
    ``tests/property_corpus/expressions/expr_039.json`` and ``expr_040.json``
    both spell ``broadcast(fn="+", args=[1])``.
    """
    assert _verdict(_broadcast_doc({"op": "broadcast", "fn": fn, "args": ["q"]})).is_valid
    assert _verdict(_broadcast_doc({"op": fn, "args": ["q"]})).is_valid

    x = np.array([3.0, -4.0])
    ctx = _ctx({"x": x})
    bare = np.asarray(eval_expr(ExprNode(op=fn, args=["x"]), ctx), dtype=float)
    broadcast = eval_expr(ExprNode(op="broadcast", args=["x"], fn=fn), ctx)
    np.testing.assert_array_equal(bare, x)
    np.testing.assert_array_equal(broadcast, x)


def test_the_property_corpus_one_operand_broadcast_validates() -> None:
    """The exact node from the two corpus fixtures, checked directly.

    Those files are round-trip-only fixtures that nothing validates today, but
    pinning the node here means a future re-tightening of ``+``'s lower bound
    fails in Python's own suite rather than surfacing as a cross-binding
    conformance diff.
    """
    from earthsci_ast.structural_checks import _check_broadcast_fn

    node = {"op": "broadcast", "fn": "+", "args": [1]}
    errors: list = []
    _check_broadcast_fn(node, errors)
    assert errors == []


def test_broadcast_fn_over_arity_is_a_validation_error() -> None:
    """``/`` is strictly binary; three operands is a defect, not a fold."""
    doc = _broadcast_doc({"op": "broadcast", "fn": "/", "args": ["q", "q", "q"]})
    assert not validate_text(doc).is_valid
    assert any("accepts at most 2 operand" in e for e in _errors(doc))


def test_valid_broadcast_still_validates() -> None:
    """The new check must not reject legitimate nodes."""
    for node in (
        {"op": "broadcast", "fn": "-", "args": ["q"]},
        {"op": "broadcast", "fn": "exp", "args": ["q"]},
        {"op": "broadcast", "fn": "*", "args": [-1.0, "q"]},
        {"op": "broadcast", "fn": "min", "args": ["q", "q", "q"]},
        {"op": "broadcast", "fn": "**", "args": ["q", 2.0]},
    ):
        assert _verdict(_broadcast_doc(node)).is_valid, node


def test_bad_broadcast_fn_still_raises_at_evaluation() -> None:
    """Validation is the primary gate; the evaluator keeps a backstop."""
    ctx = _ctx({"x": np.array([1.0])})
    with pytest.raises(NumpyInterpreterError, match="does not name a scalar operator"):
        eval_expr(ExprNode(op="broadcast", args=["x"], fn="not_a_real_op"), ctx)
    with pytest.raises(NumpyInterpreterError, match="no `fn` field"):
        eval_expr(ExprNode(op="broadcast", args=["x"]), ctx)


# --- `neg` is now part of Python's op vocabulary ---------------------------


def test_canonicalize_output_is_evaluable() -> None:
    """``canonicalize()`` must produce trees its own evaluator runs. It once
    wrote unary ``-`` as ``neg``, which Python's registry omitted; it now
    writes unary ``-`` for every spelling, including the deprecated ``neg``
    (esm-spec §4.2 "Deprecated ops").
    """
    from earthsci_ast.canonicalize import canonicalize

    node = canonicalize(ExprNode(op="neg", args=["x"]))
    assert node.op == "-"
    ctx = EvalContext(
        state_layout={},
        state_shapes={},
        param_values={"x": 3.0},
        observed_values={},
        y=np.zeros(0),
        t=0.0,
    )
    assert eval_expr(node, ctx) == pytest.approx(-3.0)


def test_neg_prints_exactly_like_unary_minus() -> None:
    """The deprecated ``neg`` (built in code) prints exactly as unary ``-``."""
    from earthsci_ast import print_math
    from earthsci_ast.serialize import _serialize_expression

    for build in (
        lambda op: ExprNode(op=op, args=["x"]),
        lambda op: ExprNode(op="*", args=[2.0, ExprNode(op=op, args=["x"])]),
        lambda op: ExprNode(op="+", args=["a", ExprNode(op=op, args=["b"])]),
    ):
        for fmt in ("markdown", "typst"):
            assert print_math(_serialize_expression(build("neg")), ["a", "b", "x"], fmt) == (
                print_math(_serialize_expression(build("-")), ["a", "b", "x"], fmt)
            )


# ===========================================================================
# BUG 2 (#100) — array-level operands align by index-set NAME
# ===========================================================================

_ONES3 = {
    "type": "unknown",
    "shape": ["lon", "lat", "lev"],
    "defined_by": _makearray([[1, 3], [1, 2], [1, 2]], 1.0),
}
#: w1 over `lat` only: [10, 20].
_W1 = {"type": "unknown", "shape": ["lat"], "defined_by": _makearray([[1, 2]], [10.0, 20.0])}
#: w2 over `[lon, lat]`.
_W2 = {
    "type": "unknown",
    "shape": ["lon", "lat"],
    "defined_by": _makearray([[1, 3], [1, 2]], [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]),
}
#: z1 over `lev` only.
_Z1 = {"type": "unknown", "shape": ["lev"], "defined_by": _makearray([[1, 2]], [100.0, 200.0])}

_STATE3 = {"type": "unknown", "shape": ["lon", "lat", "lev"], "default": 0.0}


def _bare_eq(rhs):
    return [{"lhs": {"op": "D", "args": ["dp"], "wrt": "t"}, "rhs": rhs}]


def _agg_eq(expr):
    """The ORACLE spelling: an explicit per-cell aggregate over ``[i, j, k]``."""
    frame = {
        "op": "faq",
        "args": [],
        "output_idx": ["i", "j", "k"],
        "ranges": {"i": {"from": "lon"}, "j": {"from": "lat"}, "k": {"from": "lev"}},
    }
    return [
        {
            "lhs": {
                **frame,
                "expr": {
                    "op": "D",
                    "args": [{"op": "index", "args": ["dp", "i", "j", "k"]}],
                    "wrt": "t",
                },
            },
            "rhs": {**frame, "expr": expr},
        }
    ]


def test_case_a_subset_operand_replicates_like_the_aggregate() -> None:
    """A ``[lat]`` operand in a ``[lon, lat, lev]`` result.

    The measured corruption: ``w1`` came out varying along ``lev`` — so
    ``dp[1,1,2]`` was 20 where the oracle says 10, and ``dp[1,2,1]`` was 10
    where the oracle says 20. Same element count, so nothing raised.
    """
    variables = {"dp": _STATE3, "w1": _W1, "ones3": _ONES3}
    bare = _run(_doc(variables, _bare_eq({"op": "*", "args": ["w1", "ones3"]})), (3, 2, 2))
    oracle = _run(
        _doc(
            variables,
            _agg_eq(
                {
                    "op": "*",
                    "args": [
                        {"op": "index", "args": ["w1", "j"]},
                        {"op": "index", "args": ["ones3", "i", "j", "k"]},
                    ],
                }
            ),
        ),
        (3, 2, 2),
    )
    np.testing.assert_array_equal(bare, oracle)
    # The concrete numbers the audit pinned: w1 varies along `lat`, never `lev`.
    np.testing.assert_allclose(
        [bare[0, 0, 0], bare[0, 0, 1], bare[0, 1, 0], bare[0, 1, 1]], [10, 10, 20, 20]
    )


def test_case_a_bare_operand_alone_broadcasts_to_the_state() -> None:
    """``D(dp) = w1`` with no sibling to broadcast against.

    This used to raise ``RHS produced 2 elements for a state of shape (3,2,2)``.
    The operand IS meaningful — it is constant along the axes it does not name —
    so it must integrate, and agree with the aggregate spelling.
    """
    variables = {"dp": _STATE3, "w1": _W1}
    bare = _run(_doc(variables, _bare_eq("w1")), (3, 2, 2))
    oracle = _run(_doc(variables, _agg_eq({"op": "index", "args": ["w1", "j"]})), (3, 2, 2))
    np.testing.assert_array_equal(bare, oracle)
    np.testing.assert_allclose([bare[0, 0, 0], bare[0, 1, 0]], [10, 20])


def test_case_b_disjoint_subsets_form_the_outer_product() -> None:
    """``[lon, lat]`` times ``[lev]`` into ``[lon, lat, lev]``.

    Six elements against twelve cells, so this one at least RAISED before — but
    it raised a run-time size error for an expression that is perfectly
    well-defined under name alignment.
    """
    variables = {"dp": _STATE3, "w2": _W2, "z1": _Z1}
    bare = _run(_doc(variables, _bare_eq({"op": "*", "args": ["w2", "z1"]})), (3, 2, 2))
    oracle = _run(
        _doc(
            variables,
            _agg_eq(
                {
                    "op": "*",
                    "args": [
                        {"op": "index", "args": ["w2", "i", "j"]},
                        {"op": "index", "args": ["z1", "k"]},
                    ],
                }
            ),
        ),
        (3, 2, 2),
    )
    np.testing.assert_array_equal(bare, oracle)
    np.testing.assert_allclose([bare[2, 1, 0], bare[2, 1, 1]], [600.0, 1200.0])


def test_equal_rank_name_permuted_operand_transposes_not_reinterprets() -> None:
    """An operand declared ``[lat, lon]`` used in a ``[lon, lat]`` result.

    Not in the filed issue but the same defect: equal ranks meant NumPy lined
    the axes up positionally, so the operand was silently TRANSPOSED —
    ``dp[1,2]`` and ``dp[2,1]`` swapped. Square extents made it undetectable by
    any shape check.
    """
    square = {"lon": {"kind": "interval", "size": 3}, "lat": {"kind": "interval", "size": 3}}
    # wt[lat][lon] = 10*lat + lon, so wt is asymmetric and a transpose shows up.
    wt_values = [[10 * a + b for b in (1, 2, 3)] for a in (1, 2, 3)]
    variables = {
        "dp": {"type": "unknown", "shape": ["lon", "lat"], "default": 0.0},
        "wt": {
            "type": "unknown",
            "shape": ["lat", "lon"],
            "defined_by": _makearray([[1, 3], [1, 3]], wt_values),
        },
    }
    bare = _run(_doc(variables, _bare_eq("wt"), square), (3, 3))
    oracle_eq = [
        {
            "lhs": {
                "op": "faq",
                "args": [],
                "output_idx": ["i", "j"],
                "ranges": {"i": {"from": "lon"}, "j": {"from": "lat"}},
                "expr": {
                    "op": "D",
                    "args": [{"op": "index", "args": ["dp", "i", "j"]}],
                    "wrt": "t",
                },
            },
            "rhs": {
                "op": "faq",
                "args": [],
                "output_idx": ["i", "j"],
                "ranges": {"i": {"from": "lon"}, "j": {"from": "lat"}},
                # wt is indexed [lat, lon] = [j, i].
                "expr": {"op": "index", "args": ["wt", "j", "i"]},
            },
        }
    ]
    oracle = _run(_doc(variables, oracle_eq, square), (3, 3))
    np.testing.assert_array_equal(bare, oracle)
    # dp[lon=1, lat=2] reads wt[lat=2, lon=1] = 21, NOT wt[1][2] = 12.
    np.testing.assert_allclose([bare[0, 1], bare[1, 0]], [21, 12])


def test_observed_expression_is_aligned_too() -> None:
    """The result frame of an OBSERVED is its own declared shape.

    An observed is as much an array-level result as a state derivative, and its
    body was mis-aligned the same way.
    """
    variables = {
        "dp": _STATE3,
        "w1": _W1,
        "ones3": _ONES3,
        "q": {
            "type": "unknown",
            "shape": ["lon", "lat", "lev"],
            "defined_by": {"op": "*", "args": ["w1", "ones3"]},
        },
    }
    bare = _run(_doc(variables, _bare_eq("q")), (3, 2, 2))
    np.testing.assert_allclose(
        [bare[0, 0, 0], bare[0, 0, 1], bare[0, 1, 0], bare[0, 1, 1]], [10, 10, 20, 20]
    )


def test_operand_with_an_index_set_absent_from_the_result_is_rejected() -> None:
    """A ``[lev]`` operand in a ``[lon, lat]`` result cannot be aligned at all.

    There is no replication, transpose or reshape that gives it meaning, and
    that is decidable STATICALLY — so it is a validation error, not the run-time
    size error it used to be (and not a warning).
    """
    doc = _doc(
        {"dp": {"type": "unknown", "shape": ["lon", "lat"], "default": 0.0}, "z1": _Z1},
        _bare_eq("z1"),
    )
    report = validate_text(doc)
    assert not report.is_valid
    assert "array_shape_mismatch" in _codes(doc)
    message = "\n".join(_errors(doc))
    assert "'M.z1'" in message and "lev" in message


def test_the_emitted_record_matches_the_shared_fixture_contract() -> None:
    """Path, code, message and details are pinned to the cross-binding fixture.

    ``tests/invalid/array_broadcast/operand_index_set_not_in_result.esm`` has an
    entry in ``tests/invalid/expected_errors.json`` naming all four fields, and
    the conformance comparator checks Python's record against it. Pinning them
    here means a reworded message fails in Python's own suite instead of only
    surfacing as a cross-language diff.
    """
    doc = _doc(
        {"dp": {"type": "unknown", "shape": ["lon", "lat"], "default": 0.0}, "z1": _Z1},
        _bare_eq({"op": "*", "args": ["dp", "z1"]}),
    )
    records = [e for e in validate_text(doc).structural_errors if e.code == "array_shape_mismatch"]
    assert len(records) == 1, "one finding per operand, not one per offending axis"
    r = records[0]
    assert r.path == "/models/M/equations/0/rhs"  # JSON Pointer: /0/, not [0]
    assert r.message == (
        "Operand 'M.z1' of the array-level expression for 'M.dp' is declared over "
        "index set 'lev', which 'M.dp' is not shaped over"
    )
    assert r.details == {
        "variable": "dp",
        "operand": "z1",
        "operand_shape": ["lev"],
        "result_shape": ["lon", "lat"],
        "missing_index_set": "lev",
    }


def test_the_broadcast_spelling_is_governed_by_the_same_rule() -> None:
    """esm-spec §4.3.4: the alignment rule governs an array-level expression
    "whether spelled with an explicit ``broadcast`` node or written bare".

    So ``broadcast(fn="*", [w2, z1])`` must be rejected exactly as
    ``{"op": "*", "args": ["w2", "z1"]}`` is, and a named operand under a
    ``broadcast`` must be name-aligned exactly as a bare one is. Python
    implements that by including ``broadcast`` in ``ELEMENTWISE_OPS``.

    NOTE: Rust's ``is_elementwise_op`` does NOT list ``broadcast``, so as of
    this writing Rust applies the rule only to the bare spelling. Python follows
    the normative text here; if the two are reconciled the other way, the spec
    sentence has to change with it.
    """
    variables = {
        "dp": {"type": "unknown", "shape": ["lon", "lat"], "default": 0.0},
        "z1": _Z1,
        "w2": _W2,
    }
    for rhs in (
        {"op": "*", "args": ["w2", "z1"]},
        {"op": "broadcast", "fn": "*", "args": ["w2", "z1"]},
    ):
        assert "array_shape_mismatch" in _codes(_doc(variables, _bare_eq(rhs))), rhs

    # ...and the two spellings produce identical NUMBERS when they are legal.
    v3 = {"dp": _STATE3, "w1": _W1, "ones3": _ONES3}
    bare = _run(_doc(v3, _bare_eq({"op": "*", "args": ["w1", "ones3"]})), (3, 2, 2))
    bcast = _run(
        _doc(v3, _bare_eq({"op": "broadcast", "fn": "*", "args": ["w1", "ones3"]})), (3, 2, 2)
    )
    np.testing.assert_array_equal(bare, bcast)
    np.testing.assert_allclose(
        [bare[0, 0, 0], bare[0, 0, 1], bare[0, 1, 0], bare[0, 1, 1]], [10, 10, 20, 20]
    )


@pytest.mark.parametrize("op", ["^", "pow", "**"])
def test_power_aliases_are_all_elementwise(op: str) -> None:
    """``pow`` and ``**`` are registry ALIASES of ``^`` and are just as
    elementwise, so the walk must descend through all three spellings.

    Rust's ``is_elementwise_op`` matches the raw op string and lists only ``^``,
    so a ``pow``/``**`` node terminates its descent — a second, smaller instance
    of the same scope question as ``broadcast`` above.
    """
    doc = _doc(
        {"dp": {"type": "unknown", "shape": ["lon", "lat"], "default": 0.0}, "z1": _Z1},
        _bare_eq({"op": op, "args": ["z1", 2.0]}),
    )
    assert "array_shape_mismatch" in _codes(doc)


def test_unalignable_operand_is_rejected_inside_a_compound_expression() -> None:
    """The check follows the element-wise layer, not just the root."""
    doc = _doc(
        {
            "dp": {"type": "unknown", "shape": ["lon", "lat"], "default": 0.0},
            "z1": _Z1,
            "w2": _W2,
        },
        _bare_eq({"op": "+", "args": [{"op": "*", "args": ["w2", 2.0]}, "z1"]}),
    )
    assert not validate_text(doc).is_valid
    assert any("'M.z1'" in e for e in _errors(doc))


def test_alignable_operands_do_not_trigger_the_error() -> None:
    """Subsets and permutations are LEGAL — only the unalignable case errors."""
    for variables, rhs in (
        ({"dp": _STATE3, "w1": _W1, "ones3": _ONES3}, {"op": "*", "args": ["w1", "ones3"]}),
        ({"dp": _STATE3, "w2": _W2, "z1": _Z1}, {"op": "*", "args": ["w2", "z1"]}),
        ({"dp": _STATE3, "w1": _W1}, "w1"),
    ):
        assert _verdict(_doc(variables, _bare_eq(rhs))).is_valid


def test_an_index_use_of_a_foreign_index_set_is_not_flagged() -> None:
    """``index(z1, k)`` inside an aggregate is NOT an array-level operand.

    The walk must stop at ``index``/``faq``: those name their own axes
    explicitly, so a ``[lev]`` field read there is correct, not misaligned. A
    check that flagged it would break every correct aggregate in the corpus.
    """
    doc = _doc(
        {"dp": _STATE3, "z1": _Z1},
        _agg_eq({"op": "index", "args": ["z1", "k"]}),
    )
    assert validate_text(doc).is_valid
    out = _run(doc, (3, 2, 2))
    np.testing.assert_allclose([out[0, 0, 0], out[0, 0, 1]], [100, 200])


# ===========================================================================
# The scope boundary: ANONYMOUS shapes keep POSITIONAL semantics
# ===========================================================================


def test_broadcast_keeps_julia_left_alignment_for_anonymous_operands() -> None:
    """``reshape`` results carry no index-set names, so ``broadcast`` keeps its
    established left-align rule for them: ``(3,) .+ (1,3) -> (3,3)``.

    This is the boundary of name-based alignment. It only applies where names
    exist; anonymous shapes are unchanged by this work.
    """
    ctx = _ctx({"a": np.array([1.0, 2.0, 3.0]), "b": np.array([100.0, 200.0, 300.0])})
    out = eval_expr(
        ExprNode(
            op="broadcast",
            args=["a", ExprNode(op="reshape", args=["b"], shape=[1, 3])],
            fn="+",
        ),
        ctx,
    )
    assert out.shape == (3, 3)
    assert out[0, 0] == pytest.approx(101.0)
    assert out[2, 1] == pytest.approx(203.0)


@pytest.mark.parametrize("wrapper", ["reshape", "transpose", "concat"])
def test_anonymous_shape_operands_are_left_positional(wrapper: str) -> None:
    """A named operand wrapped in ``reshape``/``transpose``/``concat`` loses its
    names, and the alignment pass must not reach through the wrapper.

    ``align_expression`` descends the element-wise layer ONLY; a shape op's
    operand is that op's business. Pinned so a future widening of the walk is
    caught here rather than by silently re-shaping somebody's ``concat``.
    """
    from earthsci_ast.index_alignment import align_expression

    var_axes = {"w1": ("lat",)}
    sizes = {"lon": 3, "lat": 2, "lev": 2}
    inner = {"op": wrapper, "args": ["w1"], "shape": [2], "perm": [0], "axis": 0}
    expr = {"op": "*", "args": [inner, "ones3"]}
    assert align_expression(expr, ("lon", "lat", "lev"), var_axes, sizes) == expr


def test_alignment_is_a_no_op_when_the_operand_is_already_in_frame() -> None:
    """The overwhelmingly common case must produce an IDENTICAL tree, so a
    document that was already unambiguous keeps byte-identical numerics."""
    from earthsci_ast.index_alignment import align_expression

    var_axes = {"a": ("lon", "lat"), "b": ("lon", "lat")}
    expr = {"op": "+", "args": ["a", "b"]}
    assert align_expression(expr, ("lon", "lat"), var_axes, {"lon": 3, "lat": 2}) is expr


def test_alignment_declines_on_a_derived_index_set() -> None:
    """A ``derived`` set's extent is data-dependent, so no static rank-lift is
    possible; the operand is left positional rather than guessed at."""
    from earthsci_ast.index_alignment import align_expression, axis_sizes

    sizes = axis_sizes({"lat": {"kind": "interval", "size": 2}, "cells": {"kind": "derived"}})
    assert "cells" not in sizes
    expr = {"op": "*", "args": ["w1", "x"]}
    assert align_expression(expr, ("cells", "lat"), {"w1": ("lat",)}, sizes) is expr


@pytest.mark.parametrize("with_state", [False, True])
def test_native_named_parameter_axes_at_output(with_state: bool) -> None:
    """Named parameters align in both output paths, including inferred observations."""
    variables = {
        "q": {"type": "parameter", "shape": ["lat"], "default": [5, 8]},
        "c": {"type": "parameter", "shape": ["lon"], "default": [3, 10, 20]},
        "singleton": {"type": "parameter", "shape": ["one"], "default": 4},
        "reordered": {"type": "unknown", "shape": ["lon", "lat"], "defined_by": "product"},
        "product": {"type": "unknown", "defined_by": {"op": "*", "args": ["q", "c"]}},
        "explicit": {
            "type": "unknown",
            "shape": ["lon", "lat"],
            "defined_by": {"op": "broadcast", "fn": "+", "args": ["q", "c"]},
        },
        "gather": {
            "type": "unknown",
            "defined_by": {"op": "index", "args": [{"op": "+", "args": ["q", "c"]}, 2, 3]},
        },
        "mixed": {
            "type": "unknown",
            "shape": ["lon", "lat"],
            "defined_by": {"op": "+", "args": ["q", _const([100, 200, 300])]},
        },
        "subset": {"type": "unknown", "shape": ["lon", "lat"], "defined_by": "q"},
        "sampled": {
            "type": "unknown",
            "defined_by": {
                "op": "+",
                "args": [
                    "q",
                    {"op": "index", "args": ["singleton", 1]},
                    "clock" if with_state else "t",
                ],
            },
        },
    }
    equations = []
    if with_state:
        variables["clock"] = {"type": "unknown", "default": 0}
        equations.append({"lhs": {"op": "D", "args": ["clock"], "wrt": "t"}, "rhs": 1})
    doc = json.loads(_doc(variables, equations, {**GRID, "one": {"kind": "interval", "size": 1}}))
    doc["models"]["M"]["tests"] = [
        {
            "id": "outputs",
            "time_span": {"start": 0, "end": 1},
            "assertions": [
                {"variable": "explicit", "coords": {"lat": 2, "lon": 3}, "time": 0, "expected": 28},
                {"variable": "product[2,3]", "time": 0, "expected": 160},
                {"variable": "reordered[3,2]", "time": 0, "expected": 160},
                {"variable": "gather", "time": 0, "expected": 28},
                {"variable": "mixed[3,2]", "time": 0, "expected": 308},
                {"variable": "subset[3,2]", "time": 0, "expected": 8},
                {"variable": "sampled[2]", "time": 1, "expected": 13},
            ],
        }
    ]
    results = run_inline_tests(load_string(json.dumps(doc)), compiler="native")
    assert len(results) == 7
    assert all(result.passed for result in results), results


def test_promoted_axes_handles_reverse_definition_chain() -> None:
    """The inferred frame cannot depend on Python's call stack or equation order."""
    from earthsci_ast.flatten import FlattenedEquation, flatten
    from earthsci_ast.index_alignment import promoted_axes

    flat = flatten(
        load_string(_doc({"q": {"type": "parameter", "shape": ["lat"], "default": 1}}, []))
    )
    flat.equations = [FlattenedEquation(f"M.alias{i}", f"M.alias{i + 1}", "M") for i in range(1500)]
    flat.equations.append(FlattenedEquation("M.alias1500", "M.q", "M"))
    assert promoted_axes(flat)["M.alias0"] == ("lat",)


def _lat_faq() -> dict:
    return {
        "op": "faq",
        "args": [],
        "output_idx": ["i"],
        "ranges": {"i": {"from": "lat"}},
        "expr": {"op": "index", "args": ["q", "i"]},
    }


def _nested_producer_doc(equations: list, z_shape: list | None, assertion: dict) -> dict:
    variables = {
        "q": {"type": "parameter", "units": "1", "shape": ["lat"], "default": [5, 8, 9]},
        "c": {"type": "parameter", "units": "1", "shape": ["lon"], "default": [3, 10, 20]},
        "k": {"type": "parameter", "units": "1", "default": 1},
        "w": {"type": "unknown", "units": "1"},
        "z": {"type": "unknown", "units": "1"},
    }
    if z_shape is not None:
        variables["z"]["shape"] = z_shape
    if not any(eq["lhs"] == "w" for eq in equations):
        del variables["w"]
    return {
        "esm": "2.3.0",
        "metadata": {"name": "NestedProducer"},
        # Equal extents: a positional broadcast gives a finite, wrong answer.
        "index_sets": {
            "lat": {"kind": "interval", "size": 3},
            "lon": {"kind": "interval", "size": 3},
        },
        "models": {
            "M": {
                "variables": variables,
                "equations": equations,
                "tests": [
                    {"id": "t", "time_span": {"start": 0, "end": 1}, "assertions": [assertion]}
                ],
            }
        },
    }


_NESTED_CASES = {
    # `w = k * faq(lat)` is over [lat]; `z = w + c` is the [lat, lon] union.
    "via_definition": (
        [
            {"lhs": "w", "rhs": {"op": "*", "args": ["k", _lat_faq()]}},
            {"lhs": "z", "rhs": {"op": "+", "args": ["w", "c"]}},
        ],
        None,
        "z[2,3]",
    ),
    "inline_undeclared": (
        [{"lhs": "z", "rhs": {"op": "+", "args": [{"op": "*", "args": ["k", _lat_faq()]}, "c"]}}],
        None,
        "z[2,3]",
    ),
    "inline_declared_transposed": (
        [{"lhs": "z", "rhs": {"op": "+", "args": ["c", {"op": "*", "args": ["k", _lat_faq()]}]}}],
        ["lon", "lat"],
        "z[3,2]",
    ),
}


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
@pytest.mark.parametrize("case", sorted(_NESTED_CASES))
def test_nested_producer_contributes_its_axes_to_the_union(case: str, compiler: str) -> None:
    """A ``faq`` under an elementwise op (``k * faq(...)``) names its index sets
    on the value path, so the undeclared result is the [lat, lon] union and
    each operand is placed by name (esm-spec §4.3.4, §9.6.11). Reading it as a
    scalar built ``z`` over one axis and broadcast ``c`` by position."""
    equations, z_shape, cell = _NESTED_CASES[case]
    assertion = {"variable": cell, "time": 0, "expected": 8 + 20}
    doc = _nested_producer_doc(equations, z_shape, assertion)
    results = run_inline_tests(load_string(json.dumps(doc)), compiler=compiler)
    assert [(r.passed, r.actual) for r in results] == [(True, 28.0)], results


def test_promoted_axes_reads_a_nested_producer() -> None:
    from earthsci_ast.flatten import flatten
    from earthsci_ast.index_alignment import promoted_axes

    equations, _, cell = _NESTED_CASES["via_definition"]
    doc = _nested_producer_doc(equations, None, {"variable": cell, "time": 0, "expected": 0})
    axes = promoted_axes(flatten(load_string(json.dumps(doc))))
    assert axes["M.w"] == ("lat",)
    assert axes["M.z"] == ("lat", "lon")


def _singleton_axis_doc(rhs) -> str:
    return json.dumps(
        {
            "esm": "2.3.0",
            "metadata": {"name": "SingletonAxis"},
            "index_sets": {
                "lat": {"kind": "interval", "size": 2},
                "one": {"kind": "interval", "size": 1},
            },
            "models": {
                "M": {
                    "variables": {
                        "s": {"type": "parameter", "units": "1", "shape": ["one"], "default": [4]},
                        "k": {"type": "parameter", "units": "1", "default": 2},
                        "y": {"type": "unknown", "units": "1", "shape": ["lat"]},
                    },
                    "equations": [{"lhs": "y", "rhs": rhs}],
                    "tests": [
                        {
                            "id": "t",
                            "time_span": {"start": 0, "end": 1},
                            "assertions": [
                                {"variable": "y", "coords": {"lat": 2}, "time": 0, "expected": 8}
                            ],
                        }
                    ],
                }
            },
        }
    )


_SINGLETON_RHS = ["s", {"op": "*", "args": ["s", "k"]}]


@pytest.mark.parametrize("rhs", _SINGLETON_RHS, ids=["alias", "scaled"])
def test_a_one_element_axis_is_not_an_axis_of_the_result(rhs) -> None:
    """``s`` over ``["one"]`` (extent 1) in a ``["lat"]`` result: alignment is
    by NAME, so ``one`` has no result axis to fill, whatever its extent
    (esm-spec §4.3.4 rule 1). A bare ``y = rhs`` definition is checked like
    ``D(y) = rhs``."""
    doc = _singleton_axis_doc(rhs)
    assert "array_shape_mismatch" in _codes(doc)
    assert any("'M.s'" in m and "'one'" in m for m in _errors(doc))


@pytest.mark.parametrize("compiler", ["interpreter", "native"])
@pytest.mark.parametrize("rhs", _SINGLETON_RHS, ids=["alias", "scaled"])
def test_a_one_element_axis_is_refused_at_build(rhs, compiler: str, monkeypatch) -> None:
    """The build refuses it too, rather than stretching the one element over
    ``lat``: with load-time validation bypassed, the run reports the mismatch."""
    import earthsci_ast.parse as parse

    monkeypatch.setattr(parse, "_validate_structural", lambda *a, **k: None)
    results = run_inline_tests(load_string(_singleton_axis_doc(rhs)), compiler=compiler)
    assert [r.passed for r in results] == [False]
    assert "array_shape_mismatch" in (results[0].message or "")


def test_unshadowed_loop_does_not_scan_variable_axes():
    from earthsci_ast.index_alignment import _Scope

    class Axes(dict):
        def __iter__(self):
            raise AssertionError("unexpected scan of variable axes")

    scope = _Scope(Axes(p=("x",)))
    assert scope.without([]) is scope
    assert scope.without(["i"]) is scope
