"""What each name of a prepared system stands for, which observeds a program
needs, and where the inputs sit."""

from __future__ import annotations

from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from math import prod
from types import MappingProxyType
from typing import TYPE_CHECKING, Literal

from ..expr_walk import iter_free_names
from ..recurrence import mentions
from .nodes import ArrayProgram, ElementType, ForcingSlot, ParameterSlot, Shape, StateBlock

if TYPE_CHECKING:
    from ..esm_types import Expr
    from ..prepared_system import PreparedSystem

NameKind = Literal[
    "time",
    "array",
    "forcing",
    "array_parameter",
    "state",
    "parameter",
    "observed",
    "recurrence",
]


@dataclass(frozen=True)
class NameEntry:
    """What a name stands for.

    ``time`` is the independent variable, ``array`` an input fixed at build,
    ``forcing`` an input replaced during a run, ``array_parameter`` an input that is
    fixed for a run and may be another in the next one, ``parameter`` a scalar entry
    of the parameter vector, and ``recurrence`` an observed that reads itself, a
    stacked group included.
    """

    kind: NameKind
    #: The flattened name, where the document may have used an alias.
    name: str
    #: The parameter or forcing slot.
    slot: int = -1


@dataclass(frozen=True)
class NameTable:
    entries: Mapping[str, NameEntry]
    parameters: tuple[ParameterSlot, ...]
    forcing: tuple[ForcingSlot, ...]
    #: Observed definitions by name.
    definitions: Mapping[str, Expr]

    def resolve(self, name: str) -> NameEntry | None:
        return self.entries.get(name)


def as_element_type(declared: str | None) -> ElementType:
    """The type that holds a value of the precision ``declared``."""
    return "float32" if declared == "Float32" else "float64"


def element_type_of(prepared: PreparedSystem, name: str) -> ElementType:
    """The type that holds the values of the variable ``name``."""
    if not prepared.element_types:
        return "float64"
    declared = prepared.element_types.get(name)
    if declared is None:  # Data may be bound under the last part of a name.
        declared = prepared.element_types.get(_owner(name, prepared.flat.parameters) or "")
    return as_element_type(declared)


def _owner(alias: str, names: Iterable[str]) -> str | None:
    """The one of ``names`` whose last part is ``alias``, if there is just one."""
    owners = [name for name in names if name.rsplit(".", 1)[-1] == alias]
    return owners[0] if len(owners) == 1 else None


def classify_names(prepared: PreparedSystem) -> NameTable:
    """Decide what each name stands for. An input array wins over a state, a
    state over a parameter, and a parameter over an observed."""
    flat = prepared.flat
    definitions = dict(prepared.ordered_observed)
    entries: dict[str, NameEntry] = {}
    for name, definition in definitions.items():
        entries[name] = NameEntry("recurrence" if mentions(definition, name) else "observed", name)

    # The slots are the scalar parameters no input feeds, in byte order.
    names = sorted(n for n in prepared.param_values if n in flat.parameters)
    names = [n for n in names if n not in prepared.input_arrays]
    for slot, name in enumerate(names):
        entries[name] = NameEntry("parameter", name, slot)
    for alias in prepared.param_values:
        owner = None if alias in flat.parameters else _owner(alias, names)
        if owner is not None:
            entries[alias] = entries[owner]

    for name in prepared.state_names:
        entries[name] = NameEntry("state", name)

    # A name that data feeds is a forcing even if a caller may replace it too.
    kinds: dict[str, NameKind] = {
        **dict.fromkeys(prepared.array_parameters, "array_parameter"),
        **dict.fromkeys(prepared.refreshable_inputs, "forcing"),
    }
    replaced = sorted(kinds.keys() & prepared.input_arrays.keys())
    for name in prepared.input_arrays:
        entries[name] = NameEntry("array", name)
    for slot, name in enumerate(replaced):
        entries[name] = NameEntry(kinds[name], name, slot)
    for alias in prepared.input_arrays:
        owner = None if alias in flat.parameters else _owner(alias, flat.parameters)
        if owner in prepared.array_parameters and entries[alias].kind == "array":
            entries[alias] = entries[owner]
    entries["t"] = NameEntry("time", "t")
    return NameTable(
        entries=entries,
        parameters=tuple(
            ParameterSlot(n, _number(flat.parameters[n].default), element_type_of(prepared, n))
            for n in names
        ),
        forcing=tuple(
            ForcingSlot(
                n,
                kinds[n],
                tuple(prepared.input_arrays[n].shape),
                element_type_of(prepared, n),
                exact=not prepared.narrow_keys.isdisjoint((n, _owner(n, flat.parameters))),
            )
            for n in replaced
        ),
        definitions=definitions,
    )


