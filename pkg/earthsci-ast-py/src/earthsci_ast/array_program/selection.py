"""Keeps some of the terms of a prepared system's derivatives."""

from __future__ import annotations

from collections.abc import Collection
from dataclasses import replace

from ..classification import _derivative_targets
from ..error_handling import RANGE_SELECTION_WRITES_INCOMPLETE
from ..errors import RangeRestrictionError, SimulationError
from ..flatten import (
    Contribution,
    FlattenedEquation,
    TermOrigin,
    _authoritative_contributions,
    _equation_from,
)
from ..prepared_system import PreparedSystem, resolve_driver_equations
from .names import state_blocks
from .nodes import ArrayProgram, Block, Node, ReadState, Sweep, signed


def select_terms(
    prepared: PreparedSystem, writes: Collection[str], terms: Collection[TermOrigin] | None
) -> PreparedSystem:
    """``prepared`` with the derivatives of ``writes`` only, each the sum of its
    terms with an origin in ``terms``, in their order. ``None`` keeps every term."""
    kept = []
    for eq in prepared.source_equations:
        targets = _derivative_targets(eq.lhs)
        if not targets:
            kept.append(eq)
            continue
        found = _contributions(eq, targets, terms)
        if targets <= set(writes):
            kept.append(_equation_from(eq, found or [Contribution(0, [])]))
        elif found:
            name = min(targets - set(writes))
            origins = ", ".join(_shown(o) for c in found for o in c.origins)
            raise RangeRestrictionError(
                RANGE_SELECTION_WRITES_INCOMPLETE,
                f"the selection keeps a term of the derivative of '{name}', from {origins}, and "
                f"`writes` leaves '{name}' out",
                variable=name,
            )
    resolved = resolve_driver_equations(kept, prepared.var_axes, prepared.flat)
    return replace(prepared, source_equations=kept, driver_equations=resolved)


def _contributions(
    eq: FlattenedEquation, targets: set[str], terms: Collection[TermOrigin] | None
) -> list[Contribution]:
    """The terms of ``eq`` that a selection keeps."""
    held = _authoritative_contributions(eq)
    if terms is None:
        return held
    kept = [c for c in held if any(origin in terms for origin in c.origins)]
    if kept and len(held) < len(eq.contributions):
        raise SimulationError(
            f"the right-hand side of '{min(targets)}' was changed after the system was "
            "flattened, so its terms cannot be told apart"
        )
    return kept


def _shown(origin: TermOrigin) -> str:
    if origin.component is not None:
        return f"component '{origin.component}'"
    return f"coupling {origin.coupling}"


def split_states(
    program: ArrayProgram, prepared: PreparedSystem, writes: Collection[str]
) -> ArrayProgram:
    """``program`` with ``u`` cut down to the states ``writes``, and with the
    others that it reads in ``aux``."""
    read: set[str] = set()

    def moved(node: Node) -> Node:
        if isinstance(node, Sweep):
            return replace(node, body=split(node.body))
        if isinstance(node, ReadState) and node.source == "u" and node.name not in writes:
            read.add(node.name)
            return ReadState("aux", node.name)
        return node

    def split(block: Block) -> Block:
        return replace(block, nodes=tuple(moved(node) for node in block.nodes))

    body = split(program.body)
    functions = tuple(split(function) for function in program.functions)
    state, aux = (
        state_blocks([n for n in prepared.state_names if n in names], prepared.shapes, "public")
        for names in (writes, read)
    )
    inputs = replace(program.inputs, state=state, aux=aux)
    return signed(replace(program, body=body, functions=functions, inputs=inputs))
