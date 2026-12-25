"""Lowers the equations that set the state at the start of a run."""

from __future__ import annotations

from typing import TYPE_CHECKING

from ..compiler import CompilerRefusedRuleError
from .constants import ConstantEvaluator
from .expressions import COMPILER
from .nodes import ArrayProgram

if TYPE_CHECKING:
    from ..prepared_system import PreparedSystem


def lower_initial_state(
    prepared: PreparedSystem, evaluate: ConstantEvaluator
) -> ArrayProgram | None:
    """The program of the state at the start of the run from the parameters, the
    time and the forcing there, in the Problem's layout; ``None`` when the
    declared defaults and the caller's values are the whole answer."""
    targets = [name for name, _ in (*prepared.field_ics, *prepared.scalar_ics)]
    if targets:
        raise CompilerRefusedRuleError(
            COMPILER, f"ic({targets[0]})", "an initial-condition equation cannot be lowered"
        )
    if prepared.init_plan is not None:
        raise CompilerRefusedRuleError(
            COMPILER, "the initialization equations", "they cannot be lowered"
        )
    return None
