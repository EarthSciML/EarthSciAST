"""Elementwise application of an expression template over array arguments.

esm-spec §9.6.11, carried out as a per-cell lift on the flattened system.

A template written for scalar inputs (the ``lib/interp.esm`` lookups are the
motivating case) reads a scalar-role parameter inside a reduction body (a
``faq`` with no output index) or an ``index`` subscript. Bound to an array, by
the author or by a coupling that feeds an array into a parameter the component
declared scalar, the substituted expansion reads a whole array where the body
needs one value. §9.6.11 gives the application its elementwise meaning: it is
evaluated once per element of the array argument.

This binding expands every template reference at load and marks the root of
each expansion with its template's name (``ExprNode.template_origin``, or an
``AppliedName`` where the expansion is a bare name). The
rule applies to those marked applications only: an equation ``x = rhs`` whose
right-hand side holds, in elementwise position, an application whose expansion
reads an array in a value position (an operand of an elementwise operator, the
body or filter of a reduction, an ``index`` subscript) is rewritten into a
``faq`` over the result's index sets, and a differential equation ``D(x) = rhs``
or a field initial condition ``ic(x)`` over the index sets ``x`` declares. The body is the right-hand side with each
such read, and each array read outside the applications in elementwise
position, gathered at that cell, aligned by index-set name (§4.3.4). An
equation with no such application is left as it was: a shaped read an author
wrote by hand in a reduction body or a subscript is never given this meaning.

A ``makearray`` takes each region value whole (§4.3.2), so an application in one
is no operand of the equation around it: its result is over the union of its own
operands' index sets, and the array it denotes fills the region.
:func:`lift_region_values` writes such a value as the ``faq`` over that union.

Flatten writes the lift into the flattened equations
(:func:`write_elementwise_lift`), so the build's lift
(:func:`lift_elementwise_applications`) finds something to do only where
flatten left a refusal for it to raise. The Rust binding
(``src/elementwise_lift.rs``) decides the same shapes the same way.
"""

from __future__ import annotations

import dataclasses
from collections.abc import Callable, Iterable

from .esm_types import AppliedName, Expr, ExprNode
from .expr_walk import (
    faq_axes,
    fresh_loops,
    is_anonymous_array,
    is_reduction,
    loop_symbols,
    map_changed_children,
    walk_once,
)
from .flatten import (
    Contribution,
    FlattenedEquation,
    FlattenedSystem,
    _derivative_target,
    _index_set_extents,
    _union_origins,
)
from .index_alignment import promoted_axes
from .op_registry import resolve_alias, scalar_fn_names
from .shape_cover import operand_shapes, positional_extents


class ElementwiseLiftError(ValueError):
    """``array_shape_mismatch`` (esm-spec §9.6.11, §4.3.4)."""

    code = "array_shape_mismatch"


def _is_elementwise(node: ExprNode) -> bool:
    op = node.fn if node.op == "broadcast" and getattr(node, "fn", None) else node.op
    return resolve_alias(op) in _SCALAR_OPS or op in _SCALAR_OPS


_SCALAR_OPS = scalar_fn_names() | {"ifelse"}

Shapes = dict[str, list[str]]


#: An operand :func:`_visit` reports: a variable's name, or the index sets of an
#: array-valued ``faq``.
Operand = str | tuple[str, ...]


def _operand_axes(operand: Operand, shapes: Shapes) -> list[str]:
    return shapes.get(operand, []) if isinstance(operand, str) else list(operand)


