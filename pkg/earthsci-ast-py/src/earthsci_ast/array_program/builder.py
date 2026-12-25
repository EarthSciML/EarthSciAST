"""Builds an array program one node at a time.

Adding a node that is already in scope returns the value that exists, so an
expression that occurs twice is computed once. Only identical operations on
identical operands are merged: ``a + b`` and ``b + a`` stay two nodes.

While a program is being built, ids are unique across all of its blocks. A
block is renumbered from zero, without the nodes nothing reads, when it is
closed.
"""

from __future__ import annotations

import hashlib
from collections.abc import Iterator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, field, replace
from typing import TYPE_CHECKING, Any

from .nodes import (
    Affine,
    ArrayProgram,
    Binary,
    Block,
    Broadcast,
    Cadence,
    Check,
    Compare,
    Constant,
    ConstantArray,
    Convert,
    ElementType,
    InputSignature,
    Node,
    Output,
    PositionValue,
    ProgramError,
    Reshape,
    Select,
    Shape,
    Sweep,
    Unary,
    ValueId,
    ValueType,
    map_operands,
    operands,
)
from .result_types import BOOLEAN_OPS, FLOAT_TYPES, result_type

if TYPE_CHECKING:
    from .targets import Target


@dataclass
class _Tables:
    """What all blocks of one program share."""

    types: list[ValueType] = field(default_factory=list)
    constants: list[ConstantArray] = field(default_factory=list)
    constant_index: dict[ConstantArray, int] = field(default_factory=dict)
    functions: list[Block] = field(default_factory=list)

    def new_value(self, type: ValueType) -> ValueId:
        self.types.append(type)
        return len(self.types) - 1


