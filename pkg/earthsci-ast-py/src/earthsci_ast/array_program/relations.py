"""Turns joins, overlaps, ragged rows and equality filters over build-time data
into constant lists of the index combinations they admit.

Every condition is a relation: a list of combinations of index values. The keys
of an equality are one more column, which its two sides share, so a relation of
all the conditions together is their natural join. It is found with NumPy while
the program is being built, at the cost of the combinations that remain rather
than of all those the ranges span.
"""

from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from math import frexp, ldexp, prod
from typing import Any, NoReturn

import numpy as np

from ..compiler import CompilerRefusedRuleError
from ..esm_types import Expr, ExprNode
from ..expr_walk import iter_free_names
from ..numpy_interpreter import EvalContext, _folds_descending, _resolve_join
from ..sympy_bridge import SimulationError
from .constants import constant_variable, evaluate_rows, fixed_observeds
from .expressions import Lowering
from .nodes import AxisPosition, Shape
from .ranges import IndexRange, RaggedRange, SteppedRange, longest_row
from .scope import Scope, affine_bounds

#: The columns of a relation, one row per combination.
_Columns = dict[str, np.ndarray]

#: A table is used unless it has more than this many places per combination.
SPARSE = 8


@dataclass(frozen=True)
class RelationTable:
    """The index combinations that contribute to each group, in contraction
    order. Both arrays have the shape ``[largest group, *groups]``, where the
    groups are the positions along some axes of a box."""

    #: Contracted symbol -> its value, as the author counts it, in each entry.
    positions: Mapping[str, np.ndarray]
    #: False where a group has fewer entries than the largest one.
    admitted: np.ndarray
    #: The axes of the box the groups run along.
    axes: tuple[int, ...]


@dataclass(frozen=True)
class Relation:
    """Every index combination a node admits, sorted by group and, in a group, by
    contraction order. Symbols of the scope that the conditions do not mention
    are not part of it: they admit the same combinations everywhere."""

    #: The value of each contracted symbol, and of each grouping one, in each entry.
    entries: Mapping[str, np.ndarray]
    contracted: tuple[str, ...]
    #: The grouping symbols, with the least value and the number of values of each.
    groups: Mapping[str, tuple[int, int]]
    #: What is left of the filter once its equalities are conditions.
    remaining: Expr | None

    @property
    def count(self) -> int:
        """How many combinations are admitted."""
        return len(next(iter(self.entries.values()), ()))

    @property
    def group_shape(self) -> Shape:
        return tuple(extent for _, extent in self.groups.values())

    def group_of_entries(self) -> np.ndarray:
        """The row-major number of the group each entry is in."""
        return _numbered(self.entries, self.groups, self.count)

    @property
    def is_sparse(self) -> bool:
        """Whether a table would be mostly empty."""
        largest = int(np.max(np.bincount(self.group_of_entries()), initial=0))
        return largest * prod(self.group_shape) > SPARSE * self.count

    def by_group(self) -> RelationTable:
        """The table over the values of the grouping symbols."""
        group = self.group_of_entries()
        cells = prod(self.group_shape)
        sizes = np.bincount(group, minlength=cells)
        largest = int(np.max(sizes, initial=0))
        place = np.arange(self.count) - (np.cumsum(sizes) - sizes)[group]
        admitted = np.zeros((largest, cells), dtype=bool)
        admitted[place, group] = True
        positions = {}
        for symbol in self.contracted:
            values = self.entries[symbol]
            # An empty place repeats a value that lies in the symbol's range.
            held = np.full((largest, cells), values[0] if self.count else 1, dtype=np.int64)
            held[place, group] = values
            positions[symbol] = held.reshape(largest, *self.group_shape)
        shape = (largest, *self.group_shape)
        return RelationTable(positions, admitted.reshape(shape), tuple(range(len(self.groups))))

    def over(self, scope: Scope) -> RelationTable | None:
        """The table over the axes of the scope's box that place the grouping
        symbols, or ``None`` where one has a run-time value."""
        forms = [scope.symbols[symbol] for symbol in self.groups]
        terms = [term for form in forms for term, _ in form.terms]
        axes = sorted({term.axis for term in terms if isinstance(term, AxisPosition)})
        if any(not isinstance(term, AxisPosition) for term in terms):
            return None
        table = self.by_group()
        at = np.indices([scope.box[axis] for axis in axes])
        subscripts = []
        for form, (low, _) in zip(forms, self.groups.values()):
            place: Any = form.constant - low
            for term, coefficient in form.terms:
                assert isinstance(term, AxisPosition)
                place = place + coefficient * at[axes.index(term.axis)]
            subscripts.append(place)
        where = (slice(None), *subscripts)
        return RelationTable(
            {symbol: values[where] for symbol, values in table.positions.items()},
            table.admitted[where],
            tuple(axes),
        )