def _visit(
    expr: Expr,
    on_read: Callable[[Operand, bool], None],
    on_anonymous: Callable[[ExprNode], None],
    bound: frozenset[str] = frozenset(),
    depth: int = 0,
    seen: set[tuple[int, int, frozenset[str]]] | None = None,
) -> None:
    """Visit every value position of ``expr`` (esm-spec §9.6.11). Outside a
    template application those are the operands of elementwise operators, the
    positions the per-cell reading commutes with. Inside one (an ``AppliedName``,
    or a node carrying ``template_origin`` and everything below it) they are also the body and
    filter of a reduction ``faq`` and the subscripts of an ``index``, where the
    template reads its scalar-role parameters. ``depth`` is 0 outside, 1 inside,
    and 2 below such a reduction or subscript, where only one value fits.

    ``on_read(operand, applied)`` is called for every bare name and every
    array-valued ``faq``. ``applied`` says the application is elementwise in the
    operand if it is an array: every name inside one, an array-valued ``faq`` that
    an argument puts there, and at depth 2 any array-valued ``faq``. At depth 1
    one the body computes itself, over an array it reads whole, does not count. ``on_anonymous(node)`` is called for
    an anonymous array (:func:`is_anonymous_array`) that an argument puts in a value
    position inside an application, and for a ``const`` or ``reshape`` of the
    body's own where only one value fits; elsewhere the body's own stands for
    what it is, an operand placed by position. An ``index`` base and every operand an
    op consumes whole are array positions, not visited. Each node is visited
    once per ``(depth, bound)``: expansions share their subtrees, so a tree walk
    would be exponential in the template depth."""
    if isinstance(expr, str):
        if expr not in bound:
            on_read(expr, depth > 0 or isinstance(expr, AppliedName))
        return
    if not isinstance(expr, ExprNode):
        return
    seen = set() if seen is None else seen
    key = (id(expr), depth, bound)
    if key in seen:
        return
    seen.add(key)
    if depth == 0 and expr.template_origin is not None:
        depth = 1

    def rec(a: Expr, b: frozenset[str] = bound, d: int = depth) -> None:
        _visit(a, on_read, on_anonymous, b, d, seen)

    op = expr.op
    produced = faq_axes(expr)
    if produced is not None:
        on_read(tuple(produced), depth == 2 or bool(depth and expr.template_argument))
    elif is_anonymous_array(expr):
        if depth and (expr.template_argument or (depth == 2 and op != "faq")):
            on_anonymous(expr)
    elif op == "index":
        if depth:
            for a in expr.args[1:]:
                rec(a, d=2)
    elif op == "faq":
        if depth and is_reduction(expr):
            inner = bound | frozenset(expr.ranges or {})
            for b in (expr.expr, expr.filter):
                if b is not None:
                    rec(b, inner, 2)
    elif _is_elementwise(expr):
        for a in expr.args:
            rec(a)


def _reads(
    expr: Expr, target: str, bound: frozenset[str] = frozenset()
) -> list[tuple[Operand, bool]]:
    """Every ``(operand, applied)`` :func:`_visit` reports for ``target``'s
    right-hand side ``expr``, inside loops over ``bound``. ``array_shape_mismatch`` when a template
    application reads an anonymous array in a value position: it has no index
    sets, so nothing says which element each cell reads (esm-spec §9.6.11)."""

    def refuse(node: ExprNode) -> None:
        array, instead = f"a `{node.op}` node", ""
        if node.op == "faq":
            array = "a `faq` with an output index over an inline interval or a singleton axis"
            instead = (
                "; range each output index of the `faq` over a declared index set "
                '({"from": <index set>})'
            )
        raise ElementwiseLiftError(
            f"array_shape_mismatch: '{target}': a template application reads an anonymous "
            f"array ({array}) where its body reads a scalar; an array "
            "argument of an elementwise application must be declared over index sets, so "
            f"each cell knows which element it reads (esm-spec §9.6.11){instead}"
        )

    out: list[tuple[Operand, bool]] = []
    _visit(expr, lambda n, applied: out.append((n, applied)), refuse, bound)
    return out


def _lhs_name(lhs: Expr) -> str:
    if isinstance(lhs, ExprNode) and lhs.args and isinstance(lhs.args[0], str):
        return f"{lhs.op}({lhs.args[0]})"
    return str(lhs)


