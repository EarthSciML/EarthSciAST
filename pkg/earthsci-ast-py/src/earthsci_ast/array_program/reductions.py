"""Lowers ``faq``: maps over output axes, reductions and running folds.

The terms of a reduction are computed over a box with the contracted axes in
front of those of the result, and folded over the contracted ones in ascending
order. A term that a filter or a row's length leaves out is replaced by the
identity of the reduction, which changes no accumulator.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import replace
from math import inf, prod
from typing import NamedTuple

import numpy as np

from ..esm_types import Expr, ExprNode
from ..numpy_interpreter import _resolve_semiring, _scan_direction
from .arrays import assemble_regions, axis_form, extents, whole_only
from .expressions import Lowering, lowers
from .nodes import (
    Affine,
    AxisPosition,
    Fold,
    FoldOp,
    Gather,
    IntegerValue,
    Outside,
    Scan,
    ScatterFold,
    Shape,
    Transpose,
    ValueId,
)
from .ranges import RaggedRange, SteppedRange, longest_row, resolve_range
from .relations import Relation, contracted_symbols, find_relation
from .scope import Lowered, Scope, add_affine, scale_affine, shift_affine


class _Reducer(NamedTuple):
    op: FoldOp
    #: The value of an empty reduction, which is also what every fold starts from.
    identity: float


_REDUCERS: Mapping[str, _Reducer] = {
    "+": _Reducer("add", 0.0),
    "*": _Reducer("multiply", 1.0),
    "max": _Reducer("maximum", -inf),
    "min": _Reducer("minimum", inf),
    "or": _Reducer("or", 0.0),
}


def _reducer(lowering: Lowering, e: ExprNode) -> _Reducer:
    op = _resolve_semiring(e)[0]
    if op not in _REDUCERS:
        lowering.refuse(f"a reduction by '{op}' cannot be lowered")
    return _REDUCERS[op]


def output_ranges(lowering: Lowering, e: ExprNode) -> dict[str, SteppedRange]:
    """The range of each output symbol, in the order of the output axes. An
    output axis that is the literal 1 has no symbol and is left out."""
    found = {}
    for symbol in e.output_idx or []:
        if not isinstance(symbol, str):
            continue
        if symbol not in (e.ranges or {}) or symbol in found:
            lowering.refuse(f"the output axis '{symbol}' does not have one range of its own")
        resolved = resolve_range(lowering, (e.ranges or {})[symbol])
        if isinstance(resolved, RaggedRange):
            lowering.refuse(f"the output axis '{symbol}' ranges over a ragged index set")
        found[symbol] = resolved
    return found


@lowers("faq")
def lower_faq(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """The value at every position of the output axes, or one number without."""
    outputs = output_ranges(lowering, e)
    if not outputs:
        return Lowered(_reduce(lowering, e, scope))
    whole_only(lowering, e, scope)
    running = _running_fold(lowering, e, outputs, scope)
    if running is not None:
        return Lowered(running)
    regions = _map_of_regions(lowering, e, outputs, scope)
    if regions is not None:
        return Lowered(regions)
    symbols = {s: found.along(axis) for axis, (s, found) in enumerate(outputs.items())}
    box = tuple(found.count for found in outputs.values())
    return Lowered(_reduce(lowering, e, replace(scope, box=box, symbols=symbols)))


def faq_cell(lowering: Lowering, e: ExprNode, forms: Sequence[Affine], scope: Scope) -> ValueId:
    """The value at the one-based position ``forms`` of the output axes, which
    lies inside them, over the scope's box."""
    outputs = output_ranges(lowering, e)
    bound = {s: found.at(form) for (s, found), form in zip(outputs.items(), forms)}
    return _reduce(lowering, e, replace(scope, symbols={**scope.symbols, **bound}))


# --------------------------------------------------------------------------- #
# Reductions
# --------------------------------------------------------------------------- #


