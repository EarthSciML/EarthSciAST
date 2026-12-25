"""Integration of states that are declared in binary32 (esm-spec §11.3.2).

SciPy steps in binary64. Its methods are used as they are, and each binary32
state is rounded when a step is accepted, inside the solver, so that the next
step starts from the rounded value. The right-hand side rounds the stage values
it reads.
"""

from __future__ import annotations

from collections.abc import Sequence
from typing import Any

import numpy as np

from .precision import rounded


def storing_states(method: Any, narrow: np.ndarray | None) -> Any:
    """The SciPy method ``method``, a name or a class, which holds each accepted
    state where the mask ``narrow`` is set in binary32."""
    if narrow is None or not narrow.any():
        return method
    import scipy.integrate as integrate

    base = getattr(integrate, method) if isinstance(method, str) else method
    held = _held_by(base)

    class RoundedSteps(base):  # type: ignore[misc, valid-type]
        def step(self) -> str | None:
            message = super().step()
            if self.status != "failed":
                for name in held:
                    vector = _attribute(self, name)
                    vector[narrow] = rounded(vector[narrow])
            return message

    RoundedSteps.__name__ = RoundedSteps.__qualname__ = base.__name__
    return RoundedSteps


def _held_by(base: Any) -> Sequence[str]:
    """Where a solver of the class ``base`` holds the state it goes on from."""
    import scipy.integrate as integrate

    if issubclass(base, integrate.LSODA):
        return ("y", "history")
    if issubclass(base, integrate.BDF):
        return ("y", "D")
    return ("y",)


def _attribute(solver: Any, name: str) -> np.ndarray:
    """The state in one of the places :func:`_held_by` gives, to write to."""
    if name == "D":
        return solver.D[0]
    if name == "history":
        # The first column of ODEPACK's history array, after its 20 counters.
        return solver._lsoda_solver._integrator.rwork[20 : 20 + solver.n]
    solver.y = np.array(solver.y)
    return solver.y


def round_states(y: np.ndarray, narrow: np.ndarray | None) -> np.ndarray:
    """``y``, one row for each element of the state, with the rows ``narrow`` marks
    rounded to binary32: interpolation between steps is in binary64."""
    if narrow is None or not narrow.any() or not y.size:
        return y
    y = np.array(y)
    y[narrow] = rounded(y[narrow])
    return y