def _union_axes(reads: Iterable[tuple[Operand, bool]], shapes: Shapes) -> list[str]:
    """The union of the operands' index sets in order of first appearance
    (esm-spec §4.3.4, "An undeclared result takes the union"). The one operand
    shape there is keeps an index set it repeats."""
    found = [axes for operand, _ in reads if (axes := _operand_axes(operand, shapes))]
    if found and all(axes == found[0] for axes in found):
        return list(found[0])
    return list(dict.fromkeys(axis for axes in found for axis in axes))


class _Cell:
    """A right-hand side read at one cell of a lift's grid."""

    def __init__(
        self,
        target: str,
        axes: list[str],
        loops: list[str],
        shapes: Shapes,
        sizes: dict[str, int],
    ) -> None:
        self.target = target
        self.axes = axes
        self.loops = loops
        self.shapes = shapes
        self.sizes = sizes
        self.memo: dict[tuple[int, bool, frozenset[str]], Expr] = {}

    def _loops_of(self, shape: list[str], what: str) -> list[Expr]:
        out: list[Expr] = []
        for d, axis in enumerate(shape):
            if axis not in self.axes or axis in shape[:d]:
                raise ElementwiseLiftError(
                    f"array_shape_mismatch: '{self.target}': {what} (shape {shape}) is an array "
                    f"argument of an elementwise application over {self.axes}, which is not "
                    f"shaped over its index set '{axis}' exactly once (esm-spec §9.6.11, "
                    "§4.3.4)"
                )
            out.append(self.loops[self.axes.index(axis)])
        return out

    def _gather(self, array: Expr, shape: list[str], what: str) -> Expr:
        return ExprNode(op="index", args=[array, *self._loops_of(shape, what)])

    def _gather_by_position(self, array: ExprNode, extents: list[int | None]) -> Expr:
        """``array``, which names no axes, read at the cell by position: at its
        one element on an axis of extent 1, and without a subscript for a trailing
        axis it leaves out (esm-spec §4.3.4 rule 2)."""
        sizes = [self.sizes.get(axis) for axis in self.axes]
        if len(extents) > len(sizes) or any(
            n not in (None, 1) and size not in (None, n)
            for n, size in zip(extents, sizes, strict=False)
        ):
            raise ElementwiseLiftError(
                f"array_shape_mismatch: '{self.target}': an array of extents {extents} is an "
                f"operand of a result over {self.axes} (esm-spec §4.3.4)"
            )
        subscripts: list[Expr] = [
            1 if n == 1 else loop for n, loop in zip(extents, self.loops, strict=False)
        ]
        return ExprNode(op="index", args=[array, *subscripts])

    def read(self, expr: Expr, bound: frozenset[str] = frozenset(), inside: bool = False) -> Expr:
        """``expr`` with every array :func:`_visit` reports gathered at the
        loops its index sets name. A subtree an expansion shares is rewritten
        once, and shared by the rewrite too."""
        if isinstance(expr, str):
            if isinstance(expr, AppliedName):
                self._check_dead_shapes(expr)
            shape = self.shapes.get(expr)
            if expr in bound or not shape:
                return expr
            return self._gather(expr, shape, f"'{expr}'")
        if not isinstance(expr, ExprNode):
            return expr
        key = (id(expr), inside, bound)
        if key not in self.memo:
            self.memo[key] = self._read_node(expr, bound, inside)
        return self.memo[key]

    def _check_dead_shapes(self, root: ExprNode | AppliedName) -> None:
        """An unread parameter's binding, which the expansion ``root`` dropped, is
        read at the cell like every scalar-role binding, so its index sets must be
        among the result's (esm-spec §9.6.11)."""
        for name, shape in root.template_dead_shapes or ():
            self._loops_of(
                shape,
                f"'{name}', bound to a parameter that '{root.template_origin}' never reads,",
            )

    def _read_node(self, expr: ExprNode, bound: frozenset[str], inside: bool) -> Expr:
        inside = inside or expr.template_origin is not None
        self._check_dead_shapes(expr)
        op = expr.op
        produced = faq_axes(expr)
        if produced is not None:
            return self._gather(expr, produced, "a `faq` operand")
        extents = positional_extents(expr, self.sizes, self.shapes)
        if extents is not None:
            return self._gather_by_position(expr, extents)
        if op == "index":
            if not inside:
                return expr
            subscripts = [self.read(a, bound, True) for a in expr.args[1:]]
            return dataclasses.replace(expr, args=[expr.args[0], *subscripts])
        if op == "faq":
            if not (inside and is_reduction(expr)):
                return expr
            inner = bound | frozenset(expr.ranges or {})
            return dataclasses.replace(
                expr,
                expr=None if expr.expr is None else self.read(expr.expr, inner, True),
                filter=None if expr.filter is None else self.read(expr.filter, inner, True),
            )
        if _is_elementwise(expr):
            return dataclasses.replace(expr, args=[self.read(a, bound, inside) for a in expr.args])
        return expr