def _reduce(lowering: Lowering, e: ExprNode, scope: Scope) -> ValueId:
    """The reduction over the contracted symbols, at every position of the box of
    ``scope``, which binds the output symbols."""
    builder = lowering.builder
    if e.expr is None:
        lowering.refuse("a 'faq' has no body")
    if e.distinct or e.key is not None:
        lowering.refuse("a 'faq' that makes an index set cannot be computed as an array")
    reducer = _reducer(lowering, e)
    admitted: ValueId | None
    outputs = {s for s in e.output_idx or [] if isinstance(s, str)}
    contracted = [s for s in e.ranges or {} if s not in outputs]
    if reducer.op == "or" and outputs and contracted and e.id is None:
        lowering.refuse("a 'bool_and_or' reduction with output axes cannot be computed")
    condition = e.filter
    relation = _relation(lowering, e, scope)
    if relation is None:
        inner, admitted = _contracted_box(lowering, e, contracted, scope)
    else:
        condition = relation.remaining
        scattered = _scatter(lowering, e, reducer, relation, scope)
        if scattered is not None:
            return scattered
        inner, admitted = _tabled(lowering, relation, scope)
    if condition is not None:
        within = inner if admitted is None else lowering.guarded(inner, admitted)
        keep = lowering.truth(lowering.expression(condition, within), within)
        admitted = keep if admitted is None else builder.binary("and", admitted, keep)
    within = inner if admitted is None else lowering.guarded(inner, admitted)
    if not contracted and outputs and relation is None:
        # A map: the body itself, not a fold of one term.
        value = lowering.value(e.expr, within)
        if admitted is None:
            return value
        return builder.select(
            admitted, value, builder.constant(reducer.identity, scope.element_type)
        )
    terms, identity = _terms(lowering, e.expr, reducer, admitted, within)
    lead = prod(inner.box[: len(inner.box) - len(scope.box)])
    terms = builder.reshape(builder.broadcast(terms, inner.box), (lead, *scope.box))
    folded = builder.add(Fold(reducer.op, terms, identity))
    return builder.convert(folded, scope.element_type)


def _terms(
    lowering: Lowering, body: Expr, reducer: _Reducer, admitted: ValueId | None, scope: Scope
) -> tuple[ValueId, ValueId]:
    """The terms of a reduction over the scope's box, the identity where one is
    not admitted, and that identity."""
    builder = lowering.builder
    if reducer.op == "or":
        terms = lowering.truth(lowering.expression(body, scope), scope)
        identity = builder.constant(False, "bool")
    else:
        terms = lowering.materialize(lowering.expression(body, scope), scope)
        identity = builder.constant(reducer.identity, scope.element_type)
    if admitted is not None:
        terms = builder.select(admitted, terms, identity)
    return terms, identity


def _contracted_box(
    lowering: Lowering, e: ExprNode, contracted: Sequence[str], scope: Scope
) -> tuple[Scope, ValueId | None]:
    """``scope`` with an axis in front for each contracted symbol, the first one
    outermost, and which combinations lie inside the rows of ragged ranges."""
    ranges = {s: resolve_range(lowering, (e.ranges or {})[s]) for s in contracted}
    ragged = {s: found for s, found in ranges.items() if isinstance(found, RaggedRange)}
    order = _nest_order(lowering, ranges)
    outputs = [s for s in e.output_idx or [] if isinstance(s, str)]
    direction = _scan_direction(e.filter, list(contracted), outputs)
    descending = direction is not None and not direction[0]
    counted = {}
    for symbol in order:
        found = ranges[symbol]
        if isinstance(found, RaggedRange):
            found = SteppedRange(1, 1, longest_row(lowering, found))
        counted[symbol] = found.ascending().reversed() if descending else found.ascending()
    inner = lowering.nested_scope(scope, tuple(found.count for found in counted.values()))
    symbols = {s: found.along(axis) for axis, (s, found) in enumerate(counted.items())}
    inner = replace(inner, symbols={**inner.symbols, **symbols})
    admitted: ValueId | None = None
    builder = lowering.builder
    for symbol, found in ((s, ragged[s]) for s in order if s in ragged):
        within = inner if admitted is None else lowering.guarded(inner, admitted)
        length = _row_length(lowering, found, within)
        here = builder.position(symbols[symbol], inner.box, "float64")
        reached = builder.compare("less_equal", here, length)
        admitted = reached if admitted is None else builder.binary("and", admitted, reached)
    return inner, admitted


