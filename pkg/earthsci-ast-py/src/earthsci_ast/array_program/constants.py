"""Evaluates expressions over build-time data while a program is being built.

A value is computed by an array program of its own, never by another
evaluator, so it is what the program that needs it would have computed.
"""

from __future__ import annotations

from collections.abc import Callable, Hashable, Mapping, Sequence
from dataclasses import dataclass, field

import numpy as np

from ..esm_types import Expr
from ..expr_walk import iter_free_names
from .expressions import Lowering
from .nodes import Affine, ArrayProgram, InputSignature, IntegerValue, Output, ValueId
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


class _ConstantLowering(Lowering):
    """Lowers what can be known now: a scalar parameter is its value, which the
    program under construction then depends on, and a read of the state, the time
    or a forcing is refused."""

    def __init__(self, outer: Lowering) -> None:
        plan = WholeDomainPlan(outer.prepared)
        super().__init__(outer.prepared, plan, outer.evaluate, outer.names)
        self.constants = outer.constants
        self.baked_parameters = outer.baked_parameters
        self.rule = outer.rule
        self._open = list(outer._open)

    def _variable(self, kind: str, name: str, slot: int) -> ValueId:
        if kind == "parameter":
            self.baked_parameters.add(name)
            return self.builder.constant(self.prepared.param_values[name])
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
    lowering: Lowering, expressions: Sequence[Expr], rows: Mapping[str, np.ndarray], count: int
) -> list[np.ndarray]:
    """The value of each expression at each of ``count`` combinations of values of
    the index symbols, one vector per symbol."""

    def lower(inner: Lowering) -> list[ValueId]:
        symbols = {
            symbol: Affine.of(0, [(IntegerValue(inner.builder.constant(values, "int64")), 1)])
            for symbol, values in rows.items()
        }
        scope = Scope((count,), symbols)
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


def constant_variable(lowering: Lowering, name: str) -> np.ndarray:
    """The value of a variable that must be known now."""
    entry = lowering.names.resolve(name)
    if entry is not None and entry.kind == "array":
        return np.asarray(lowering.prepared.input_arrays[entry.name])
    if entry is not None and entry.name in lowering.names.definitions:
        evaluate_observeds(lowering, [entry.name])
        return lowering.constants.observeds[entry.name]
    return evaluate_constant(lowering, name, Scope())


def fixed_observeds(lowering: Lowering) -> frozenset[str]:
    """The observeds that depend on nothing a run can change: neither the state
    and the time nor a parameter or a forcing."""
    found: set[str] = set()
    for name, definition in lowering.prepared.ordered_observed:
        reads = set(iter_free_names(definition, seen=set())) - {name}
        entries = [lowering.names.resolve(read) for read in reads]
        if all(e is not None and (e.kind == "array" or e.name in found) for e in entries):
            found.add(name)
    return frozenset(found)