class Builder:
    """Collects the nodes of one block. A new builder is a program's outermost
    block; :meth:`subblock` makes the ones inside it."""

    def __init__(self, parent: Builder | None = None, own: Sequence[ValueType] = ()) -> None:
        self._parent = parent
        self._tables: _Tables = _Tables() if parent is None else parent._tables
        self._nodes: dict[ValueId, Node] = {}
        self._ids: dict[Node, ValueId] = {}
        #: The values of the block's own parameters.
        self.own: tuple[ValueId, ...] = tuple(self._tables.new_value(t) for t in own)
        #: The checks made in this block. A loop's lowering must carry those of
        #: its body out of the loop and clear them before it closes the body.
        self.checks: list[Check] = []

    # -- nodes --------------------------------------------------------------- #

    def type_of(self, value: ValueId) -> ValueType:
        return self._tables.types[value]

    def shape_of(self, value: ValueId) -> Shape:
        return self.type_of(value).shape

    def _find(self, node: Node) -> ValueId | None:
        found = self._ids.get(node)
        # A constant is repeated in the block that reads it rather than captured,
        # so that an emitter sees it there.
        if found is None and self._parent is not None and not isinstance(node, Constant):
            return self._parent._find(node)
        return found

    def add(self, node: Node, type: ValueType | None = None) -> ValueId:
        """The value of ``node``, added unless an equal node is in scope.

        ``type`` is needed only for a node that does not determine its own
        (:func:`~.result_types.result_type`). Its cadence is ignored: the
        builder computes it.
        """
        found = self._find(node)
        if found is not None:
            return found
        computed = result_type(node, self.type_of, self._tables.functions, type)
        value = self._tables.new_value(computed)
        self._nodes[value] = node
        self._ids[node] = value
        return value

    def constant(self, array: Any, element_type: ElementType = "float64") -> ValueId:
        """A build-time array or number."""
        held = ConstantArray.of(array, element_type)
        index = self._tables.constant_index.setdefault(held, len(self._tables.constants))
        if index == len(self._tables.constants):
            self._tables.constants.append(held)
        return self.add(Constant(index), ValueType(held.array.shape, element_type))

    def check(
        self, code: str, rule: str, tripped: ValueId, details: Sequence[ValueId], template: str
    ) -> None:
        """Require ``tripped``, a bool array, to hold nowhere."""
        check = Check(code, rule, tripped, tuple(details), template)
        if check not in self.checks:
            self.checks.append(check)

    # -- helpers that convert their operands and compute the result type ------ #

    def convert(self, x: ValueId, element_type: ElementType) -> ValueId:
        if self.type_of(x).element_type == element_type:
            return x
        return self.add(Convert(x, element_type))

    def _float_type(self, *values: ValueId) -> ElementType:
        """binary32 when every float operand is, else binary64."""
        found = {self.type_of(v).element_type for v in values} & set(FLOAT_TYPES)
        return "float32" if found == {"float32"} else "float64"

    def unary(self, op: str, x: ValueId) -> ValueId:
        return self.add(Unary(op, self.convert(x, "bool" if op == "not" else self._float_type(x))))

    def binary(
        self, op: str, x: ValueId, y: ValueId, element_type: ElementType | None = None
    ) -> ValueId:
        """``x op y`` in ``element_type``: by default bool for ``and`` and ``or``,
        and otherwise a float. Integer arithmetic must be asked for."""
        if element_type is None:
            element_type = "bool" if op in BOOLEAN_OPS else self._float_type(x, y)
        return self.add(Binary(op, self.convert(x, element_type), self.convert(y, element_type)))

    def compare(self, op: str, x: ValueId, y: ValueId) -> ValueId:
        element_type = self._float_type(x, y)
        return self.add(Compare(op, self.convert(x, element_type), self.convert(y, element_type)))

    def select(self, condition: ValueId, on_true: ValueId, on_false: ValueId) -> ValueId:
        element_type = self.type_of(on_true).element_type
        if self.type_of(on_false).element_type != element_type:
            element_type = self._float_type(on_true, on_false)
        return self.add(
            Select(
                self.convert(condition, "bool"),
                self.convert(on_true, element_type),
                self.convert(on_false, element_type),
            )
        )

    def broadcast(self, x: ValueId, shape: Shape, axes: Sequence[int] = ()) -> ValueId:
        if self.shape_of(x) == shape:
            return x
        return self.add(Broadcast(x, shape, tuple(axes)))

    def reshape(self, x: ValueId, shape: Shape) -> ValueId:
        return x if self.shape_of(x) == shape else self.add(Reshape(x, shape))

    def position(
        self, form: Affine, shape: Shape, element_type: ElementType = "float64"
    ) -> ValueId:
        """The value of an index form over a box."""
        return self.convert(self.add(PositionValue(form, shape)), element_type)

    # -- blocks -------------------------------------------------------------- #

    @contextmanager
    def subblock(self, own: Sequence[ValueType]) -> Iterator[Builder]:
        """A builder for a loop body with its own parameters ``own``, whose values
        are ``body.own``. The body may read any value in scope here. Take the
        block with :meth:`close` before leaving."""
        yield Builder(self, [replace(t, cadence=Cadence.CONTINUOUS) for t in own])

    def close(self, results: Sequence[ValueId]) -> Block:
        """This block with ``results``, renumbered and without unread nodes. Its
        captures are values of the enclosing block."""
        if self.checks and self._parent is not None:
            raise ProgramError("the checks of a loop body were not carried out of the loop")
        block, _ = self._close(results)
        return block

    def _close(self, results: Sequence[ValueId]) -> tuple[Block, dict[ValueId, ValueId]]:
        live = set(results)
        for value in reversed(self._nodes):
            if value in live:
                live.update(operands(self._nodes[value]))
        nodes = [value for value in self._nodes if value in live]
        captures = sorted(live - set(self._nodes) - set(self.own))
        order = [*self.own, *captures, *nodes]
        number = {value: k for k, value in enumerate(order)}
        block = Block(
            parameters=tuple(self.type_of(v) for v in (*self.own, *captures)),
            captures=tuple(captures),
            nodes=tuple(map_operands(self._nodes[v], number.__getitem__) for v in nodes),
            types=tuple(self.type_of(v) for v in nodes),
            results=tuple(number[v] for v in results),
        )
        return block, number

    def finish(
        self,
        target: Target,
        inputs: InputSignature,
        outputs: Sequence[Output],
        rules: Sequence[str] = (),
    ) -> ArrayProgram:
        """The program with ``outputs`` and the checks made here."""
        if self._parent is not None:
            raise ProgramError("only the outermost block makes a program")
        wanted = [output.value for output in outputs]
        for check in self.checks:
            wanted += [check.tripped, *check.details]
        body, number = self._close(wanted)
        if body.captures:
            raise ProgramError("the program reads a value of a block that is not open")
        used: dict[int, int] = {}
        functions = tuple(_renumber_constants(f, used) for f in self._tables.functions)
        body = _renumber_constants(body, used)
        program = ArrayProgram(
            target=target,
            inputs=inputs,
            constants=tuple(self._tables.constants[index] for index in used),
            functions=functions,
            body=body,
            outputs=tuple(replace(o, value=number[o.value]) for o in outputs),
            checks=tuple(
                replace(c, tripped=number[c.tripped], details=tuple(number[d] for d in c.details))
                for c in self.checks
            ),
            rules=tuple(rules),
            signature="",
        )
        # Every part is a frozen dataclass of plain values, and a constant array
        # shows as its content digest, so equal programs have equal text.
        return replace(program, signature=hashlib.sha256(repr(program).encode()).hexdigest())


def _renumber_constants(block: Block, used: dict[int, int]) -> Block:
    """``block`` with its constants numbered in order of first use."""

    def renumber(node: Node) -> Node:
        if isinstance(node, Constant):
            return Constant(used.setdefault(node.index, len(used)))
        if isinstance(node, Sweep):
            return replace(node, body=_renumber_constants(node.body, used))
        return node

    return replace(block, nodes=tuple(renumber(node) for node in block.nodes))