def _nest_order(lowering: Lowering, ranges: Mapping[str, SteppedRange | RaggedRange]) -> list[str]:
    """The contracted symbols from the outermost: in the order they are given,
    but a ragged one after the contracted symbols its length depends on."""
    order: list[str] = []
    waiting = list(ranges)
    while waiting:
        for symbol in waiting:
            found = ranges[symbol]
            parents = found.parents if isinstance(found, RaggedRange) else ()
            if not any(parent in waiting for parent in parents):
                break
        else:
            lowering.refuse("ragged ranges depend on each other")
        waiting.remove(symbol)
        order.append(symbol)
    return order


def _row_length(lowering: Lowering, ragged: RaggedRange, scope: Scope) -> ValueId:
    """The length of the row at every position of the box, as a float."""
    for parent in ragged.parents:
        if parent not in scope.symbols:
            lowering.refuse(f"the parent '{parent}' of the range '{ragged.name}' is not bound")
    builder = lowering.builder
    if not builder.shape_of(lowering.variable(ragged.offsets)):
        length = lowering.subscript(ragged.offsets, scope)
    else:
        length = lowering.subscript(ragged.length(), scope)
    return builder.position(length, scope.box, "float64")


def _relation(lowering: Lowering, e: ExprNode, scope: Scope) -> Relation | None:
    """The index combinations the conditions of ``e`` admit, as constant lists,
    where that is needed or better than the box of all of them."""
    outputs = [s for s in e.output_idx or [] if isinstance(s, str)]
    if _scan_direction(e.filter, contracted_symbols(e), outputs) is not None and not e.join:
        return None
    ranges = {s: resolve_range(lowering, spec) for s, spec in (e.ranges or {}).items()}
    return find_relation(lowering, e, ranges, scope)


def _spread(lowering: Lowering, values: np.ndarray, box: Shape, axes: Sequence[int]) -> ValueId:
    """Constant positions, or a constant mask, over a box that has their axes at
    ``axes``."""
    builder = lowering.builder
    held = builder.constant(values, "bool" if values.dtype == bool else "int64")
    return builder.broadcast(held, box, axes)


def _tabled(lowering: Lowering, relation: Relation, scope: Scope) -> tuple[Scope, ValueId]:
    """``scope`` with one axis in front that runs over the combinations of each
    cell's group, and which entries of the table hold one."""
    builder = lowering.builder
    table = relation.over(scope)
    if table is not None:
        inner = lowering.nested_scope(scope, table.admitted.shape[:1])
        axes = [0, *(axis + 1 for axis in table.axes)]
        admitted = _spread(lowering, table.admitted, inner.box, axes)
        placed = {s: _spread(lowering, v, inner.box, axes) for s, v in table.positions.items()}
    else:
        # The group of a cell is only known when the program runs.
        table = relation.by_group()
        inner = lowering.nested_scope(scope, table.admitted.shape[:1])
        at = (
            Affine.of(0, [(AxisPosition(0), 1)]),
            *(shift_affine(inner.symbols[s], -low) for s, (low, _) in relation.groups.items()),
        )
        inside: tuple[Outside, ...] = tuple("inside" for _ in at)

        def taken(values: np.ndarray) -> ValueId:
            axes = range(values.ndim)
            held = _spread(lowering, values, values.shape, axes)
            return builder.add(Gather(held, at, inside, inner.box))

        admitted = taken(table.admitted)
        placed = {s: taken(values) for s, values in table.positions.items()}
    symbols = {s: Affine.of(0, [(IntegerValue(value), 1)]) for s, value in placed.items()}
    return replace(inner, symbols={**inner.symbols, **symbols}), admitted