def _number(default: object) -> float | None:
    if isinstance(default, (int, float)) and not isinstance(default, bool):
        return float(default)
    return None


def order_live_observeds(
    prepared: PreparedSystem, names: NameTable, roots: Iterable[Expr]
) -> tuple[list[str], dict[str, str]]:
    """The observeds the expressions ``roots`` need, in dependency order, and
    why each of the others that cannot be computed cannot be.

    An observed that reads a name nothing defines is left out here only if no
    root needs it: lowering a root that does refuses the document.
    """
    reads: dict[str, set[str]] = {}
    unresolved: dict[str, str] = {}
    for name, definition in prepared.ordered_observed:
        reads[name] = set(iter_free_names(definition, seen=set())) - {name}
        for read in sorted(reads[name]):
            if names.resolve(read) is None:
                unresolved[name] = f"it reads '{read}', which nothing defines"
            elif read in unresolved:
                unresolved[name] = f"it reads '{read}', which cannot be computed"
            else:
                continue
            break
    live: set[str] = set()
    pending = [n for root in roots for n in iter_free_names(root, seen=set())]
    while pending:
        name = pending.pop()
        if name in reads and name not in live:
            live.add(name)
            pending.extend(reads[name])
    ordered = [name for name, _ in prepared.ordered_observed if name in live]
    return ordered, {n: why for n, why in unresolved.items() if n not in live}


def row_major_strides(shape: Shape) -> tuple[int, ...]:
    return tuple(prod(shape[axis + 1 :]) for axis in range(len(shape)))


def column_major_strides(shape: Shape) -> tuple[int, ...]:
    return tuple(prod(shape[:axis]) for axis in range(len(shape)))


#: ``"problem"`` is the layout of a Problem's state vector: declaration order,
#: row-major. ``"public"`` is the layout of a public right-hand-side program:
#: scalars by name, then arrays by name, column-major.
StateLayout = Literal["problem", "public"]


def state_blocks(
    names: Sequence[str],
    shapes: Mapping[str, Shape],
    layout: StateLayout,
    types: Mapping[str, ElementType] = MappingProxyType({}),
) -> tuple[StateBlock, ...]:
    """Where each of ``names`` sits in a flat state vector. One without an entry in
    ``types`` is binary64."""
    if layout == "public":
        names = sorted(names, key=lambda name: (bool(shapes.get(name)), name))
        return _blocks(names, shapes, column_major_strides, types)
    return _blocks(names, shapes, row_major_strides, types)


def blocks_of(
    prepared: PreparedSystem, names: Sequence[str], layout: StateLayout
) -> tuple[StateBlock, ...]:
    """:func:`state_blocks` for states of ``prepared``."""
    types = {name: element_type_of(prepared, name) for name in names}
    return state_blocks(names, prepared.shapes, layout, types)


def output_blocks(program: ArrayProgram) -> tuple[StateBlock, ...]:
    """Where each output of ``program`` sits in one vector that holds them in
    order, each whole and column-major."""
    shapes = {o.name: tuple(stop - start for start, stop in o.box) for o in program.outputs}
    types = {o.name: program.body.type_of(o.value).element_type for o in program.outputs}
    return _blocks(list(shapes), shapes, column_major_strides, types)


def _blocks(
    names: Sequence[str],
    shapes: Mapping[str, Shape],
    strides: Callable[[Shape], tuple[int, ...]],
    types: Mapping[str, ElementType],
) -> tuple[StateBlock, ...]:
    """Blocks one after another, in the order of ``names``."""
    blocks = []
    offset = 0
    for name in names:
        shape = shapes.get(name, ())
        element_type = types.get(name, "float64")
        blocks.append(StateBlock(name, shape, offset, strides(shape), element_type))
        offset += prod(shape)
    return tuple(blocks)
