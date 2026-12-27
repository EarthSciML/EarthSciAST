"""Runs a Problem with an integrator other than SciPy: ``solve(prob, backend=...)``."""

from __future__ import annotations

import importlib
from collections.abc import Sequence
from typing import TYPE_CHECKING, Any, Protocol

from .compiler import CompilerUnavailableError
from .errors import SimulationError

if TYPE_CHECKING:
    from .problem import EsmProblem
    from .simulation_common import Solution

#: The function a package named as a backend provides.
HOOK = "solve_problem"


class SolveBackend(Protocol):
    """An integrator that :func:`earthsci_ast.solve` hands a run to."""

    def __call__(
        self,
        prob: EsmProblem,
        *,
        alg: str | None,
        abstol: float,
        reltol: float,
        saveat: Sequence[float] | None,
        maxiters: int | None,
    ) -> Solution:
        """Integrate ``prob`` over ``prob.tspan`` from ``prob.build.y0``.

        The tolerances are resolved. ``alg`` is ``None`` when the caller named no
        algorithm. ``saveat`` holds the output times in ascending order, or is
        ``None`` for the backend's own choice. The Solution has the rows ``solve``
        gives, which ``prob.build.elem_names`` and
        ``prob.build.observed_trajectory`` name.
        """


class BackendUnavailableError(CompilerUnavailableError):
    """``compiler_unavailable`` for a backend that cannot take a run."""

    def __init__(self, backend: Any, reason: str) -> None:
        self.value = backend if isinstance(backend, str) else getattr(backend, "__name__", "")
        self.reason = reason
        SimulationError.__init__(self, f"{self.code}: solve(backend=...) {reason}")


def resolve_backend(backend: SolveBackend | str, compiler: str) -> SolveBackend:
    """The function ``backend`` names, for a Problem built with ``compiler``."""
    if compiler != "jax":
        raise BackendUnavailableError(
            backend,
            f"needs a Problem built with compiler='jax', and this one was built with {compiler!r}",
        )
    if callable(backend):
        return backend
    if not isinstance(backend, str):
        raise TypeError(
            f"solve: backend must be a function or the name of a package, not {backend!r}"
        )
    try:
        package = importlib.import_module(backend)
    except ModuleNotFoundError as error:
        if error.name != backend.partition(".")[0]:
            raise
        raise BackendUnavailableError(
            backend, f"needs the package '{backend}', which is not installed"
        ) from error
    hook = getattr(package, HOOK, None)
    if hook is None:
        raise BackendUnavailableError(
            backend, f"needs a version of the package '{backend}' that provides '{HOOK}'"
        )
    return hook