def _scatter(
    lowering: Lowering, e: ExprNode, reducer: _Reducer, relation: Relation, scope: Scope
) -> ValueId | None:
    """The reduction as one pass over the admitted combinations, each folded into
    the cells of its group; ``None`` where a table of the groups does better, or
    where the groups are not whole axes of the box."""
    if not relation.count or not relation.is_sparse or scope.sweep:
        return None
    axes: list[int] = []
    for symbol, (low, extent) in relation.groups.items():
        form = scope.symbols[symbol]
        if len(form.terms) != 1:
            return None
        term, step = form.terms[0]
        if not isinstance(term, AxisPosition) or term.axis in axes:
            return None
        if scope.box[term.axis] != extent or (step, form.constant) not in (
            (1, low),
            (-1, low + extent - 1),
        ):
            return None
        axes.append(term.axis)
    rest = [axis for axis in range(len(scope.box)) if axis not in axes]
    box = (relation.count, *(scope.box[axis] for axis in rest))
    symbols = {}
    for symbol, values in relation.entries.items():
        held = _spread(lowering, values, box, (0,))
        symbols[symbol] = Affine.of(0, [(IntegerValue(held), 1)])
    at = [Affine(0)] * len(scope.box)
    # Invert each full-axis mapping for both guard reads and scatter destinations.
    destinations = np.zeros(relation.count, dtype=np.int64)
    for axis, (symbol, (_, extent)) in zip(axes, relation.groups.items()):
        form = scope.symbols[symbol]
        step = form.terms[0][1]
        at[axis] = scale_affine(shift_affine(symbols[symbol], -form.constant), step)
        positions = (relation.entries[symbol] - form.constant) * step
        destinations = destinations * extent + positions
    for k, axis in enumerate(rest, 1):
        at[axis] = axis_form(k, 0)
    for symbol, form in scope.symbols.items():
        if symbol in symbols:
            continue
        moved = Affine(form.constant)
        for term, coefficient in form.terms:
            if not isinstance(term, AxisPosition):
                return None
            moved = add_affine(moved, scale_affine(at[term.axis], coefficient))
        symbols[symbol] = moved
    builder = lowering.builder
    guard = scope.guard
    if guard is not None and builder.shape_of(guard):
        inside: tuple[Outside, ...] = tuple("inside" for _ in at)
        guard = builder.add(Gather(builder.broadcast(guard, scope.box), tuple(at), inside, box))
    inner = replace(scope, box=box, symbols=symbols, guard=guard)
    if relation.remaining is not None:
        admitted = lowering.truth(lowering.expression(relation.remaining, inner), inner)
        inner = lowering.guarded(inner, admitted)
    assert e.expr is not None
    terms, identity = _terms(lowering, e.expr, reducer, inner.guard, inner)
    folded = builder.add(
        ScatterFold(
            reducer.op,
            prod(relation.group_shape),
            builder.constant(destinations, "int64"),
            builder.broadcast(terms, box),
            builder.constant(np.ones(relation.count, dtype=bool), "bool"),
            identity,
        )
    )
    # The groups come first; put every axis back in its place.
    order = [*axes, *rest]
    folded = builder.reshape(folded, tuple(scope.box[axis] for axis in order))
    if order != sorted(order):
        folded = builder.add(Transpose(folded, tuple(order.index(k) for k in range(len(order)))))
    return builder.convert(folded, scope.element_type)


# --------------------------------------------------------------------------- #
# Special forms of a whole array
# --------------------------------------------------------------------------- #


