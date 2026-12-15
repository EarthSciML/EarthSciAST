"""An n-ary ``+`` or ``*`` folds its operands as it evaluates them.

The value is the left fold of the operands in written order (esm-spec §4.2),
and at most the accumulator and one operand are live, so a wide sum of
grid-sized operands needs the same peak memory as a narrow one.
"""

from __future__ import annotations

import tracemalloc

import numpy as np
import pytest

from earthsci_ast.compiler import CompilerPolicy, use_policy
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.numpy_interpreter import EvalContext, eval_expr

N_CELLS = 200_000


def _ctx(x: np.ndarray) -> EvalContext:
    return EvalContext(
        state_layout={"x": slice(0, x.size)},
        state_shapes={"x": x.shape},
        param_values={},
        observed_values={},
        y=x.copy(),
        t=0.0,
    )


def _wide(op: str, n_terms: int, faq: bool) -> ExprNode:
    x = ExprNode(op="index", args=["x", "i"]) if faq else "x"
    body = ExprNode(
        op=op,
        args=[ExprNode(op="*", args=[x, 1.0 + k / 7.0]) for k in range(n_terms)],
    )
    if not faq:
        return body
    return ExprNode(op="faq", output_idx=["i"], expr=body, ranges={"i": [1, N_CELLS]})


def _peak_cells(node: ExprNode, ctx: EvalContext) -> tuple[np.ndarray, float]:
    eval_expr(node, ctx)  # build any cached closure or generated body first
    tracemalloc.start()
    try:
        got = np.asarray(eval_expr(node, ctx), dtype=float)
        peak = tracemalloc.get_traced_memory()[1]
    finally:
        tracemalloc.stop()
    return got, peak / (8 * N_CELLS)


@pytest.mark.parametrize("op", ["+", "*"])
@pytest.mark.parametrize("faq", [False, True], ids=["expression", "faq-body"])
@pytest.mark.parametrize("compiler", ["interpreter", "native"])
def test_a_wide_fold_keeps_one_operand_live(op, faq, compiler) -> None:
    x = np.linspace(0.5, 1.5, N_CELLS)
    peaks = {}
    for n_terms in (4, 64):
        with use_policy(CompilerPolicy(compiler=compiler)):
            got, peaks[n_terms] = _peak_cells(_wide(op, n_terms, faq), _ctx(x))
        want = x * 1.0
        for k in range(1, n_terms):
            term = x * (1.0 + k / 7.0)
            want = want + term if op == "+" else want * term
        assert np.array_equal(got.view(np.uint64), want.view(np.uint64))
    # Before streaming, the 64-operand fold held all 64 operands at once.
    assert peaks[64] <= peaks[4] + 1.0, peaks
    assert peaks[64] < 8.0, peaks
