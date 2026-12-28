"""The axes of ``_var`` (esm-spec §6.4, "Axes of `_var`").

An operator model is written for a field on certain axes and applies to every
state that has them. :func:`reject_placeholder_too_old` is the version gate of
the ``placeholder`` declaration. :class:`StateFrame` reads the model's equations
for one state: its axes that the model does not use are added to every
intermediate, as ``lift_over`` adds axes to a mounted component, whose rewrite
(:mod:`.mount_lift`) it applies.
"""

from __future__ import annotations

from collections.abc import Iterable, Iterator, Mapping
from copy import deepcopy
from typing import Any

from .error_handling import PLACEHOLDER_VERSION_TOO_OLD
from .esm_types import Expr, ExprNode, Model
from .expr_walk import walk_once
from .json_walk import pointer_token
from .mount_lift import (
    _SCALAR_OPS,
    MountLiftError,
    _lift_equation,
    _output,
    _variable_shapes,
    _Variables,
)
from .solver import _declared_minor

PLACEHOLDER_VAR = "_var"


class PlaceholderVersionError(Exception):
    """A ``placeholder`` in a file whose declared ``esm`` predates it."""

    def __init__(self, message: str) -> None:
        super().__init__(message)
        self.code = PLACEHOLDER_VERSION_TOO_OLD
        self.message = message


def placeholder_sites(document: Mapping[str, Any]) -> Iterator[tuple[str, Mapping[str, Any]]]:
    """``(pointer, placeholder)`` of every model of the raw ``document`` that
    declares one, a model before its subsystems."""

    def walk(pointer: str, model: Any) -> Iterator[tuple[str, Mapping[str, Any]]]:
        if not isinstance(model, Mapping) or "ref" in model:
            return
        if "placeholder" in model:
            yield f"{pointer}/placeholder", model["placeholder"]
        subsystems = model.get("subsystems")
        for name, sub in subsystems.items() if isinstance(subsystems, Mapping) else ():
            yield from walk(f"{pointer}/subsystems/{pointer_token(name)}", sub)

    models = document.get("models")
    for name, model in models.items() if isinstance(models, Mapping) else ():
        yield from walk(f"/models/{pointer_token(name)}", model)


def first_placeholder_pointer(document: Mapping[str, Any]) -> str | None:
    return next((pointer for pointer, _ in placeholder_sites(document)), None)


def reject_placeholder_too_old(view: Any) -> None:
    """Reject a ``placeholder`` in a file declaring esm < 2.8.0 (esm-spec §6.4),
    before schema validation, at the pointer of the first one."""
    if not isinstance(view, dict):
        return
    version = _declared_minor(view)
    if version is None or version >= (2, 8):
        return
    pointer = first_placeholder_pointer(view)
    if pointer is not None:
        raise PlaceholderVersionError(
            f"{PLACEHOLDER_VERSION_TOO_OLD}: a model's `placeholder` arrives at esm 2.8.0; "
            f"file declares {view['esm']}. Offending path: {pointer}"
        )


def declared_axes(model: Any, path: str) -> dict[str, list[str]]:
    """The shape of ``_var`` in the operator model ``model``, flattened as
    ``path``, and in each of its subsystems, by the path. A subsystem that
    declares none has that of the model around it."""
    out: dict[str, list[str]] = {}

    def walk(model: Any, path: str, around: list[str] | None) -> None:
        if not isinstance(model, Model):
            return
        shape = list(model.placeholder.shape) if model.placeholder is not None else around
        if shape is not None:
            out[path] = shape
        for name, sub in model.subsystems.items():
            walk(sub, f"{path}.{name}", shape)

    walk(model, path, None)
    return out


def loop_axes(exprs: Iterable[Expr], index_sets: Mapping[str, Any]) -> set[str]:
    """The index sets a loop in ``exprs`` runs over."""
    axes: set[str] = set()
    for expr in exprs:
        for node in walk_once(expr):
            if not isinstance(node, ExprNode):
                continue
            for bounds in (node.ranges or {}).values():
                if isinstance(bounds, dict) and isinstance(bounds.get("from"), str):
                    axes.add(bounds["from"])
            if node.op == "integral":
                axes |= {n for n in (node.var, node.lower, node.upper) if isinstance(n, str)}
    return axes & index_sets.keys()


def placeholder_rank(equations: Iterable[Any]) -> int:
    """The most axes ``equations`` give ``_var`` without a declaration: the
    subscripts of a gather of it, or the axes of an array that is the right side
    of its derivative, or an operand there."""
    rank = 0
    for eq in equations:
        for side in (eq.lhs, eq.rhs):
            for node in walk_once(side):
                if isinstance(node, ExprNode) and node.op == "index" and node.args:
                    if node.args[0] == PLACEHOLDER_VAR:
                        rank = max(rank, len(node.args) - 1)
        if isinstance(eq.lhs, ExprNode) and eq.lhs.op == "D" and eq.lhs.args == [PLACEHOLDER_VAR]:
            rank = max(rank, _array_rank(eq.rhs))
    return rank


def _array_rank(expr: Expr) -> int:
    if not isinstance(expr, ExprNode):
        return 0
    if expr.op == "makearray":
        return max((len(region) for region in expr.regions or ()), default=0)
    if expr.op == "faq":
        return len(expr.output_idx or ())
    if expr.op in _SCALAR_OPS or (expr.op == "broadcast" and expr.fn in _SCALAR_OPS):
        return max(map(_array_rank, expr.args), default=0)
    return 0


