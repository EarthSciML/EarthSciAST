"""Index-range expansion — a dependency-free leaf module.

Holds :func:`expand_range`, the expansion of a faq range spec
(``[start, stop]`` or ``[start, step, stop]``) into the explicit list of 1-based
index values, and the ``makearray`` extent rule (:func:`makearray_extents`,
:func:`is_empty_region`) every shape inference shares. It lives here, importing **nothing** from the rest of the package,
so both :mod:`earthsci_ast.flatten` and :mod:`earthsci_ast.numpy_interpreter` can
import it at module load without the historical import cycle that forced three
function-local ``from .flatten import _expand_range`` imports in the interpreter.

:mod:`earthsci_ast.flatten` re-exports it as ``_expand_range`` for its existing
callers.
"""

from __future__ import annotations


def expand_range(r: list[int]) -> list[int]:
    """Expand a range spec ``[start, stop]`` or ``[start, step, stop]``.

    Ranges are inclusive on both ends (matching Julia ``start:stop``).
    """
    if len(r) == 2:
        start, stop = r
        step = 1
    elif len(r) == 3:
        start, step, stop = r
    else:
        raise ValueError(f"Invalid range spec: {r}")
    if step == 0:
        raise ValueError(f"Range step cannot be zero: {r}")
    vals: list[int] = []
    v = int(start)
    stop = int(stop)
    step = int(step)
    if step > 0:
        while v <= stop:
            vals.append(v)
            v += step
    else:
        while v >= stop:
            vals.append(v)
            v += step
    return vals


def is_empty_region(region) -> bool:
    """True iff a ``makearray`` region covers no cell: some bound pair is the
    empty spelling ``[start, start - 1]`` (esm-spec §4.3.2). A further-inverted
    pair is refused at load (``makearray_region_inverted``), so any
    ``stop < start`` here is the empty spelling."""
    return any(int(hi) < int(lo) for lo, hi in region)


def makearray_extents(regions) -> list[int]:
    """The extent of an assembled ``makearray`` on each axis (esm-spec §4.3.2):
    ``1 … max stop``, the maximum taken over the NON-EMPTY regions only; 0 on
    every axis when every region is empty. The rank is that of ``regions[0]``.
    A region of another rank is ignored here; callers that must refuse it do."""
    if not regions:
        return []
    rank = len(regions[0])
    ext = [0] * rank
    for region in regions:
        if len(region) != rank or is_empty_region(region):
            continue
        for d, (_lo, hi) in enumerate(region):
            ext[d] = max(ext[d], int(hi))
    return ext
