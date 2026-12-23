"""Named, switchable optimization passes (esm-libraries-spec §2.5.14).

A pass is a transformation a build applies on the way from a document to a
program. A DOCUMENT pass rewrites the document's expression trees before any
compiler sees them; its name, place in the order and default are specified, and
every binding applies the same set. A BACKEND pass changes how one backend
executes a program and never what it computes; it belongs to the backends that
implement it.

This binding implements the document passes and no backend pass:
:func:`optimization_passes` lists them, ``esm_problem(passes=...)`` switches
them, and ``prob.compiler_report.passes`` says which ran.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class PassInfo:
    """One optimization pass.

    ``level`` is ``"document"`` or ``"backend"``; ``backends`` the backends a
    backend pass exists for (empty for a document pass, which every compiler
    consumes); ``may_change`` is ``"nothing"``, ``"last_bits"`` (a document
    pass only) or ``"nan_payload"`` (a NaN may change sign and payload, and
    every other value keeps its bits).
    """

    name: str
    level: str
    backends: tuple[str, ...]
    default_on: bool
    may_change: str
    summary: str


@dataclass(frozen=True)
class PassRecord:
    """What one pass did in one build: whether it ran and how often it fired
    (for ``projection_pushdown``, 1 when the desugar matched; for
    ``power_lowering``, the powers rewritten; for ``simplification``, the rule
    applications). ``backend`` is
    the backend a backend pass ran for, ``None`` for a document pass."""

    name: str
    level: str
    backend: str | None
    ran: bool
    fired: int


_PASSES: tuple[PassInfo, ...] = (
    PassInfo(
        "projection_pushdown",
        "document",
        (),
        False,
        "nothing",
        "the projection-pushdown desugar of a binning `faq` over loaded records "
        "(CONFORMANCE_SPEC §5.5.7); `pushdown_rewrite` is the same switch",
    ),
    PassInfo(
        "power_lowering",
        "document",
        (),
        True,
        "last_bits",
        "a power whose exponent is a literal multiple of one half between -4 and 4 "
        "becomes multiplications, a division and a square root (esm-libraries-spec "
        '§2.5.14, "Power lowering")',
    ),
    PassInfo(
        "simplification",
        "document",
        (),
        True,
        "nan_payload",
        "exact algebraic rewrites: double negation, signs, identities with one and zero, "
        "exact literal folds, and an `ifelse` whose condition is known or repeated "
        '(esm-libraries-spec §2.5.14, "Simplification")',
    ),
)


def optimization_passes() -> tuple[PassInfo, ...]:
    """The optimization passes of this binding, in the order a build runs them."""
    return _PASSES


def _switch_error(msg: str) -> ValueError:
    return ValueError(f"esm_problem: passes: {msg}")


def pass_switches(passes: Any) -> dict[str, bool]:
    """Check optimization-pass switches without building anything.

    Returns ``passes`` as ``esm_problem(..., passes=...)`` takes it: a
    validated ``{name: on}`` map. Accepts ``None``, a mapping of booleans, or
    the text form ``"name=off,other=on"`` (``on``/``off``, ``true``/``false``,
    ``1``/``0``). An unknown name, or a switch that is not on or off, raises
    the ``ValueError`` ``esm_problem`` raises for the same switches; it is
    refused, never ignored.

    >>> pass_switches("projection_pushdown=on")
    {'projection_pushdown': True}
    """
    if passes is None:
        return {}
    items: list[tuple[str, Any]]
    if isinstance(passes, str):
        items = []
        for part in passes.split(","):
            part = part.strip()
            if not part:
                continue
            name, eq, value = part.partition("=")
            value = value.strip()
            if not eq or value not in ("on", "off", "true", "false", "1", "0"):
                raise _switch_error(f"`{part}` is not a pass switch; write `name=on` or `name=off`")
            items.append((name.strip(), value in ("on", "true", "1")))
    elif isinstance(passes, Mapping):
        items = list(passes.items())
    else:
        raise TypeError("passes: a mapping of name to bool, or the text `name=on,...`")
    known = {p.name for p in _PASSES}
    out: dict[str, bool] = {}
    for name, on in items:
        if name not in known:
            raise _switch_error(
                f"no optimization pass of this binding is named `{name}`; the passes are "
                + ", ".join(p.name for p in _PASSES)
            )
        if not isinstance(on, bool):
            raise _switch_error(f"the switch of pass `{name}` is {on!r}, not a bool")
        out[name] = on
    return out


def resolve_pushdown_switch(pushdown_rewrite: bool, switches: Mapping[str, bool]) -> bool:
    """``pushdown_rewrite`` and the ``projection_pushdown`` pass are one switch,
    on when either turns it on; the pass named off while ``pushdown_rewrite``
    asks for it is refused."""
    named = switches.get("projection_pushdown")
    if pushdown_rewrite and named is False:
        raise _switch_error(
            "`pushdown_rewrite=True` turns the projection_pushdown pass on and "
            "`passes` turns it off; they are one switch, so say it once"
        )
    return bool(pushdown_rewrite or named)


def document_pass_records(fired: Mapping[str, int]) -> tuple[PassRecord, ...]:
    """The document-pass records of one build; ``fired`` maps each document
    pass that ran to how often it fired."""
    return tuple(
        PassRecord(p.name, "document", None, p.name in fired, int(fired.get(p.name, 0)))
        for p in _PASSES
        if p.level == "document"
    )