# --------------------------------------------------------------------------- #
# The natural join
# --------------------------------------------------------------------------- #


def _numbered(
    columns: Mapping[str, np.ndarray], sizes: Mapping[str, tuple[int, int]], count: int
) -> np.ndarray:
    """One number per row that is equal where the columns named in ``sizes`` are,
    and that sorts as they do. ``sizes`` holds the least value and extent of each."""
    number = np.zeros(count, dtype=np.int64)
    for name, (low, extent) in sizes.items():
        number = number * extent + (columns[name] - low)
    return number


def _shared_numbers(left: _Columns, right: _Columns) -> tuple[np.ndarray, np.ndarray]:
    """The rows of two relations as numbers that are equal where the columns the
    two share are."""
    shared = left.keys() & right.keys()
    count = _rows(left) + _rows(right)
    columns = [np.concatenate((left[name], right[name])) for name in shared]
    if not columns:
        return np.zeros(_rows(left), dtype=np.int64), np.zeros(_rows(right), dtype=np.int64)
    codes: dict[Any, int] = {}
    keys = columns[0] if len(columns) == 1 else zip(*columns)
    numbers = np.fromiter((codes.setdefault(k, len(codes)) for k in keys), np.int64, count)
    return numbers[: _rows(left)], numbers[_rows(left) :]


def _rows(columns: _Columns) -> int:
    return len(next(iter(columns.values())))


def _matches(left: _Columns, right: _Columns) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """For each row of ``left``, where its matches start in the order ``right`` is
    returned in, and how many there are."""
    wanted, held = _shared_numbers(left, right)
    # Stable integer argsort uses radix sort. Dense codes index the buckets directly.
    order = np.argsort(held, kind="stable")
    counts = np.bincount(held, minlength=len(wanted) + len(held))
    first = np.cumsum(counts) - counts
    return order, first[wanted], counts[wanted]


def _natural_join(relations: Sequence[_Columns]) -> _Columns:
    """The combinations every relation holds. Each step takes the relation that
    leaves the fewest, and one that shares no column only when all do."""
    waiting = sorted(relations, key=_rows)
    joined = waiting.pop(0)
    while waiting:
        linked = [k for k, other in enumerate(waiting) if joined.keys() & other.keys()]
        found = {k: _matches(joined, waiting[k]) for k in linked or [0]}
        best = min(found, key=lambda k: int(found[k][2].sum()))
        order, first, counts = found[best]
        rows = np.repeat(np.arange(len(counts)), counts)
        within = np.arange(len(rows)) - np.repeat(np.cumsum(counts) - counts, counts)
        taken = order[first[rows] + within]
        other = waiting.pop(best)
        joined = {
            **{name: values[taken] for name, values in other.items()},
            **{name: values[rows] for name, values in joined.items()},
        }
    return joined


# --------------------------------------------------------------------------- #
# The conditions of a node
# --------------------------------------------------------------------------- #


class _KeyValues(Mapping[str, Any]):
    """The build-time value of each variable, found when it is looked up."""

    def __init__(self, names: Sequence[str], value: Callable[[str], Any]) -> None:
        self._names = dict.fromkeys(names)
        self._value = value

    def __getitem__(self, name: str) -> Any:
        if name not in self._names:
            raise KeyError(name)
        return self._value(name)

    def __contains__(self, name: object) -> bool:
        return name in self._names

    def __iter__(self) -> Iterator[str]:
        return iter(self._names)

    def __len__(self) -> int:
        return len(self._names)


def _key_context(lowering: Lowering) -> EvalContext:
    """What :func:`~earthsci_ast.numpy_interpreter._resolve_join` reads keys and
    envelopes from: values computed on demand, and a refusal for a variable that
    a run can change."""
    prepared = lowering.prepared
    names = lowering.names

    def refused(name: str) -> NoReturn:
        lowering.refuse(f"a join reads '{name}', which is not known at construction")

    def array(name: str) -> np.ndarray:
        entry = names.resolve(name)
        if entry is not None and entry.kind == "forcing":
            refused(name)
        return constant_variable(lowering, name)

    return EvalContext(
        state_layout=_KeyValues(list(prepared.state_layout), refused),  # type: ignore[arg-type]
        state_shapes=prepared.shapes,
        param_values=prepared.param_values,
        observed_values={},
        y=np.zeros(0),
        t=0.0,
        index_sets=prepared.flat.index_sets,
        derived_rings=_KeyValues(  # type: ignore[arg-type]
            list(names.definitions), lambda name: constant_variable(lowering, name)
        ),
        derived_extents=prepared.derived_extents,
        input_arrays=_KeyValues(list(prepared.input_arrays), array),  # type: ignore[arg-type]
        factor_scope=prepared.factor_scope,
        var_index_sets=prepared.var_index_sets,
        const_array_names=frozenset(
            name
            for name, definition in names.definitions.items()
            if isinstance(definition, ExprNode) and definition.op == "const"
        ),
    )


