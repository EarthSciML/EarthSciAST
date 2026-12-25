"""Lowers the array operators: ``index``, ``const``, ``makearray``,
``broadcast``, ``reshape``, ``transpose`` and ``concat``.

An expression under a scope with a box stands for one number per position of
the box, so an array may appear there only as something ``index`` reads. An
array that does not vary with the box is computed whole and gathered. For one
that does, :func:`read_element` lowers the element that is read, not the array.
"""

from __future__ import annotations

from collections.abc import Callable, Sequence
from dataclasses import replace
from functools import partial

import numpy as np

from ..esm_types import Expr, ExprNode
from ..index_ranges import is_empty_region, makearray_extents, region_value_axes
from .expressions import SCALAR_OPS, Lowering, Operand, apply_scalar, join_shapes, lowers
from .nodes import (
    Affine,
    Assemble,
    AxisPosition,
    Concatenate,
    ElementType,
    Gather,
    IntegerValue,
    Outside,
    OutsideRange,
    Shape,
    Transpose,
    ValueId,
)
from .scope import Lowered, Scope, affine_bounds, shift_affine

#: What messages call an array written inline.
_INLINE = "<inline const>"


def axis_form(axis: int, start: int = 1) -> Affine:
    """The index form that is ``start`` at the first position of a box axis."""
    return Affine.of(start, [(AxisPosition(axis), 1)])


# --------------------------------------------------------------------------- #
# Gathers
# --------------------------------------------------------------------------- #

#: Gives, for an axis and a one-based subscript, the position to read and what
#: it reads outside the axis.
Locate = Callable[[int, Affine, Scope], tuple[Affine, Outside]]


def _inside(position: Affine, extent: int, scope: Scope) -> bool:
    bounds = affine_bounds(position, scope.box)
    return bounds is not None and 0 <= bounds[0] and bounds[1] < extent


def _gather(
    lowering: Lowering,
    source: ValueId,
    forms: Sequence[Affine],
    scope: Scope,
    locate: Locate,
    name: str,
    code: str = "E_TREEWALK_CONSTARRAY_OOB",
) -> ValueId:
    """``source`` at one-based subscripts, over the scope's box. Where one number
    per position is not asked for, the axes after the last subscript stay."""
    builder = lowering.builder
    shape = builder.shape_of(source)
    trailing = shape[len(forms) :]
    if len(forms) > len(shape) or (trailing and scope.per_cell):
        lowering.refuse(f"'{name}' has {len(shape)} axes and is read at {len(forms)} subscripts")
    if trailing:
        scope = replace(scope, box=trailing)
        forms = [*forms, *(axis_form(axis) for axis in range(len(trailing)))]
    located = [locate(axis, form, scope) for axis, form in enumerate(forms)]
    for axis, (position, rule) in enumerate(located):
        if rule != "error":
            continue
        tripped = builder.add(OutsideRange((position,), (shape[axis],), scope.box))
        if scope.guard is not None:
            tripped = builder.binary("and", tripped, scope.guard)
        shown = name.replace("{", "{{").replace("}", "}}")
        builder.check(
            code,
            lowering.rule,
            tripped,
            [builder.position(shift_affine(position, 1), scope.box, "int64")],
            f"'{shown}' is read at index {{0}}, outside 1..{shape[axis]} of axis {axis + 1},",
        )
    positions, rules = zip(*located) if located else ((), ())
    return builder.add(Gather(source, tuple(positions), tuple(rules), scope.box))


def _located_in(lowering: Lowering, source: ValueId, outside: Outside) -> Locate:
    """The rule of an array that no name stands for."""
    shape = lowering.builder.shape_of(source)

    def locate(axis: int, form: Affine, scope: Scope) -> tuple[Affine, Outside]:
        position = shift_affine(form, -1)
        return position, "inside" if _inside(position, shape[axis], scope) else outside

    return locate


