"""Evaluates expressions over build-time data while a program is being built."""

from __future__ import annotations

from collections.abc import Callable
from typing import TYPE_CHECKING

import numpy as np

from ..esm_types import Expr
from .nodes import ArrayProgram
from .scope import Scope

if TYPE_CHECKING:
    from .expressions import Lowering

#: Runs a program that reads no input and returns its outputs in order. The
#: caller of a lowering supplies it, so this package runs nothing itself.
ConstantEvaluator = Callable[[ArrayProgram], list[np.ndarray]]


def evaluate_constant(lowering: Lowering, e: Expr, scope: Scope) -> np.ndarray:
    """The value of ``e`` over the scope's box, through an array program of its
    own, so that it has the bits the main program would give it."""
    lowering.refuse("an expression whose value is needed at build cannot be evaluated")