def _lifted_rhs(
    rhs: Expr,
    target: str,
    axes: list[str],
    shapes: Shapes,
    sizes: dict[str, int],
    bound: frozenset[str] = frozenset(),
) -> ExprNode:
    """``rhs``, inside loops over ``bound``, lifted over ``axes``: a ``faq`` over
    them of ``rhs`` read at the cell."""
    if len(set(axes)) != len(axes):
        raise ElementwiseLiftError(
            f"array_shape_mismatch: '{target}': the elementwise application is over "
            f"{axes}, which names one index set twice (esm-spec §9.6.11)"
        )
    loops = fresh_loops([rhs], len(axes))
    return ExprNode(
        op="faq",
        args=[],
        output_idx=list(loops),
        ranges={loop: {"from": axis} for loop, axis in zip(loops, axes)},
        expr=_Cell(target, axes, loops, shapes, sizes).read(rhs, bound),
    )


def _holds_application(expr: Expr, seen: set[int]) -> bool:
    """Whether a template application sits in a position :func:`_visit`
    descends through from the root of ``expr``."""
    if isinstance(expr, AppliedName):
        return True
    if not isinstance(expr, ExprNode) or id(expr) in seen:
        return False
    seen.add(id(expr))
    if expr.template_origin is not None:
        return True
    return _is_elementwise(expr) and any(_holds_application(a, seen) for a in expr.args)


def _refuse_literal_arguments(equations: list[FlattenedEquation]) -> None:
    """The refusal :func:`_reads` makes, for the equations of the initialization
    system. They are solved over whole arrays, so nothing in them is lifted, but
    an application means the same there."""
    for eq in equations:
        for side, other in ((eq.rhs, eq.lhs), (eq.lhs, eq.rhs)):
            if _holds_application(side, set()):
                _reads(side, _lhs_name(other))