def _sum_matches(
    x: np.ndarray, y: np.ndarray, total: float, op: str
) -> tuple[np.ndarray, np.ndarray]:
    """Match finite keys without rearranging a rounded sum or difference."""

    def radix_order(keys: np.ndarray) -> np.ndarray:
        # IEEE doubles sort as signed integers after reversing the magnitude
        # bits of negative values. Stable integer argsort uses radix sort.
        bits = keys.astype(np.float64, copy=False).view(np.int64)
        return np.argsort(bits ^ ((bits >> 63) & 0x7FFFFFFFFFFFFFFF), kind="stable")

    order = radix_order(x)
    ordered = x[order]
    partners = radix_order(y)
    combine = np.add if op == "+" else np.subtract
    if op == "+":
        partners = partners[::-1]

    # As y's contribution decreases, both ends of the interval of x
    # values rounding to total move only forward.
    first = np.empty(y.size, dtype=np.int64)
    counts = np.empty_like(first)
    low = high = 0
    for j in partners:
        while low < x.size and combine(ordered[low], y[j], dtype=np.float64) < total:
            low += 1
        high = max(low, high)
        while high < x.size and combine(ordered[high], y[j], dtype=np.float64) <= total:
            high += 1
        first[j] = low
        counts[j] = high - low
    rows = np.repeat(np.arange(y.size), counts)
    within = np.arange(rows.size) - np.repeat(np.cumsum(counts) - counts, counts)
    return order[first[rows] + within], rows


