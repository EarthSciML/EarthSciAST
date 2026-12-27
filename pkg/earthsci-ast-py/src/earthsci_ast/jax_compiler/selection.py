"""Selects one operator of a right-hand side by the origin of its terms."""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import replace
from typing import TYPE_CHECKING, Literal

from ..array_program import LoweringOptions, WholeDomain, lower_system
from ..array_program.selection import select_terms, split_states
from ..array_program.verify import verify
from ..compiler import use_policy
from ..errors import SimulationError
from .programs import RhsProgram

if TYPE_CHECKING:
    from ..flatten import TermOrigin


def select(
    program: RhsProgram,
    *,
    writes: Literal["all"] | Sequence[str] = "all",
    terms: Literal["all"] | Sequence[TermOrigin] = "all",
) -> RhsProgram:
    """The program of the operator that writes the states ``writes``, by flattened
    name, and keeps the contributions whose origins are among ``terms``.

    Its ``u`` holds the written states and its ``aux`` the states that are read
    and not written. Both are in the order of the whole state: 0-d states by
    name, then arrays by name. Its parameters and forcing slots are those of
    ``program``, whether it reads them or not, so one ``p`` and one forcing set
    serve every operator of a system. A state outside ``writes`` with a kept
    contribution is ``range_selection_writes_incomplete``.

    A selection is a program that can be selected from: ``"all"`` is then what it
    writes and the terms it kept.
    """
    written = [block.name for block in program.state_layout]
    chosen = written if writes == "all" else _names(writes)
    unknown = sorted(set(chosen) - set(written))
    if unknown:
        raise SimulationError(
            f"`select`: {', '.join(map(repr, unknown))} in `writes` is no state this program "
            f"writes; it writes {', '.join(written) or 'none'}"
        )
    source = program.source
    kept = None if terms == "all" else list(terms)
    prepared = select_terms(source.prepared, chosen, kept)
    # What the lowering evaluates is set-up and not a rule that is compiled.
    with use_policy(None):
        whole = lower_system(
            prepared, WholeDomain(), LoweringOptions(layout="public"), source.compiled.constants
        )
    selected = split_states(whole, prepared, chosen)
    verify(selected)
    return RhsProgram(selected, replace(source, prepared=prepared))


def _names(writes: Sequence[str]) -> list[str]:
    if isinstance(writes, str):
        raise TypeError(f"`writes` is 'all' or a list of state names, not {writes!r}")
    return list(writes)
