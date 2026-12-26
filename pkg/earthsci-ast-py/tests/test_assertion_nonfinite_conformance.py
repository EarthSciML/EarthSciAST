"""esm-spec §6.6.3's pass predicate at an INFINITE ``expected``: finiteness is
judged before tolerance (CONFORMANCE_SPEC §5.20).

The shared documents of ``tests/conformance/assertion_nonfinite/`` run through
``scripts/run-inline-tests-conformance.py``. A document cannot write an infinite
``expected``, so that half is pinned here, on the predicate itself.
"""

from __future__ import annotations

import math

from earthsci_ast.inline_tests import _check_assertion


def test_check_assertion_judges_finiteness_before_tolerance() -> None:
    """The predicate itself, at the boundary the fixture cannot spell: JSON has
    no infinite literal, so ``expected = ±Inf`` is only reachable through the
    API. The same infinity matches; a different one, or a NaN, does not."""
    inf = math.inf
    nan = math.nan
    for rtol, atol in ((1e-9, 0.0), (0.0, 1e300), (1e-9, 1e300), (0.0, 0.0)):
        assert not _check_assertion(inf, 42.0, rtol, atol)
        assert not _check_assertion(inf, 0.0, rtol, atol)
        assert not _check_assertion(-inf, -42.0, rtol, atol)
        assert not _check_assertion(nan, 0.0, rtol, atol)
        assert not _check_assertion(nan, nan, rtol, atol)
        assert not _check_assertion(1e300, inf, rtol, atol)
        # The one legitimate non-finite match, and only with the same sign.
        assert _check_assertion(inf, inf, rtol, atol)
        assert _check_assertion(-inf, -inf, rtol, atol)
        assert not _check_assertion(inf, -inf, rtol, atol)
        assert not _check_assertion(-inf, inf, rtol, atol)
    # Unchanged for finite values, signed zero included.
    assert _check_assertion(1.0, 1.0 + 1e-12, 1e-9, 0.0)
    assert not _check_assertion(1.0, 1.1, 1e-9, 0.0)
    assert _check_assertion(-0.0, 0.0, 0.0, 0.0)
    assert _check_assertion(2.0, 2.0, 0.0, 0.0)
    assert not _check_assertion(2.0, 2.0000001, 0.0, 0.0)