def _lift(
    flat: FlattenedSystem,
) -> tuple[list[FlattenedEquation], list[tuple[str, Expr]], Shapes] | None:
    """The equations and field initial conditions of ``flat`` with every
    elementwise application lifted, and the index sets of each lifted variable
    declared without a ``shape``; ``None`` when nothing is lifted.

    Every shape is decided before anything is rewritten: the definition of a
    variable declared without a ``shape`` is resolved after the definitions it
    reads, so the answer does not depend on the order of the equations.
    """
    _refuse_literal_arguments(flat.initialization_equations)
    seen: set[int] = set()
    sides = [*(eq.rhs for eq in flat.equations), *(rhs for _, rhs in flat.field_ics)]
    if not any(_holds_application(rhs, seen) for rhs in sides):
        return None

    sizes = _index_set_extents(flat)
    variables = {**flat.parameters, **flat.state_variables, **flat.observed_variables}
    shapes: Shapes = {n: list(v.shape) for n, v in variables.items() if v.shape}
    reads = [_reads(eq.rhs, _lhs_name(eq.lhs)) for eq in flat.equations]
    ic_reads = [_reads(rhs, f"ic({name})") for name, rhs in flat.field_ics]

    defs: dict[str, list[tuple[Operand, bool]]] = {}
    for eq, operands in zip(flat.equations, reads):
        if isinstance(eq.lhs, str) and _declared_shape(variables, eq.lhs) is None:
            defs.setdefault(eq.lhs, operands)
    _infer_shapes(shapes, defs)
    shapes = operand_shapes(flat, sizes, shapes)

    def applied(operands: list[tuple[Operand, bool]]) -> bool:
        return any(inside and _operand_axes(operand, shapes) for operand, inside in operands)

    equations: list[FlattenedEquation] = []
    lifted: Shapes = {}
    for eq, operands in zip(flat.equations, reads):
        defined = isinstance(eq.lhs, str)
        target = eq.lhs if defined else _derivative_target(eq.lhs)
        axes = None if target is None else _declared_shape(variables, target)
        # `shape: []` declares a scalar (esm-spec §4.3.1): never lifted. A state
        # takes no shape from its derivative here: that is the pointwise lift's.
        if axes == [] or (axes is None and not defined) or not applied(operands):
            equations.append(eq)
            continue
        if axes is None:
            axes = lifted[target] = _union_axes(operands, shapes)
        rhs = _lifted_rhs(eq.rhs, target, axes, shapes, sizes)
        origins = _union_origins(eq.contributions)
        equations.append(
            dataclasses.replace(eq, rhs=rhs, contributions=[Contribution(rhs, origins)])
        )
    field_ics = [
        (name, _lifted_rhs(rhs, f"ic({name})", axes, shapes, sizes))
        if (axes := _declared_shape(variables, name)) and applied(operands)
        else (name, rhs)
        for (name, rhs), operands in zip(flat.field_ics, ic_reads)
    ]
    if all(new is old for new, old in zip(equations, flat.equations)) and all(
        new[1] is old[1] for new, old in zip(field_ics, flat.field_ics)
    ):
        return None
    return equations, field_ics, lifted


def _declared_shape(variables: dict, name: str) -> list[str] | None:
    var = variables.get(name)
    return None if var is None or var.shape is None else list(var.shape)


def _infer_shapes(shapes: Shapes, defs: dict[str, list[tuple[Operand, bool]]]) -> None:
    """Give each name of ``defs`` whose definition reads an array the union of
    what it reads (esm-spec §4.3.4), each after every definition it reads. On a
    cycle of definitions, which the build refuses, the definition that closes
    the cycle is read as unshaped."""
    done: set[str] = set()
    for root in defs:
        stack = [(root, False)]
        while stack:
            name, resolved = stack.pop()
            if resolved:
                axes = _union_axes(defs[name], shapes)
                if axes:
                    shapes[name] = axes
            elif name not in done:
                done.add(name)
                stack.append((name, True))
                stack.extend(
                    (operand, False)
                    for operand, _ in defs[name]
                    if isinstance(operand, str) and operand in defs
                )


def write_elementwise_lift(flat: FlattenedSystem) -> None:
    """Flatten's last step (esm-spec §9.6.11, "A flattened system keeps its
    applications' meaning on the wire"): write the lift into ``flat``'s
    equations and field initial conditions. No declaration changes: a variable
    declared without a ``shape`` keeps none. When the lift refuses any
    right-hand side, every equation is left as written, for the build to
    refuse."""
    try:
        lift = _lift(flat)
    except ElementwiseLiftError:
        return
    if lift is not None:
        flat.equations, flat.field_ics, _ = lift