def inferred_shapes(
    declared: Mapping[str, list[str]],
    definitions: Iterable[tuple[Any, Any]],
    index_sets: Mapping[str, Any],
) -> dict[str, list[str]]:
    """``declared`` and the index sets each name defined in ``definitions``
    (pairs of JSON sides) spans (esm-spec §4.3.4)."""
    component = {
        "variables": {name: {"shape": shape} for name, shape in declared.items()},
        "equations": [{"lhs": lhs, "rhs": rhs} for lhs, rhs in definitions],
    }
    for lhs, _ in definitions:
        if isinstance(lhs, str):
            component["variables"].setdefault(lhs, {})
    return _variable_shapes(component, dict(index_sets)).shapes


class StateFrame:
    """The equations of an operator model, read for one state.

    ``added`` are the state's added axes, ``stored`` the axes of the state (under
    ``_var``) and of its instance of each intermediate, by authored name, and
    ``shapes`` the axes of every other name the equations read."""

    def __init__(
        self,
        added: list[str],
        stored: Mapping[str, list[str]],
        shapes: Mapping[str, list[str]],
        index_sets: Mapping[str, Any],
        sizes: Mapping[str, int],
    ) -> None:
        self.added = added
        self.stored = dict(stored)
        self.foreign = frozenset(n for n, axes in shapes.items() if not set(added).isdisjoint(axes))
        self.stored.update((name, shapes[name]) for name in self.foreign)
        self.shapes = shapes
        self.index_sets = dict(index_sets)
        self.sizes = [sizes.get(axis) for axis in added]

    def lift(
        self, lhs: Any, rhs: Any, placeholder: list[str] | None, where: str
    ) -> tuple[Any, Any]:
        """The equation ``lhs = rhs`` (JSON) for the state, with the names as
        authored. ``placeholder`` is the declared shape of ``_var`` where the
        equation stands. Raises :class:`MountLiftError`."""
        state = self.stored[PLACEHOLDER_VAR]
        own = [axis for axis in state if axis not in self.added]
        if not self.added and placeholder in (None, own):
            return lhs, rhs
        here = {
            name: [axis for axis in axes if axis not in self.added]
            for name, axes in self.stored.items()
        }
        # The declaration orders gathers. Other axes used by the operator
        # (for example, a parameter's bin axis) still belong to the output.
        if placeholder:
            here[PLACEHOLDER_VAR] = [*placeholder, *(a for a in own if a not in placeholder)]
        shapes = {**self.shapes, **here}
        variables = _Variables(
            set(shapes),
            shapes,
            self.index_sets,
            self.stored,
            tuple(self.added),
            self.foreign,
            placeholder_rank=len(placeholder) if placeholder else None,
        )
        cell = _derivative_at_cell(lhs)
        equation = {"lhs": lhs, "rhs": rhs}
        if cell is None and isinstance(lhs, dict) and lhs.get("op") == "D":
            equation["lhs"] = {"op": "D", "args": lhs["args"], "wrt": "t"}  # whatever time is named
        if cell is not None:
            loops, name = cell
            if not (isinstance(rhs, dict) and rhs.get("op") == "faq" and _output(rhs)):
                rhs = {**lhs, "expr": rhs}
            elif [rhs["ranges"].get(s) for s in _output(rhs)] != [lhs["ranges"][s] for s in loops]:
                raise MountLiftError(
                    "lift_over_unsupported",
                    f"{where}, equation for {lhs!r}: lift_over requires the loops of the "
                    "left side on the right side",
                )
            equation = {"lhs": {"op": "D", "args": [name], "wrt": "t"}, "rhs": rhs}
        _lift_equation(equation, variables, (), self.added, self.sizes, where)
        if isinstance(lhs, dict) and lhs.get("op") == "D":
            equation["lhs"] = lhs  # it defines the whole array, as authored
        elif cell is not None and "wrt" in lhs["expr"]:
            equation["lhs"]["expr"]["wrt"] = lhs["expr"]["wrt"]
        return equation["lhs"], equation["rhs"]

    def lift_default(self, name: str, value: Any, where: str) -> Any:
        """An array default of ``name`` with a copy for each cell of the added axes."""
        if not isinstance(value, list):
            return value
        for axis, size in reversed(list(zip(self.added, self.sizes, strict=True))):
            if type(size) is not int:
                raise MountLiftError(
                    "lift_over_unsupported",
                    f"{where}: lift_over cannot replicate {name!r}'s array default over "
                    f"{axis!r} because its size does not fold to an integer",
                )
            value = _each_element(value, len(self.stored[name]) - len(self.added), size)
        return value


def _each_element(value: Any, depth: int, size: int) -> Any:
    if depth:
        return [_each_element(item, depth - 1, size) for item in value]
    return [deepcopy(value) for _ in range(size)]


def _derivative_at_cell(lhs: Any) -> tuple[list[str], str] | None:
    """The output loops and the name ``x`` of the left side
    ``faq(D(index(x, i…)); i…)``."""
    if not isinstance(lhs, dict) or lhs.get("op") != "faq":
        return None
    body = lhs.get("expr")
    if not isinstance(body, dict) or body.get("op") != "D" or len(body.get("args", ())) != 1:
        return None
    target = body["args"][0]
    if not isinstance(target, dict) or target.get("op") != "index":
        return None
    name, *subscripts = target["args"]
    return (subscripts, name) if subscripts == _output(lhs) else None