def _running_fold(
    lowering: Lowering, e: ExprNode, outputs: Mapping[str, SteppedRange], scope: Scope
) -> ValueId | None:
    """A reduction over the window up to, or from, one output index, as a single
    running fold; ``None`` for a node that is not one."""
    contracted = [s for s in e.ranges or {} if s not in outputs]
    direction = _scan_direction(e.filter, contracted, list(outputs))
    if direction is None or e.expr is None or e.join or e.distinct or e.key is not None:
        return None
    forward, term_symbol, cell_symbol, inclusive = direction
    terms_range = resolve_range(lowering, (e.ranges or {})[term_symbol])
    if isinstance(terms_range, RaggedRange):
        return None
    # A window grows by one term from each cell to the next only when both
    # symbols take the same values and the term is the same in every window.
    ascending = terms_range.ascending()
    cells = outputs[cell_symbol]
    own = Scope(symbols={cell_symbol: Affine(0)})
    if ascending != cells.ascending() or lowering.varies(e.expr, own):
        return None
    reducer = _reducer(lowering, e)
    if reducer.op == "or":
        lowering.refuse("a 'bool_and_or' reduction with output axes cannot be computed")
    builder = lowering.builder
    others = [s for s in outputs if s != cell_symbol]
    symbols = {
        term_symbol: ascending.along(0),
        **{s: outputs[s].along(axis) for axis, s in enumerate(others, 1)},
    }
    box = (ascending.count, *(outputs[s].count for s in others))
    inner = replace(scope, box=box, symbols=symbols)
    if not inclusive and lowering.may_fault(e.expr):
        # No window holds the last term of a fold that publishes before it folds.
        form = shift_affine(axis_form(0), 0)
        unused = Affine(ascending.count if forward else 1)
        used = builder.compare(
            "not_equal", builder.position(form, box), builder.position(unused, box)
        )
        inner = lowering.guarded(inner, used)
    folded = builder.add(
        Scan(
            reducer.op,
            lowering.value(e.expr, inner),
            builder.constant(reducer.identity, scope.element_type),
            inclusive,
            reverse=not forward,
        )
    )
    # Back to the order of the output axes, and of the cells along the folded one.
    axis = list(outputs).index(cell_symbol)
    here = Affine.of(0, [(AxisPosition(axis), 1)])
    if cells.step < 0:
        here = Affine.of(cells.count - 1, [(AxisPosition(axis), -1)])
    rest = [Affine.of(0, [(AxisPosition(k), 1)]) for k in range(len(outputs)) if k != axis]
    if axis == 0 and cells.step > 0:
        return folded
    shape = tuple(found.count for found in outputs.values())
    inside: tuple[Outside, ...] = tuple("inside" for _ in outputs)
    return builder.add(Gather(folded, (here, *rest), inside, shape))


def _map_of_regions(
    lowering: Lowering, e: ExprNode, outputs: Mapping[str, SteppedRange], scope: Scope
) -> ValueId | None:
    """A map that gives every element of a ``makearray`` its own place. Each
    region is computed on its own box, not on that of the whole map."""
    body = e.expr
    if (
        not isinstance(body, ExprNode)
        or body.op != "index"
        or list(body.args[1:]) != list(outputs)
        or set(e.ranges or {}) != set(outputs)
        or e.filter is not None
        or e.join
        or e.distinct
        or e.key is not None
        or _reducer(lowering, e).op == "or"
    ):
        return None
    base = body.args[0]
    if not isinstance(base, ExprNode) or base.op != "makearray":
        return None
    shape = tuple(found.count for found in outputs.values())
    starts_at_one = all((found.start, found.step) == (1, 1) for found in outputs.values())
    held = extents(lowering, base, scope)
    if not starts_at_one or len(held) != len(shape) or any(n > m for n, m in zip(held, shape)):
        return None
    # The regions name the positions by the symbols of the map, their own or not.
    if (base.output_idx or list(outputs)) != list(outputs):
        return None
    return assemble_regions(lowering, base, list(outputs), shape, scope)
