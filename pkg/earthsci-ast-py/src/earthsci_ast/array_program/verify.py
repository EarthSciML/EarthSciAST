"""Checks that a finished program is well formed. A failure is a defect in this
package, so it raises :class:`~.nodes.ProgramError`."""

from __future__ import annotations

from collections.abc import Sequence

from .nodes import (
    ArrayProgram,
    Block,
    Box,
    MAX_CHECK_DETAILS,
    Cadence,
    Check,
    Constant,
    ProgramError,
    ReadForcing,
    ReadParameter,
    ReadState,
    Shape,
    Sweep,
    ValueId,
    ValueType,
    operands,
)
from .result_types import result_type
from .targets import LaneTarget, WholeDomain


def verify(program: ArrayProgram) -> None:
    """Check the ids, types and captures of every block, and the outputs and
    checks."""
    for function in program.functions:
        _verify_block(program, function)
    body = program.body
    _require(not body.parameters, "the program's block has parameters")
    _verify_block(program, body)
    count = len(body.nodes)
    for output in program.outputs:
        _require(0 <= output.value < count, f"no value for {output}")
        extents = box_shape(output.box)
        _require(body.type_of(output.value).shape == extents, f"{output} does not fill its box")
    for check in program.checks:
        _require(
            all(0 <= v < count for v in (check.tripped, *check.details)), f"no value for {check}"
        )
        _verify_check(program, check)


def _verify_check(program: ArrayProgram, check: Check) -> None:
    tripped = program.body.type_of(check.tripped)
    _require(tripped.element_type == "bool", f"{check} is not a bool")
    _require(len(check.details) <= MAX_CHECK_DETAILS, f"{check} shows too many values")
    details = [program.body.type_of(v) for v in check.details]
    _require(
        all(d.element_type == "int64" and d.shape in ((), tripped.shape) for d in details),
        f"{check} shows a value that is not an int64 per element",
    )
    if isinstance(program.target, LaneTarget):
        lanes = (program.target.capacity,)
        _require(tripped.shape[:1] in ((), lanes), f"{check} has no lane axis")


def box_shape(box: Box) -> Shape:
    return tuple(stop - start for start, stop in box)


def _require(condition: bool, problem: str) -> None:
    if not condition:
        raise ProgramError(problem)


def _verify_block(program: ArrayProgram, block: Block) -> None:
    offset = len(block.parameters)
    _require(len(block.types) == len(block.nodes), "a block needs one type per node")
    _require(len(block.captures) <= offset, "a block has more captures than parameters")
    types: list[ValueType] = list(block.parameters)

    def type_of(value: ValueId) -> ValueType:
        return types[value]

    for node, declared in zip(block.nodes, block.types):
        _require(
            all(0 <= v < len(types) for v in operands(node)),
            f"a node reads a value that is not defined before it: {node}",
        )
        _verify_input(program, node, declared)
        found = result_type(node, type_of, program.functions, declared)
        # A loop's parameters may change on every pass, whatever they start from,
        # so only the type is compared inside one.
        _require(found == declared, f"{node} has type {found}, not {declared}")
        if isinstance(node, Sweep):
            _verify_block(program, node.body)
        types.append(declared)
    _require(all(0 <= r < len(types) for r in block.results), "a block returns no such value")


def _verify_input(program: ArrayProgram, node: object, declared: ValueType) -> None:
    """Check a node that reads the program's constants or inputs against them."""
    inputs = program.inputs
    if isinstance(node, Constant):
        _require(0 <= node.index < len(program.constants), f"no such constant: {node}")
        array = program.constants[node.index].array
        _require(
            declared == ValueType(array.shape, str(array.dtype), Cadence.CONSTANT),  # type: ignore[arg-type]
            f"{node} has another type than its array",
        )
    elif isinstance(node, ReadParameter):
        _require(0 <= node.slot < len(inputs.parameters), f"no such parameter: {node}")
        _require(declared.shape == (), f"wrong shape for {node}")
    elif isinstance(node, ReadForcing):
        _require(0 <= node.slot < len(inputs.forcing), f"no such forcing slot: {node}")
        _require(declared.shape == inputs.forcing[node.slot].shape, f"wrong shape for {node}")
    elif isinstance(node, ReadState):
        blocks: Sequence = {"u": inputs.state, "aux": inputs.aux, "z": inputs.unknowns}[node.source]
        shapes = [block.shape for block in blocks if block.name == node.name]
        _require(len(shapes) == 1, f"no such state block: {node}")
        # A tile's or lane's block has storage extents, which its target knows.
        if isinstance(program.target, WholeDomain):
            _require(declared.shape == shapes[0], f"wrong shape for {node}")
