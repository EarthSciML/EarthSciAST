"""Evaluates expressions over build-time data while a program is being built.

A value is computed by an array program of its own, never by another
evaluator, so it is what the program that needs it would have computed.
"""

from __future__ import annotations

from collections.abc import Callable, Hashable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field

import numpy as np

from ..esm_types import Expr
from ..expr_walk import _operator_nodes, iter_free_names
from ..numpy_interpreter import _scoped_array_name
from .expressions import Lowering
from .names import element_type_of, order_live_observeds
from .nodes import (
    Affine,
    ArrayProgram,
    ElementType,
    InputSignature,
    IntegerValue,
    Output,
    ValueId,
)
from .scope import Scope
from .targets import WholeDomain, WholeDomainPlan
from .verify import verify

#: Runs a program that reads no input and returns its outputs in order. The
#: caller of a lowering supplies it, so this package runs nothing itself.
ConstantEvaluator = Callable[[ArrayProgram], list[np.ndarray]]


@dataclass
class ConstantStore:
    """The values one lowering run has computed so far."""

    #: Observeds, by name.
    observeds: dict[str, np.ndarray] = field(default_factory=dict)
    #: Other expressions, by identity, box and index symbols. The expression is
    #: kept so that its identity stays its own.
    expressions: dict[Hashable, tuple[Expr, np.ndarray]] = field(default_factory=dict)
    #: The observeds no run can change, once they have been looked for.
    fixed: frozenset[str] | None = None


class _ConstantLowering(Lowering):
    """Lowers what can be known now: a parameter is its value, which the program
    under construction then depends on, and a read of the state, the time or a
    forcing is refused."""

    def __init__(self, outer: Lowering) -> None:
        plan = WholeDomainPlan(outer.prepared)
        super().__init__(outer.prepared, plan, outer.evaluate, outer.names)
        self.constants = outer.constants
        self.baked_parameters = outer.baked_parameters
        self.baked_forcing = outer.baked_forcing
        self.rule = outer.rule
        self._open = list(outer._open)

    def _variable(self, kind: str, name: str, slot: int) -> ValueId:
        if kind == "parameter":
            self.baked_parameters.add(name)
            element_type = element_type_of(self.prepared, name)
            return self.builder.constant(self.prepared.param_values[name], element_type)
        if kind == "array_parameter":
            self.baked_forcing.add(name)
            kind = "array"
        if kind in ("state", "time", "forcing"):
            what = "the time" if kind == "time" else f"the {kind} '{name}'"
            self.refuse(f"a value that must be known at construction reads {what}")
        return super()._variable(kind, name, slot)


def _evaluate(
    lowering: Lowering, lower: Callable[[Lowering], Sequence[ValueId]]
) -> list[np.ndarray]:
    """The values ``lower`` asks for, computed by one program. The observeds they
    read are outputs of it too, so that no later program computes them again."""
    inner = _ConstantLowering(lowering)
    wanted = list(lower(inner))
    observeds = {
        name: value
        for name, value in inner._variables.items()
        if name in inner.names.definitions and name not in inner.constants.observeds
    }
    outputs = []
    for k, value in enumerate([*wanted, *observeds.values()]):
        box = tuple((0, extent) for extent in inner.builder.shape_of(value))
        outputs.append(Output("observed", f"value {k}", value, box))
    if not outputs:
        return []
    program = inner.builder.finish(WholeDomain(), InputSignature(), outputs)
    verify(program)
    values = lowering.evaluate(program)
    lowering.constants.observeds.update(zip(observeds, values[len(wanted) :]))
    return values[: len(wanted)]


def evaluate_constant(lowering: Lowering, e: Expr, scope: Scope) -> np.ndarray:
    """The value of ``e`` over the scope's box, or the whole array ``e`` is where
    the scope has none. The index symbols must not stand for run-time values."""
    if any(
        isinstance(term, IntegerValue) for form in scope.symbols.values() for term, _ in form.terms
    ):
        lowering.refuse("a value that must be known at construction reads a run-time position")
    symbols = tuple(sorted(scope.symbols.items(), key=lambda item: item[0]))
    key = (id(e), scope.box, symbols, scope.element_type)
    held = lowering.constants.expressions
    if key not in held:
        # Without the guard and the recurrence of the scope, which are run-time values.
        fixed = Scope(scope.box, dict(symbols), element_type=scope.element_type)

        def lower(inner: Lowering) -> list[ValueId]:
            if fixed.per_cell:
                return [inner.value(e, fixed)]
            return [inner.materialize(inner.expression(e, fixed), fixed)]

        held[key] = (e, _evaluate(lowering, lower)[0])
    return held[key][1]