def read_variable(lowering: Lowering, name: str, forms: Sequence[Affine], scope: Scope) -> ValueId:
    """The variable ``name`` at one-based subscripts."""
    if name in scope.symbols:
        lowering.refuse(f"'{name}' is an index symbol, not an array")
    if scope.sweep is not None and scope.sweep.name == name:
        source, held, code = scope.sweep.carried, name, "E_TREEWALK_RECUR_UNAVAILABLE"
    else:
        source, code = lowering.variable(name), "E_TREEWALK_CONSTARRAY_OOB"
        entry = lowering.names.resolve(name)
        assert entry is not None
        held = entry.name

    def locate(axis: int, form: Affine, scope: Scope) -> tuple[Affine, Outside]:
        return lowering.target.locate(held, axis, form, scope)

    return _gather(lowering, source, forms, scope, locate, name, code)


@lowers("index")
def lower_index(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """A read at one subscript per axis. Subscripts that are arrays are read
    together, element by element."""
    if not e.args:
        lowering.refuse("an 'index' names no array")
    base, *subscripts = e.args
    if not subscripts:
        return lowering.expression(base, scope)
    forms = [lowering.subscript(s, scope) for s in subscripts]
    builder = lowering.builder
    arrays = [
        builder.shape_of(term.value)
        for form in forms
        for term, _ in form.terms
        if isinstance(term, IntegerValue)
    ]
    box = next((shape for shape in arrays if shape), ())
    if not scope.per_cell and box:
        if any(shape not in ((), box) for shape in arrays):
            lowering.refuse(f"the subscripts of an 'index' have the shapes {arrays}")
        scope = replace(scope, box=box)
    return Lowered(read_element(lowering, base, forms, scope))


# --------------------------------------------------------------------------- #
# Elements of computed arrays
# --------------------------------------------------------------------------- #


def extents(lowering: Lowering, e: Expr, scope: Scope) -> Shape:
    """The extents of the array ``e`` is at each position of the scope's box,
    found without lowering it. ``()`` for a number."""
    if isinstance(e, str):
        if e in scope.symbols or (scope.sweep is not None and scope.sweep.name == e):
            return ()
        return lowering.builder.shape_of(lowering.variable(e))
    if not isinstance(e, ExprNode):
        return ()
    if e.op == "const":
        return np.shape(e.value)
    if e.op == "faq":
        from .reductions import output_ranges

        return tuple(found.count for found in output_ranges(lowering, e).values())
    if e.op == "makearray":
        return tuple(makearray_extents(e.regions or []))
    if e.op == "reshape":
        return _target_shape(lowering, e)
    of_args = [extents(lowering, arg, scope) for arg in e.args]
    if e.op == "index":
        return of_args[0][len(of_args) - 1 :] or next((s for s in of_args[1:] if s), ())
    if e.op == "transpose":
        return tuple((*of_args[0], 1)[axis] for axis in _permutation(lowering, e, len(of_args[0])))
    if e.op == "concat":
        axis = e.axis or 0
        first = list(of_args[0] or (1,))
        first[axis] = sum((shape or (1,))[axis] for shape in of_args)
        return tuple(first)
    if e.op == "broadcast":
        of_args = _padded(of_args)
    joined = join_shapes(of_args)
    if joined is None:
        lowering.refuse(f"operands of shapes {of_args} cannot be combined element by element")
    return joined


def _computed_whole(lowering: Lowering, e: ExprNode, scope: Scope) -> bool:
    """Whether an element of ``e`` is read from the whole array. It is not where
    the array varies with the box, nor where that would lose which cells take a
    read that can fail."""
    if lowering.varies(e, scope):
        return False
    if e.op not in _ELEMENTS or not lowering.may_fault(e):
        return True
    return scope.guard is None and e.op not in SCALAR_OPS and e.op != "broadcast"


def read_element(lowering: Lowering, base: Expr, forms: Sequence[Affine], scope: Scope) -> ValueId:
    """The array ``base`` at one-based subscripts, over the scope's box. A
    computed array is zero outside its extents."""
    builder = lowering.builder
    if isinstance(base, str):
        return read_variable(lowering, base, forms, scope)
    if not isinstance(base, ExprNode):
        lowering.refuse("an 'index' reads a number")
    if base.op == "index":
        inner = [lowering.subscript(s, scope) for s in base.args[1:]]
        return read_element(lowering, base.args[0], [*inner, *forms], scope)
    if base.op == "Pre" and len(base.args) == 1:
        return read_element(lowering, base.args[0], forms, scope)
    if base.op == "const":
        source = _constant(lowering, base, scope.element_type)
        locate = _located_in(lowering, source, "error")
        return _gather(lowering, source, forms, scope, locate, _INLINE)
    slots = base.output_idx or [] if base.op == "faq" else []
    if 1 in slots and len(forms) == len(slots):
        # An output axis that is the literal 1 is an axis only to an index with a
        # subscript for every slot.
        ones = [form for form, slot in zip(forms, slots) if slot == 1]
        rest = [form for form, slot in zip(forms, slots) if slot != 1]

        def element(within: Scope) -> ValueId:
            if rest:
                return read_element(lowering, base, rest, within)
            return lowering.value(base, within)

        return _or_zero(
            lowering, _membership(lowering, ones, [(1, 1)] * len(ones), scope), element, scope
        )
    if _computed_whole(lowering, base, scope):
        whole = lowering.whole_scope(scope)
        source = lowering.materialize(lowering.expression(base, whole), whole)
        if not builder.shape_of(source):
            lowering.refuse("an 'index' reads a number")
        locate = _located_in(lowering, source, "ghost")
        return _gather(lowering, source, forms, scope, locate, f"a computed '{base.op}'")
    if base.op not in _ELEMENTS:
        lowering.refuse(f"a '{base.op}' that varies with an index symbol cannot be read")
    shape = extents(lowering, base, scope)
    if len(shape) != len(forms):
        lowering.refuse(
            f"a computed '{base.op}' has {len(shape)} axes and is read at {len(forms)} subscripts"
        )
    inside = _membership(lowering, forms, [(1, n) for n in shape], scope)
    element = partial(_ELEMENTS[base.op], lowering, base, forms)
    return _or_zero(lowering, inside, element, scope)


def _or_zero(
    lowering: Lowering, inside: ValueId | None, element: Callable[[Scope], ValueId], scope: Scope
) -> ValueId:
    """``element`` where ``inside`` holds and zero elsewhere."""
    if inside is None:
        return element(scope)
    builder = lowering.builder
    zero = builder.constant(0.0, scope.element_type)
    return builder.select(inside, element(lowering.guarded(scope, inside)), zero)


def _membership(
    lowering: Lowering, forms: Sequence[Affine], box: Sequence[tuple[int, int]], scope: Scope
) -> ValueId | None:
    """Where every subscript lies in its one-based inclusive range, as a bool
    value over the scope's box, or ``None`` when that is everywhere."""
    bounds = [
        (shift_affine(form, -low), high - low + 1)
        for form, (low, high) in zip(forms, box)
        if not _inside(shift_affine(form, -low), high - low + 1, scope)
    ]
    if not bounds:
        return None
    positions, counts = zip(*bounds)
    return lowering.builder.unary(
        "not", lowering.builder.add(OutsideRange(positions, counts, scope.box))
    )


def _faq_element(lowering: Lowering, e: ExprNode, forms: Sequence[Affine], scope: Scope) -> ValueId:
    from .reductions import faq_cell

    return faq_cell(lowering, e, forms, scope)


def _makearray_element(
    lowering: Lowering, e: ExprNode, forms: Sequence[Affine], scope: Scope
) -> ValueId:
    builder = lowering.builder
    result = builder.constant(0.0, scope.element_type)
    for region, value in _filled_regions(lowering, e):
        member = _membership(lowering, forms, region, scope)
        within = scope if member is None else lowering.guarded(scope, member)
        within = _region_scope(e, forms, within)
        local = [shift_affine(form, 1 - low) for form, (low, _) in zip(forms, region)]
        shape = extents(lowering, value, within)
        if shape:
            axes = _region_axes(lowering, shape, region)
            taken = read_element(lowering, value, [local[axis] for axis in axes], within)
        else:
            taken = lowering.value(value, within)
        result = taken if member is None else builder.select(member, taken, result)
    return result


def _transpose_element(
    lowering: Lowering, e: ExprNode, forms: Sequence[Affine], scope: Scope
) -> ValueId:
    rank = len(extents(lowering, e.args[0], scope))
    source = [Affine(1)] * rank
    for form, axis in zip(forms, _permutation(lowering, e, rank)):
        if axis < rank:
            source[axis] = form
    return read_element(lowering, e.args[0], source, scope)


def _scalar_element(
    lowering: Lowering, e: ExprNode, forms: Sequence[Affine], scope: Scope
) -> ValueId:
    """The operator applied to an element of each operand."""

    def operand(arg: Expr) -> Operand:
        shape = extents(lowering, arg, scope)
        if not shape:
            return Operand(partial(lowering.expression, arg), lowering.may_fault(arg))
        # An axis of extent 1 repeats, and so do the axes a 'broadcast' adds.
        repeats = [n == 1 and whole != 1 for n, whole in zip(shape, joined)]
        own = [Affine(1) if again else form for again, form in zip(repeats, forms)]

        def lower(within: Scope) -> Lowered:
            return Lowered(read_element(lowering, arg, own, within))

        return Operand(lower, lowering.may_fault(arg))

    joined = extents(lowering, e, scope)
    op = _broadcast_op(lowering, e) if e.op == "broadcast" else e.op
    lowered = apply_scalar(lowering, op, [operand(arg) for arg in e.args], scope)
    return lowering.fit(lowering.materialize(lowered, scope), scope.box)


#: How an element of an array that varies with the box is lowered. The array is
#: read inside its extents.
_ELEMENTS: dict[str, Callable[[Lowering, ExprNode, Sequence[Affine], Scope], ValueId]] = {
    "faq": _faq_element,
    "makearray": _makearray_element,
    "transpose": _transpose_element,
    "broadcast": _scalar_element,
    **dict.fromkeys(SCALAR_OPS, _scalar_element),
}


def lower_by_cell(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered | None:
    """An elementwise ``ifelse`` of whole arrays, cell by cell where its condition
    says which cells take a read that can fail; ``None`` where that is not
    needed."""
    if scope.per_cell or len(e.args) != 3 or not any(map(lowering.may_fault, e.args[1:])):
        return None
    if not extents(lowering, e.args[0], scope):
        return None
    shape = extents(lowering, e, scope)
    cells = replace(scope, box=shape)
    return Lowered(read_element(lowering, e, [axis_form(k) for k in range(len(shape))], cells))


# --------------------------------------------------------------------------- #
# Whole arrays
# --------------------------------------------------------------------------- #


def whole_only(lowering: Lowering, e: ExprNode, scope: Scope) -> None:
    """Refuse the array ``e`` where one number per position is needed."""
    if scope.per_cell:
        lowering.refuse(f"a '{e.op}' gives an array where one number is needed")


def _array(lowering: Lowering, e: Expr, scope: Scope) -> ValueId:
    return lowering.materialize(lowering.expression(e, scope), scope)


def _only_operand(lowering: Lowering, e: ExprNode) -> Expr:
    if len(e.args) != 1:
        lowering.refuse(f"a '{e.op}' takes one operand, not {len(e.args)}")
    return e.args[0]


def _constant(lowering: Lowering, e: ExprNode, element_type: ElementType) -> ValueId:
    try:
        array = np.asarray(e.value, dtype=np.float64)
    except (TypeError, ValueError):
        lowering.refuse("an inline constant is not a number or a rectangular array of numbers")
    return lowering.builder.constant(array, element_type)


@lowers("const")
def lower_const(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """An inline number or nested array."""
    if isinstance(e.value, (int, float)) and not isinstance(e.value, bool):
        return Lowered(float(e.value))
    whole_only(lowering, e, scope)
    return Lowered(_constant(lowering, e, scope.element_type))


Region = list[tuple[int, int]]


def _filled_regions(lowering: Lowering, e: ExprNode) -> list[tuple[Region, Expr]]:
    """The regions that hold an element, as one-based inclusive ranges, with
    their values. The value of an empty region is never consulted."""
    regions, values = e.regions or [], e.values or []
    if not regions or len(regions) != len(values):
        lowering.refuse("a 'makearray' does not have one value for each of its regions")
    if len({len(region) for region in regions}) != 1:
        lowering.refuse("the regions of a 'makearray' differ in rank")
    return [
        ([(int(low), int(high)) for low, high in region], value)
        for region, value in zip(regions, values)
        if not is_empty_region(region)
    ]


def _region_scope(e: ExprNode, forms: Sequence[Affine], scope: Scope) -> Scope:
    """``scope`` with the loop symbols of a 'makearray' at the subscripts
    ``forms``, if it has one for every axis."""
    symbols = [s for s in e.output_idx or [] if isinstance(s, str)]
    if len(symbols) != len(forms):
        return scope
    return replace(scope, symbols={**scope.symbols, **dict(zip(symbols, forms))})


def _region_axes(lowering: Lowering, shape: Shape, region: Region) -> list[int]:
    """The axes of ``region`` that an array of ``shape`` fills, in order."""
    counts = [high - low + 1 for low, high in region]
    try:
        axes = region_value_axes(len(shape), [n == 1 for n in counts])
    except ValueError as error:
        lowering.refuse(str(error))
    if any(n not in (1, counts[axis]) for n, axis in zip(shape, axes)):
        lowering.refuse(f"a value of shape {shape} cannot fill a region of shape {tuple(counts)}")
    return axes


def assemble_regions(
    lowering: Lowering, e: ExprNode, symbols: Sequence[str], shape: Shape, scope: Scope
) -> ValueId:
    """The 'makearray' ``e`` as a whole array of ``shape``. Each region is
    computed on its own box, where ``symbols`` count the positions."""
    builder = lowering.builder
    pieces = []
    for region, value in _filled_regions(lowering, e):
        box = tuple(high - low + 1 for low, high in region)
        if len(symbols) == len(box):
            forms = [axis_form(axis, low) for axis, (low, _) in enumerate(region)]
            cells = replace(scope, box=box, symbols={**scope.symbols, **dict(zip(symbols, forms))})
        else:
            cells = scope
        own = extents(lowering, value, cells)
        if not own:
            piece = lowering.materialize(lowering.expression(value, cells), cells)
        elif lowering.varies(value, cells):
            axes = _region_axes(lowering, own, region)
            local = [axis_form(axis) for axis in axes]
            piece = read_element(lowering, value, local, cells)
        else:
            axes = _region_axes(lowering, own, region)
            array = _array(lowering, value, scope)
            piece = builder.broadcast(array, box, axes)
        pieces.append((tuple((low - 1, high) for low, high in region), piece))
    if not pieces:
        return builder.broadcast(builder.constant(0.0, scope.element_type), shape)
    return builder.add(Assemble(shape, tuple(pieces)))


@lowers("makearray")
def lower_makearray(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """An array put together from regions, a later region over an earlier one."""
    whole_only(lowering, e, scope)
    symbols = [s for s in e.output_idx or [] if isinstance(s, str)]
    shape = extents(lowering, e, scope)
    return Lowered(assemble_regions(lowering, e, symbols, shape, scope))


def _broadcast_op(lowering: Lowering, e: ExprNode) -> str:
    if e.fn not in SCALAR_OPS and e.fn != "=":
        lowering.refuse(f"a 'broadcast' of '{e.fn}', which is not a scalar operator")
    return str(e.fn)


def _padded(shapes: Sequence[Shape]) -> list[Shape]:
    """``shapes`` with axes of extent 1 added at the end, up to one rank."""
    rank = max(map(len, shapes), default=0)
    return [shape + (1,) * (rank - len(shape)) if shape else shape for shape in shapes]


@lowers("broadcast")
def lower_broadcast(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """A scalar operator on whole arrays, whose axes go together from the first."""
    op = _broadcast_op(lowering, e)
    if op == "ifelse":
        by_cell = lower_by_cell(lowering, e, scope)
        if by_cell is not None:
            return by_cell
    padded = _padded([extents(lowering, arg, scope) for arg in e.args])

    def operand(arg: Expr, shape: Shape) -> Operand:
        def lower(within: Scope) -> Lowered:
            if not shape:
                return lowering.expression(arg, within)
            return Lowered(lowering.builder.reshape(_array(lowering, arg, within), shape))

        return Operand(lower, lowering.may_fault(arg))

    operands = [operand(arg, shape) for arg, shape in zip(e.args, padded)]
    return apply_scalar(lowering, op, operands, scope)


def _target_shape(lowering: Lowering, e: ExprNode) -> Shape:
    shape = e.shape or []
    if not all(type(n) is int for n in shape):
        lowering.refuse(f"a 'reshape' to {shape}, whose extents are not all integers")
    return tuple(int(n) for n in shape)


def _reversed(lowering: Lowering, x: ValueId) -> ValueId:
    rank = len(lowering.builder.shape_of(x))
    if rank < 2:
        return x
    return lowering.builder.add(Transpose(x, tuple(reversed(range(rank)))))


@lowers("reshape")
def lower_reshape(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """The same elements in column-major order."""
    whole_only(lowering, e, scope)
    builder = lowering.builder
    x = _array(lowering, _only_operand(lowering, e), scope)
    found, shape = builder.shape_of(x), _target_shape(lowering, e)
    if int(np.prod(found)) != int(np.prod(shape)):
        lowering.refuse(f"an array of shape {found} cannot be reshaped to {shape}")
    if [n for n in found if n != 1] == [n for n in shape if n != 1]:
        # Only axes of extent 1 come or go, so every order is the same one.
        return Lowered(builder.reshape(x, shape))
    return Lowered(_reversed(lowering, builder.reshape(_reversed(lowering, x), shape[::-1])))


def _permutation(lowering: Lowering, e: ExprNode, rank: int) -> tuple[int, ...]:
    """The operand's axis that each axis of a transposed array is. A vector
    becomes a row: its first axis is one past those of the operand."""
    if e.perm is None:
        return tuple(reversed(range(rank))) if rank != 1 else (1, 0)
    if sorted(e.perm) != list(range(rank)):
        lowering.refuse(f"{list(e.perm)} is not a permutation of {rank} axes")
    return tuple(e.perm)


@lowers("transpose")
def lower_transpose(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """A permutation of the axes, reversed by default."""
    whole_only(lowering, e, scope)
    builder = lowering.builder
    x = _array(lowering, _only_operand(lowering, e), scope)
    shape = builder.shape_of(x)
    permutation = _permutation(lowering, e, len(shape))
    if len(permutation) > len(shape):
        return Lowered(builder.reshape(x, (1, *shape)))
    if permutation == tuple(range(len(shape))):
        return Lowered(x)
    return Lowered(builder.add(Transpose(x, permutation)))


@lowers("concat")
def lower_concat(lowering: Lowering, e: ExprNode, scope: Scope) -> Lowered:
    """Arrays joined along one axis."""
    whole_only(lowering, e, scope)
    if not e.args:
        lowering.refuse("a 'concat' has no operands")
    builder = lowering.builder
    values = [_array(lowering, arg, scope) for arg in e.args]
    values = [builder.reshape(v, builder.shape_of(v) or (1,)) for v in values]
    shapes = [builder.shape_of(v) for v in values]
    axis = e.axis or 0
    others = {shape[:axis] + (0,) + shape[axis + 1 :] for shape in shapes}
    if len(others) != 1 or not 0 <= axis < len(shapes[0]):
        lowering.refuse(f"arrays of shapes {shapes} cannot be joined along axis {axis}")
    return Lowered(builder.add(Concatenate(tuple(values), axis)))