class _Conditions:
    """Collects the relations of one node."""

    def __init__(
        self, lowering: Lowering, node: ExprNode, ranges: Mapping[str, IndexRange], scope: Scope
    ) -> None:
        self.lowering = lowering
        self.node = node
        self.ranges = ranges
        self.scope = scope
        self.found: list[_Columns] = []
        #: The values of the symbols of enclosing nodes that rows depend on.
        self.outer: dict[str, SteppedRange] = {}
        self._keys = 0

    def values(self, symbol: str) -> np.ndarray:
        """Every value a symbol takes. A ragged one takes those of the longest row."""
        found: IndexRange = self.ranges[symbol] if symbol in self.ranges else self.outer[symbol]
        if isinstance(found, RaggedRange):
            found = SteppedRange(1, 1, longest_row(self.lowering, found))
        return found.start + found.step * np.arange(found.count, dtype=np.int64)

    def grid(self, symbols: Sequence[str]) -> _Columns:
        """All combinations of the values of ``symbols``, one per row."""
        grid = np.meshgrid(*(self.values(symbol) for symbol in symbols), indexing="ij")
        return {symbol: values.reshape(-1) for symbol, values in zip(symbols, grid)}

    def add_equality(self, sides: Sequence[tuple[Mapping[str, np.ndarray], np.ndarray]]) -> None:
        """The combinations at which the keys of two sides are equal. A NaN equals
        nothing."""
        key = f"key {self._keys}"  # no index symbol holds a space
        self._keys += 1
        for columns, keys in sides:
            kept = keys == keys
            self.found.append(
                {key: keys[kept], **{name: values[kept] for name, values in columns.items()}}
            )

    def add_joins(self) -> None:
        if not self.node.join:
            return
        positions = {symbol: self.values(symbol).tolist() for symbol in self.ranges}
        context = _key_context(self.lowering)
        for gate in _resolve_join(self.node, self.node.ranges or {}, positions, context):
            if gate.candidates is not None:
                left, right = gate.candidates.pair_array().T
                same = gate.sym_l == gate.sym_r
                kept = left == right if same else slice(None)
                self.found.append({gate.sym_l: left[kept], gate.sym_r: right[kept]})
                for symbol in {gate.sym_l, gate.sym_r}:
                    self.found.append({symbol: self.values(symbol)})
                continue
            assert gate.codes_l is not None and gate.codes_r is not None
            self.add_equality(
                [
                    (
                        {symbol: np.fromiter(codes, np.int64, len(codes))},
                        np.fromiter(codes.values(), np.int64, len(codes)),
                    )
                    for symbol, codes in ((gate.sym_l, gate.codes_l), (gate.sym_r, gate.codes_r))
                ]
            )

    def add_rows(self) -> None:
        """The places inside each row of the ragged ranges."""
        for symbol, found in self.ranges.items():
            if not isinstance(found, RaggedRange):
                continue
            lengths = np.asarray(constant_variable(self.lowering, found.offsets), dtype=float)
            if lengths.ndim == 0:
                self.found.append({symbol: self.values(symbol)})
                continue
            if lengths.ndim != len(found.parents):
                self.lowering.refuse(
                    f"the lengths of the range '{found.name}' have {lengths.ndim} axes and it "
                    f"has {len(found.parents)} parents"
                )
            for axis, parent in enumerate(found.parents):
                self._add_outer(parent, lengths.shape[axis], found.name)
            columns = self.grid(found.parents)
            inside = [
                (columns[parent] >= 1) & (columns[parent] <= extent)
                for parent, extent in zip(found.parents, lengths.shape)
            ]
            if not np.all(inside):
                self.lowering.refuse(
                    f"a parent of the range '{found.name}' lies outside its lengths"
                )
            at = tuple(columns[parent] - 1 for parent in found.parents)
            counts = np.maximum(np.rint(lengths[at]).astype(np.int64), 0)
            rows = np.repeat(np.arange(len(counts)), counts)
            slots = np.arange(len(rows)) - np.repeat(np.cumsum(counts) - counts, counts) + 1
            self.found.append(
                {**{name: values[rows] for name, values in columns.items()}, symbol: slots}
            )

    def _add_outer(self, parent: str, extent: int, name: str) -> None:
        if parent in self.ranges:
            return
        if parent not in self.scope.symbols:
            self.lowering.refuse(f"the parent '{parent}' of the range '{name}' is not bound")
        limits = affine_bounds(self.scope.symbols[parent], self.scope.box)
        if limits is None or limits[0] < 1 or limits[1] > extent:
            self.lowering.refuse(
                f"the parent '{parent}' of the range '{name}' is not known to have a length"
            )
        self.outer[parent] = SteppedRange(1, 1, extent)

    def add_filter(self) -> Expr | None:
        """Take the equalities of fixed data out of the filter; return the rest."""
        kept = []
        for part in _conjuncts(self.node.filter):
            sides = self._key_sides(part)
            if sides is None:
                kept.append(part)
            else:
                self.add_equality(sides)
        if len(kept) < 2:
            return kept[0] if kept else None
        return ExprNode(op="and", args=kept)

    def _index_key(self, term: Expr, symbol: str) -> tuple[_Columns, np.ndarray]:
        values = self.values(symbol)
        columns = {symbol: values}
        if term == symbol:
            return columns, values
        keys = evaluate_rows(self.lowering, [term], columns, values.size)[0]
        return columns, np.broadcast_to(keys, values.shape)

    def _key_sides(self, part: Expr) -> list[tuple[_Columns, np.ndarray]] | None:
        """The two sides of an equality that no run can change and that says which
        values of a contracted symbol to take."""
        if not isinstance(part, ExprNode) or part.op != "==" or len(part.args) != 2:
            return None
        sides = []
        fixed = fixed_observeds(self.lowering)
        element_type = self.lowering.operand_scope(part, self.scope).element_type
        for side in part.args:
            symbols = []
            for name in dict.fromkeys(iter_free_names(side, seen=set())):
                entry = self.lowering.names.resolve(name)
                if name in self.ranges:
                    symbols.append(name)
                elif name in self.scope.symbols or entry is None:
                    return None
                elif entry.kind != "array" and entry.name not in fixed:
                    return None
            sides.append(symbols)
        if set(sides[0]) & set(sides[1]) or not (set(sides[0]) | set(sides[1])) & set(
            contracted_symbols(self.node)
        ):
            return None
        try:
            # Split a sum or difference of two indices across the join. Only
            # rearrange arithmetic that is exact in float64.
            for k, pair in enumerate(part.args):
                if (
                    not sides[1 - k]
                    and isinstance(pair, ExprNode)
                    and pair.op in ("+", "-")
                    and len(pair.args) == len(sides[k]) == 2
                ):
                    a, b = pair.args
                    left, right = sides[k]
                    if right in iter_free_names(a, seen=set()) or left in iter_free_names(
                        b, seen=set()
                    ):
                        continue
                    target = evaluate_rows(self.lowering, [part.args[1 - k]], {}, 1)[0]
                    if target.size != 1:
                        continue
                    total = float(target.item())
                    first, x = self._index_key(a, left)
                    second, y = self._index_key(b, right)
                    # Use the largest common binary scale that leaves one
                    # bit for the sum. If all scaled values are integers,
                    # both the original sum and the rearrangement are exact.
                    peaks = [np.max(np.abs(key), initial=0) for key in (x, y)]
                    peak = np.max([abs(total), *peaks])
                    if not np.isfinite(peak):
                        continue
                    if peak < 2**52:
                        shift = 52 - frexp(peak)[1]
                        scaled = ldexp(total, shift)
                        u, v = (np.ldexp(key, shift, dtype=np.float64) for key in (x, y))
                        if scaled.is_integer() and all(
                            np.all(key == np.trunc(key)) for key in (u, v)
                        ):
                            wanted = scaled - v if pair.op == "+" else scaled + v
                            return [(first, u), (second, wanted)]
                    i, j = _sum_matches(x, y, total, pair.op)
                    return [({left: first[left][i]}, j), (second, np.arange(y.size))]
            found = []
            for side, symbols in zip(part.args, sides):
                columns = self.grid(symbols)
                count = _rows(columns) if columns else 1
                keys = evaluate_rows(self.lowering, [side], columns, count, element_type)[0]
                found.append((columns, np.broadcast_to(keys, (count,))))
            return found
        except (CompilerRefusedRuleError, SimulationError):
            # A read that fails for some combination may be one no cell takes.
            return None