def evaluate_rows(
    lowering: Lowering,
    expressions: Sequence[Expr],
    rows: Mapping[str, np.ndarray],
    count: int,
    element_type: ElementType = "float64",
) -> list[np.ndarray]:
    """The value of each expression at each of ``count`` combinations of values of
    the index symbols, one vector per symbol, computed in ``element_type``."""

    def lower(inner: Lowering) -> list[ValueId]:
        symbols = {
            symbol: Affine.of(0, [(IntegerValue(inner.builder.constant(values, "int64")), 1)])
            for symbol, values in rows.items()
        }
        scope = Scope((count,), symbols, element_type=element_type)
        return [inner.value(e, scope) for e in expressions]

    return _evaluate(lowering, lower)


def evaluate_observeds(lowering: Lowering, names: Sequence[str]) -> None:
    """Compute the observeds ``names`` now, together. Lowering then reads each as
    build-time data."""
    missing = [name for name in names if name not in lowering.constants.observeds]

    def lower(inner: Lowering) -> list[ValueId]:
        for name in missing:
            inner.variable(name)
        return []

    if missing:
        _evaluate(lowering, lower)


def begin_observeds(lowering: Lowering, roots: Sequence[Expr]) -> list[str]:
    """The observeds that the expressions ``roots`` need, in dependency order.
    Computes now, together, those of them that no run can change."""
    live, _ = order_live_observeds(lowering.prepared, lowering.names, roots)
    fixed = fixed_observeds(lowering)
    evaluate_observeds(lowering, [name for name in live if name in fixed])
    return live


def constant_variable(lowering: Lowering, name: str) -> np.ndarray:
    """The value of a variable that must be known now."""
    entry = lowering.names.resolve(name)
    if entry is not None and entry.kind in ("array", "array_parameter"):
        if entry.kind == "array_parameter":
            lowering.baked_forcing.add(entry.name)
        return np.asarray(lowering.prepared.input_arrays[entry.name])
    if entry is not None and entry.name in lowering.names.definitions:
        evaluate_observeds(lowering, [entry.name])
        return lowering.constants.observeds[entry.name]
    return evaluate_constant(lowering, name, Scope())


def fixed_observeds(lowering: Lowering) -> frozenset[str]:
    """The observeds that depend on nothing a run can change: neither the state
    and the time nor a parameter or a forcing."""
    if lowering.constants.fixed is None:
        entries = lowering.names.entries
        found: set[str] = set()
        for name, definition in lowering.prepared.ordered_observed:
            reads = {
                *iter_free_names(definition, seen=set()),
                *_reads_by_ranges(lowering, definition),
            }
            if all(
                read in entries and (entries[read].kind == "array" or entries[read].name in found)
                for read in reads - {name}
            ):
                found.add(name)
        lowering.constants.fixed = frozenset(found)
    return lowering.constants.fixed


def _reads_by_ranges(lowering: Lowering, definition: Expr) -> Iterator[str]:
    """The variables an expression reads through the rows of its ranges and the
    keys of its joins, which name them without being expressions."""
    prepared = lowering.prepared
    for node in _operator_nodes(definition, set()):
        for spec in (node.ranges or {}).values():
            entry = (
                prepared.flat.index_sets.get(str(spec.get("from")))
                if isinstance(spec, dict)
                else None
            )
            if entry is not None and entry.get("kind") == "ragged":
                yield prepared.factor_scope.get(entry["offsets"], entry["offsets"])
        for clause in node.join or []:
            overlap = clause.get("overlap") or {}
            keys = [key for pair in clause.get("on") or [] for key in pair]
            for key in (*keys, *overlap.get("src_env", ()), *overlap.get("tgt_env", ())):
                read = _scoped_array_name(key, lowering.names.entries)
                if read is not None:
                    yield read
