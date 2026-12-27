"""Checks that JAX is there and set up as the ``jax`` compiler needs it."""

from __future__ import annotations

import sys

from ..compiler import CompilerUnavailableError

#: The oldest JAX the emitted code is checked against, and the oldest Python that
#: JAX runs on. The ``jax`` extra in ``pyproject.toml`` states the same limits.
MINIMUM_JAX = (0, 12, 2)
MINIMUM_PYTHON = (3, 12)


def _dotted(version: tuple[int, ...]) -> str:
    return ".".join(map(str, version))


def require_jax() -> None:
    """Raise ``compiler_unavailable``, naming the remedy, unless this process can
    run the ``jax`` compiler. JAX's settings are never changed here."""
    if sys.version_info[:2] < MINIMUM_PYTHON:
        raise CompilerUnavailableError(
            "jax",
            f"it needs Python {_dotted(MINIMUM_PYTHON)} or newer, and this is Python "
            f"{_dotted(sys.version_info[:2])}",
        )
    needed = _dotted(MINIMUM_JAX)
    try:
        import jax
    except ImportError as exc:
        raise CompilerUnavailableError(
            "jax",
            f"JAX cannot be imported ({exc}). Install JAX {needed} or newer, for example "
            "with `pip install 'earthsci-ast[jax]'`",
        ) from exc
    if jax.__version_info__ < MINIMUM_JAX:
        raise CompilerUnavailableError(
            "jax", f"it needs JAX {needed} or newer, and this is JAX {jax.__version__}"
        )
    if not jax.config.jax_enable_x64:
        raise CompilerUnavailableError(
            "jax",
            "it needs JAX's 64-bit mode. Call `jax.config.update('jax_enable_x64', True)` "
            "before building the Problem, or set `JAX_ENABLE_X64=1`",
        )
