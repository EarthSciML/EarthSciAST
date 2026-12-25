"""Lowers the array operators: ``index``, ``const``, ``makearray``,
``broadcast``, ``reshape``, ``transpose`` and ``concat``."""

from __future__ import annotations

from ..esm_types import ExprNode
from .expressions import Lowering, lowers
from .nodes import Affine, Gather, Outside
from .scope import Lowered, Scope, as_affine


@lowers("index")
def lower_index(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """A read of a variable at one subscript per axis, each an index form that
    stays inside the array."""
    name = e.args[0] if e.args else None
    if not isinstance(name, str):
        lowering.refuse("an index into a computed array cannot be lowered")
    if name in scope.symbols:
        lowering.refuse(f"'{name}' is an index symbol, not an array")
    source = lowering.variable(name)
    rank = len(lowering.builder.shape_of(source))
    if len(e.args) - 1 != rank:
        lowering.refuse(f"'{name}' has {rank} axes and is read at {len(e.args) - 1} subscripts")
    subscripts: list[Affine] = []
    outside: list[Outside] = []
    for axis, arg in enumerate(e.args[1:]):
        form = as_affine(lowering.expression(arg, scope).value)
        if form is None:
            lowering.refuse(f"a subscript of '{name}' is computed at run time")
        position, rule = lowering.target.locate(name, axis, form, scope)
        if rule != "inside":
            lowering.refuse(f"a read of '{name}' reaches outside axis {axis + 1}")
        subscripts.append(position)
        outside.append(rule)
    gather = Gather(source, tuple(subscripts), tuple(outside), scope.box)
    if not gather.is_slice:
        lowering.refuse(f"a read of '{name}' is not one contiguous block")
    return Lowered(lowering.builder.add(gather))


@lowers("const")
def lower_const(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """An inline number or nested array."""
    lowering.refuse("an inline constant cannot be lowered")


@lowers("makearray")
def lower_makearray(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """An array put together from regions, a later region over an earlier one."""
    lowering.refuse("'makearray' cannot be lowered")


@lowers("broadcast")
def lower_broadcast(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """An elementwise function of whole arrays."""
    lowering.refuse("'broadcast' cannot be lowered")


@lowers("reshape")
def lower_reshape(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """The same elements in column-major order."""
    lowering.refuse("'reshape' cannot be lowered")


@lowers("transpose")
def lower_transpose(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """A permutation of the axes, reversed by default."""
    lowering.refuse("'transpose' cannot be lowered")


@lowers("concat")
def lower_concat(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """Arrays joined along one axis."""
    lowering.refuse("'concat' cannot be lowered")
