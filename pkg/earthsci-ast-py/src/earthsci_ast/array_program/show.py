"""A readable text form of an array program, for tests and debugging."""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import fields

from .nodes import (
    Affine,
    ArrayProgram,
    AxisPosition,
    Block,
    Constant,
    Node,
    ReadParameter,
    ReadState,
    Sweep,
    ValueType,
)

#: A constant with more elements than this shows its shape and digest only.
_SHOWN_ELEMENTS = 6


def show(program: ArrayProgram) -> str:
    """One line per node, then the outputs and the checks."""
    lines = [f"target {program.target}"]
    for k, function in enumerate(program.functions):
        lines += [f"function {k}", *_block_lines(program, function, "  ")]
    lines += _block_lines(program, program.body, "")
    for output in program.outputs:
        lines.append(f"{output.kind} {output.name}{_box(output.box)} = %{output.value}")
    for check in program.checks:
        lines.append(f"check {check.code} %{check.tripped} in {check.rule}")
    return "\n".join(lines)


def _box(box: tuple[tuple[int, int], ...]) -> str:
    return f"[{', '.join(f'{start}:{stop}' for start, stop in box)}]" if box else ""


def _type(type: ValueType) -> str:
    shape = f"[{', '.join(map(str, type.shape))}]" if type.shape else ""
    return f"{type.element_type}{shape} {type.cadence.name.lower()}"


def _affine(form: Affine) -> str:
    parts = [str(form.constant)] if form.constant or not form.terms else []
    for term, coefficient in form.terms:
        name = f"axis{term.axis}" if isinstance(term, AxisPosition) else f"%{term.value}"
        parts.append(name if coefficient == 1 else f"{coefficient}*{name}")
    return " + ".join(parts)


def _field(kind: str, value: object) -> str:
    if kind == "Operand":
        return f"%{value}"
    if kind == "Operands":
        return f"({', '.join(f'%{v}' for v in value)})"  # type: ignore[attr-defined]
    if kind == "IndexForm":
        return _affine(value)  # type: ignore[arg-type]
    if kind == "IndexForms":
        return f"[{', '.join(map(_affine, value))}]"  # type: ignore[call-overload]
    if kind == "Pieces":
        return " ".join(f"{_box(box)}<-%{v}" for box, v in value)  # type: ignore[attr-defined]
    return str(value)


def _node(program: ArrayProgram, node: Node) -> str:
    if isinstance(node, Constant):
        held = program.constants[node.index]
        if held.array.size <= _SHOWN_ELEMENTS:
            return f"Constant {held.array.tolist()}"
        return f"Constant {held.array.shape} {held.digest[:8]}"
    if isinstance(node, ReadParameter):
        return f"ReadParameter {program.inputs.parameters[node.slot].name}"
    if isinstance(node, ReadState):
        return f"ReadState {node.source}.{node.name}"
    shown = [
        f"{spec.name}={_field(str(spec.type), getattr(node, spec.name))}"
        for spec in fields(node)
        if spec.type != "Block"
    ]
    return f"{type(node).__name__} {' '.join(shown)}".rstrip()


def _block_lines(program: ArrayProgram, block: Block, indent: str) -> Iterator[str]:
    own = len(block.own_parameters)
    for k, parameter in enumerate(block.parameters):
        source = f" = outer %{block.captures[k - own]}" if k >= own else ""
        yield f"{indent}%{k}: {_type(parameter)}{source}"
    for k, (node, node_type) in enumerate(zip(block.nodes, block.types), len(block.parameters)):
        yield f"{indent}%{k}: {_type(node_type)} = {_node(program, node)}"
        if isinstance(node, Sweep):
            yield from _block_lines(program, node.body, indent + "  ")
    if indent:
        yield f"{indent}return {', '.join(f'%{r}' for r in block.results)}"
