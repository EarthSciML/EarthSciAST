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


def region_value_axes(rank: int, singleton: list[bool]) -> list[int]:
    """The axes of a ``makearray`` region an array-valued region value of rank
    ``rank`` covers, given which of the region's axes are singletons (esm-spec
    §4.3.2: "an array-valued expression must match the region's shape
    (excluding singleton dimensions)"). A value of the region's rank covers
    every axis in order. A value of lower rank covers the region's
    non-singleton axes in order and must have one dimension per such axis. The interpreter places a
    value by this rule, and the lift over horizontal axes (§4.7) reads one at
    the cell by it. Raises ``ValueError`` when the value does not fit."""
    if rank == len(singleton):
        return list(range(rank))
    free = [d for d, s in enumerate(singleton) if not s]
    if rank > len(singleton):
        raise ValueError(
            f"an array region value of rank {rank} fills a region of rank {len(singleton)} "
            "(§4.3.2: it must match the region's shape, singleton axes excluded)"
        )
    if rank != len(free):
        raise ValueError(
            f"an array region value of rank {rank} fills a region of rank {len(singleton)} "
            f"with {len(free)} non-singleton axes (§4.3.2: a value of lower rank covers "
            "exactly the region's non-singleton axes)"
        )
    return free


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