def _conjuncts(e: Expr | None) -> Iterator[Expr]:
    if isinstance(e, ExprNode) and e.op == "and":
        for arg in e.args:
            yield from _conjuncts(arg)
    elif e is not None:
        yield e


def contracted_symbols(node: ExprNode) -> list[str]:
    outputs = [s for s in node.output_idx or [] if isinstance(s, str)]
    return [symbol for symbol in node.ranges or {} if symbol not in outputs]


def _ragged_is_sparse(lowering: Lowering, ranges: Mapping[str, IndexRange]) -> bool:
    """Whether the rows of a ragged range fill little of a box as wide as the
    longest one."""
    for found in ranges.values():
        if isinstance(found, RaggedRange):
            lengths = np.asarray(constant_variable(lowering, found.offsets), dtype=float)
            if lengths.size * longest_row(lowering, found) > SPARSE * np.sum(
                np.maximum(lengths, 0)
            ):
                return True
    return False


def find_relation(
    lowering: Lowering, node: ExprNode, ranges: Mapping[str, IndexRange], scope: Scope
) -> Relation | None:
    """The combinations of the contracted indices of ``node`` that its joins,
    overlaps, ragged ranges and equality filters admit, for each combination of
    the indices around them.

    ``None`` for a node without a join where the box of all combinations does as
    well, or whose rows are not known now. The keys of a join must be: one that
    is not refuses the rule.
    """
    conditions = _Conditions(lowering, node, ranges, scope)
    conditions.add_joins()
    contracted = contracted_symbols(node)
    remaining = conditions.add_filter() if contracted else node.filter
    if not conditions.found and not _ragged_is_sparse(lowering, ranges):
        return None
    try:
        conditions.add_rows()
    except CompilerRefusedRuleError:
        if node.join:
            raise
        return None
    covered = {name for columns in conditions.found for name in columns}
    conditions.found += [
        {symbol: conditions.values(symbol)} for symbol in contracted if symbol not in covered
    ]
    joined = _natural_join(conditions.found)
    groups = {}
    for symbol in [*ranges, *conditions.outer]:
        if symbol in joined and symbol not in contracted:
            values = conditions.values(symbol)
            low = int(values.min()) if len(values) else 1
            groups[symbol] = (low, int(np.max(values, initial=low)) - low + 1)
    outputs = [s for s in node.output_idx or [] if isinstance(s, str)]
    reverse = _folds_descending(node.filter, contracted, outputs)
    order = np.lexsort(
        [
            *(
                -joined[symbol] if reverse else joined[symbol]
                for symbol in reversed(sorted(contracted))
            ),
            _numbered(joined, groups, _rows(joined)),
        ]
    )
    return Relation(
        {symbol: joined[symbol][order] for symbol in [*groups, *contracted]},
        tuple(contracted),
        groups,
        remaining,
    )
