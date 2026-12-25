"""Lowers ``faq``: maps over output axes, reductions and running folds."""

from __future__ import annotations

from ..esm_types import ExprNode
from .expressions import Lowering, lowers
from .ranges import RaggedRange, resolve_range
from .scope import Lowered, Scope


@lowers("faq")
def lower_faq(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """The body at every position of the output axes. Only a map is lowered: one
    whose every range is an output axis and that has no other clause."""
    outputs = [symbol for symbol in e.output_idx or [] if isinstance(symbol, str)]
    ranges = e.ranges or {}
    if scope.box or scope.symbols:
        lowering.refuse("a 'faq' inside another one cannot be lowered")
    if e.join or e.filter is not None or e.distinct or e.key is not None:
        lowering.refuse("a 'faq' with a join, filter, distinct or key clause cannot be lowered")
    if e.expr is None or len(outputs) != len(e.output_idx or []):
        lowering.refuse("a 'faq' output axis that is not a symbol cannot be lowered")
    if set(ranges) != set(outputs) or len(set(outputs)) != len(outputs):
        lowering.refuse("a 'faq' that reduces over an index cannot be lowered")
    box: list[int] = []
    symbols = {}
    for axis, symbol in enumerate(outputs):
        found = resolve_range(lowering, ranges[symbol])
        if isinstance(found, RaggedRange):
            lowering.refuse(f"the output axis '{symbol}' ranges over a ragged index set")
        box.append(found.count)
        symbols[symbol] = found.along(axis)
    inner = Scope(tuple(box), symbols, scope.guard, scope.sweep, scope.element_type)
    return Lowered(lowering.value(e.expr, inner), _index_sets(e, outputs))


def _index_sets(e: ExprNode, outputs: list[str]) -> tuple[str, ...] | None:
    """The index sets of the output axes, if every one names one."""
    names = []
    for symbol in outputs:
        spec = (e.ranges or {})[symbol]
        if not isinstance(spec, dict):
            return None
        names.append(str(spec["from"]))
    return tuple(names)