def lift_elementwise_applications(flat: FlattenedSystem) -> FlattenedSystem:
    """The build's lift: raise the refusal :func:`write_elementwise_lift` left,
    or lift a system built by hand. A lifted variable declared without a
    ``shape`` takes the lift's index sets. Returns ``flat`` itself when nothing
    is lifted, else a shallow copy with the rewritten equations and variables.

    Raises :class:`ElementwiseLiftError` (``array_shape_mismatch``) when an
    array read names an index set the lifted result is not shaped over, and
    when an application of any equation reads an anonymous array in a value
    position.
    """
    lift = _lift(flat)
    if lift is None:
        return lift_region_values(flat)
    equations, field_ics, lifted = lift
    out = dataclasses.replace(flat, equations=equations, field_ics=field_ics)
    for part in ("state_variables", "parameters", "observed_variables"):
        reg = getattr(flat, part)
        if any(n in lifted for n in reg):
            setattr(
                out,
                part,
                type(reg)(
                    (n, dataclasses.replace(v, shape=list(lifted[n])) if n in lifted else v)
                    for n, v in reg.items()
                ),
            )
    return lift_region_values(out)


def lift_region_values(flat: FlattenedSystem) -> FlattenedSystem:
    """``flat`` with every ``makearray`` region value that holds an elementwise
    application written as the array it denotes, wherever the ``makearray`` is;
    ``flat`` itself when there is none. The initialization system's equations are
    left alone, as the lift of a right-hand side leaves them."""
    seen: set[int] = set()
    sides = [*(eq.rhs for eq in flat.equations), *(rhs for _, rhs in flat.field_ics)]
    if not any(_holds_applied_region(node) for rhs in sides for node in walk_once(rhs, seen)):
        return flat
    sizes = _index_set_extents(flat)
    shapes: Shapes = {n: list(axes) for n, axes in promoted_axes(flat).items() if axes}
    regions = _RegionValues(operand_shapes(flat, sizes, shapes), sizes)
    equations = []
    for eq in flat.equations:
        target = _lhs_name(eq.lhs)
        rhs = regions.read(eq.rhs, target)
        if rhs is not eq.rhs:
            contributions = [
                dataclasses.replace(c, expr=regions.read(c.expr, target)) for c in eq.contributions
            ]
            eq = dataclasses.replace(eq, rhs=rhs, contributions=contributions)
        equations.append(eq)
    field_ics = [(name, regions.read(rhs, f"ic({name})")) for name, rhs in flat.field_ics]
    return dataclasses.replace(flat, equations=equations, field_ics=field_ics)


def _holds_applied_region(node: Expr) -> bool:
    return (
        isinstance(node, ExprNode)
        and node.op == "makearray"
        and any(_holds_application(value, set()) for value in node.values or [])
    )


class _RegionValues:
    """Lifts the region values of an expression (:func:`lift_region_values`). A
    subtree that occurs again inside the same loops is rewritten once."""

    def __init__(self, shapes: Shapes, sizes: dict[str, int]) -> None:
        self.shapes = shapes
        self.sizes = sizes
        self.done: dict[tuple[int, frozenset[str]], tuple[ExprNode, Expr]] = {}

    def read(self, expr: Expr, target: str, bound: frozenset[str] = frozenset()) -> Expr:
        if not isinstance(expr, ExprNode):
            return expr
        key = (id(expr), bound)
        if key not in self.done:
            inner = bound.union(loop_symbols(expr))
            new = map_changed_children(expr, lambda child: self.read(child, target, inner))
            if new.op == "makearray":
                values = [self._value(value, target, inner) for value in new.values or []]
                if any(a is not b for a, b in zip(values, new.values or [])):
                    new = dataclasses.replace(new, values=values)
            # The key's node is held, so that its address is not reused.
            self.done[key] = (expr, new)
        return self.done[key][1]

    def _value(self, value: Expr, target: str, bound: frozenset[str]) -> Expr:
        if not isinstance(value, ExprNode) or not _holds_application(value, set()):
            return value
        # A parameter that is itself a region value is taken whole by the
        # ``makearray`` in the definition's body: no value position reads it.
        whole = dataclasses.replace(value, template_argument=False)
        operands = _reads(whole, target, bound)
        if not any(applied and _operand_axes(o, self.shapes) for o, applied in operands):
            return value
        axes = _union_axes(operands, self.shapes)
        return _lifted_rhs(value, target, axes, self.shapes, self.sizes, bound)
