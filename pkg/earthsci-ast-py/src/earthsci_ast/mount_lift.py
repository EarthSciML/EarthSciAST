"""Load-time, per-cell lifting of mounted components (esm-spec §4.7)."""

from __future__ import annotations

from collections.abc import Iterator
from copy import deepcopy
from dataclasses import dataclass
from typing import Any

from .error_handling import LIFT_OVER_INVALID, LIFT_OVER_UNSUPPORTED, UNDEFINED_INDEX_SET
from .index_ranges import is_empty_region, region_value_axes
from .json_walk import _walk_json, iter_child_values
from .lower_expression_templates import _tpl_binders
from .op_registry import scalar_fn_names

LIFT_OVER_KEY = "lift_over"
_SCALAR_OPS = scalar_fn_names()
_FAQ_BODY = ("expr", "filter", "key")
_VALUE_FIELDS = ("args", "expr", "filter", "key", "lower", "upper", "values")


class MountLiftError(ValueError):
    def __init__(self, code: str, message: str, *, path: str = "") -> None:
        super().__init__(message)
        self.code = code
        self.path = path


def _unsupported(where: str, message: str, *, path: str = "") -> MountLiftError:
    return MountLiftError(LIFT_OVER_UNSUPPORTED, f"{where}: lift_over {message}", path=path)


def read_lift_axes(value: Any, where: str) -> list[str]:
    """Validate an authored lift list before using its names as axis keys."""
    if (
        not isinstance(value, list)
        or not value
        or any(not isinstance(axis, str) or not axis for axis in value)
        or len(set(value)) != len(value)
    ):
        raise MountLiftError(
            LIFT_OVER_INVALID,
            f"{where}: lift_over must be a non-empty array of distinct index-set names",
        )
    return value


def _systems(
    component: dict[str, Any], path: tuple[str, ...] = ()
) -> Iterator[tuple[tuple[str, ...], dict[str, Any]]]:
    yield path, component
    for name, child in component.get("subsystems", {}).items():
        yield from _systems(child, (*path, name))


def _declarations(system: dict[str, Any]) -> dict[str, Any]:
    return system.get("variables", system.get("parameters", {}))


def _equations(system: dict[str, Any]) -> Iterator[dict[str, Any]]:
    for block in ("equations", "initialization_equations", "constraint_equations"):
        yield from system.get(block, ())


def _target(lhs: Any, rhs: Any) -> tuple[str, str] | None:
    if isinstance(lhs, str):
        return lhs, "name"
    if isinstance(lhs, dict):
        op = lhs.get("op")
        args = lhs.get("args", ())
        if (
            op == "index"
            and len(args) > 1
            and all(isinstance(arg, str) for arg in args)
            and _op(rhs) == "faq"
            and args[1:] == _output(rhs)
        ):
            return args[0], "indexed"
        if len(args) == 1 and isinstance(args[0], str):
            if op == "ic" or (op == "D" and lhs.get("wrt", "t") == "t"):
                return args[0], op
    return None


def _output(node: dict[str, Any]) -> list[str]:
    return node.get("output_idx") or []


def _cover_region(node: dict[str, Any], region: list[Any], fresh: list[str]) -> dict[str, Any]:
    """A ``faq`` region value of a ``makearray`` region (one bound pair per
    axis of the variable), with one named output loop per axis. Which axes
    the value covers follows esm-spec §4.3.2 (``region_value_axes``): every
    axis in order at the region's rank, else its non-singleton axes in order.
    A named output loop keeps its axis. A literal slot or an omitted singleton
    axis gets a fresh loop over the region's one position there, so the value
    is read at the cell on every axis (§4.7, item 2) and its box is the region's.
    Raises ``ValueError`` when the value does not fit."""
    slots = _output(node)
    singleton = [type(lo) is int and type(hi) is int and lo == hi for lo, hi in region]
    if len(slots) != len(region) or any(
        not isinstance(slot, str) and not singleton[d] for d, slot in enumerate(slots)
    ):
        # Keep the interpreter's squeezed placement when authored slots do not fit.
        slots = [slot for slot in slots if isinstance(slot, str)]
    covered = region_value_axes(len(slots), singleton)
    by_axis = dict(zip(covered, slots, strict=True))
    ranges = dict(node.get("ranges", {}))
    output: list[str] = []
    for d, bounds in enumerate(region):
        symbol = by_axis.get(d)
        if isinstance(symbol, str):
            output.append(symbol)
            continue
        if not singleton[d]:
            raise ValueError(
                f"a literal output index fills axis {d + 1} of a region of more than one "
                "element there (§4.3.2)"
            )
        ranges[fresh[d]] = list(bounds)
        output.append(fresh[d])
    return {**node, "output_idx": output, "ranges": ranges}


def _range_axis(node: dict[str, Any], symbol: str) -> str | None:
    bounds = node.get("ranges", {}).get(symbol)
    return bounds.get("from") if isinstance(bounds, dict) else None


def _op(node: Any) -> str | None:
    return node.get("op") if isinstance(node, dict) else None


def _is_const_array(node: Any) -> bool:
    return isinstance(node, dict) and _op(node) == "const" and isinstance(node.get("value"), list)


def lifted_models(models: dict[str, Any]) -> set[str]:
    """The top-level models that are mount edges carrying ``lift_over``."""
    return {
        name
        for name, edge in models.items()
        if isinstance(edge, dict) and "ref" in edge and LIFT_OVER_KEY in edge
    }


def _refuse_lifted_reads(
    component: Any, lifted: frozenset[str], where: str, self_name: str | None
) -> None:
    """Refuse a lifted component that reads another lifted one by name (esm-spec
    §4.7 "Sibling reads"). The rewrite sees one component, so it would leave the
    read on the subscripts of one column, which name no element of the lifted
    variable."""
    from .structural_checks import _model_tree_reference_sites, _update_rules_with_paths

    for _, system, sites, _ in _model_tree_reference_sites(component, where, where, ()):
        own = system.get("subsystems") or {}

        def walk(node: Any, own: Any = own) -> None:
            if isinstance(node, str):
                other, dot, _ = node.partition(".")
                if (
                    dot
                    and other != self_name
                    and other in lifted
                    and other not in own
                    and not any(c.isspace() for c in node)
                ):
                    raise _unsupported(
                        where,
                        f"cannot read {node!r} of the lifted sibling {other!r} by name; "
                        "map it to a parameter with a `variable_map`",
                        path=where,
                    )
            elif isinstance(node, dict) and "op" in node:
                for _, child in iter_child_values(node):
                    walk(child)
                for join in node.get("join") or []:
                    for pair in join.get("on") or []:
                        for key in pair:
                            walk(key)
                    gate = join.get("overlap") or {}
                    for key in [*(gate.get("src_env") or []), *(gate.get("tgt_env") or [])]:
                        walk(key)

        for path, expr, *_ in sites:
            if "/tests[" not in path:
                walk(expr)
        for variable in (system.get("variables") or {}).values():
            walk(variable.get("lb"))
            walk(variable.get("ub"))
            for _, rule in _update_rules_with_paths(variable.get("update")):
                handler = rule.get("handler") or {}
                for field in ("read_vars", "read_params"):
                    for ref in handler.get(field) or []:
                        walk(ref)


def refuse_sibling_reads(models: dict[str, Any], lifted: set[str]) -> None:
    """Refuse a lifted component that reads the bare array of a component that is
    not lifted (esm-spec §4.7 "Sibling reads"): it would stand whole in an
    equation for one element. ``lift_component`` refuses a read of a lifted one."""
    shapes: dict[str, _Variables] = {}
    for name in sorted(lifted):
        component = models[name]
        own = component.get("subsystems") or {}

        def owner(read: str, own: Any = own, name: str = name) -> str | None:
            other, dot, _ = read.partition(".")
            scoped = dot and not any(c.isspace() for c in read)
            return other if scoped and other != name and other not in own else None

        path = f"/models/{name}"
        for _, system in _systems(component):
            for equation in _equations(system):
                for read in _bare_reads(equation.get("rhs"), whole=False):
                    other = owner(read)
                    if other not in models:
                        continue
                    if other not in shapes:
                        shapes[other] = _variable_shapes(models[other], {})
                    if shapes[other].shapes.get(read.partition(".")[2]):
                        raise _unsupported(
                            path,
                            f"cannot read the whole array {read!r} by its bare name; read it "
                            "through `index`, or map it to a parameter with a `variable_map`",
                            path=path,
                        )


def _bare_reads(expr: Any, *, whole: bool) -> Iterator[str]:
    """The names an equation for one element reads without a subscript. ``whole``
    says that the operator around ``expr`` reads it as an array."""
    if isinstance(expr, str):
        if not whole:
            yield expr
        return
    op = _op(expr)
    if op is None:
        return
    args = expr.get("args", [])
    if op == "faq":
        for key in _FAQ_BODY:
            yield from _bare_reads(expr.get(key), whole=False)
    elif op == "index":
        for position, arg in enumerate(args):
            yield from _bare_reads(arg, whole=position == 0)
    elif op == "makearray":
        for value in expr.get("values", []):
            yield from _bare_reads(value, whole=whole)
    else:
        elementwise = op == "broadcast" or op in _SCALAR_OPS
        for arg in args:
            yield from _bare_reads(arg, whole=whole or not elementwise)


def _value_fields(node: dict[str, Any], index_sets: dict[str, Any]) -> Iterator[str]:
    for key in _VALUE_FIELDS:
        if key not in node:
            continue
        value = node[key]
        if (
            node.get("op") == "integral"
            and key in ("lower", "upper")
            and isinstance(value, str)
            and value in index_sets
        ):
            # A named axis is an integral shorthand, not a variable read.
            continue
        yield key


@dataclass
class _Variables:
    names: set[str]
    shapes: dict[str, list[str]]
    index_sets: dict[str, Any]
    #: For an operator model's equations read for one state (esm-spec §6.4,
    #: "Axes of `_var`"): the axes of each name that gains some, in the order its
    #: array has them. Every other name is read on its own axes. ``None`` in a
    #: mounted component, where every variable has the lift axes in front.
    stored: dict[str, list[str]] | None = None
    lift_axes: tuple[str, ...] = ()
    #: Those of ``stored`` that another component declares with some of the lift
    #: axes. ``shapes`` leaves these out, so a gather, which has a subscript for
    #: every axis, stands as authored.
    foreign: frozenset[str] = frozenset()
    # Only this prefix of the output axes has authored gather subscripts.
    placeholder_rank: int | None = None

    def place(self, key: str | None, lifted: list[Any], own: list[Any]) -> list[Any]:
        """One item for each axis of ``key``'s lifted array, in its order, from one
        for each lift axis and one for each axis ``key`` has in the component."""
        if self.stored is None:
            return [*lifted, *own]
        axes = self.stored.get(key)
        if axes is None:
            return own
        shape = self.shapes[key]
        if len(own) != len(shape):
            raise ValueError(f"{key!r} has the axes {shape} here, and is read with {len(own)}")
        added = dict(zip(self.lift_axes, lifted, strict=True))
        mine = list(zip(shape, own, strict=True))
        out = []
        for axis in axes:
            if axis in added:
                out.append(added[axis])
            else:
                out.append(mine.pop(next(i for i, (a, _) in enumerate(mine) if a == axis))[1])
        return out

    def resolve(self, path: tuple[str, ...], name: str) -> str | None:
        for depth in range(len(path), -1, -1):
            scoped = ".".join((*path[:depth], name))
            if scoped in self.names:
                return scoped
        return None

    def span(self, path: tuple[str, ...], expr: Any) -> list[str] | None:
        if isinstance(expr, str):
            name = self.resolve(path, expr)
            return self.shapes.get(name) if name is not None else []
        op = _op(expr)
        if op == "faq":
            axes = [_range_axis(expr, symbol) for symbol in _output(expr)]
            if any(axis is None for axis in axes):
                return None
            return list(dict.fromkeys(axes))
        if op in _SCALAR_OPS or (op == "broadcast" and expr.get("fn") in _SCALAR_OPS):
            axes = []
            for arg in expr.get("args", ()):
                arg_axes = self.span(path, arg)
                if arg_axes is None:
                    return None
                axes.extend(arg_axes)
            return list(dict.fromkeys(axes))
        return []


def _variable_shapes(component: dict[str, Any], index_sets: dict[str, Any]) -> _Variables:
    table = _Variables(set(), {}, index_sets)
    equations = []
    for path, system in _systems(component):
        for name, declaration in _declarations(system).items():
            full_name = ".".join((*path, name))
            table.names.add(full_name)
            if declaration.get("shape") is not None:
                table.shapes[full_name] = declaration["shape"]
        table.names.update(".".join((*path, name)) for name in system.get("species", {}))
        if (placeholder := system.get("placeholder")) is not None:
            # `_var` has a declared shape here (esm-spec §6.4, "Axes of `_var`").
            table.names.add(".".join((*path, "_var")))
            table.shapes[".".join((*path, "_var"))] = placeholder["shape"]
        equations.extend((path, eq) for eq in _equations(system))

    # Infer undeclared shapes through equation chains. A declaration with no
    # defining equation has its scalar shape already, and can feed such a chain.
    unresolved = {}
    for path, eq in equations:
        target = _target(eq.get("lhs"), eq.get("rhs"))
        if target is not None:
            name = table.resolve(path, target[0])
            if name is not None and name not in table.shapes:
                unresolved.setdefault(name, []).append((path, eq["rhs"]))
    for name in table.names - table.shapes.keys() - unresolved.keys():
        table.shapes[name] = []
    while unresolved:
        inferred = {}
        for name, definitions in unresolved.items():
            for path, rhs in definitions:
                shape = table.span(path, rhs)
                if shape is not None:
                    inferred[name] = shape
                    break
        if not inferred:
            break
        table.shapes.update(inferred)
        for name in inferred:
            del unresolved[name]
    table.shapes.update(dict.fromkeys(unresolved, []))
    return table


def _strings(expr: Any) -> Iterator[str]:
    if isinstance(expr, str):
        yield expr
    elif isinstance(expr, list):
        for child in expr:
            yield from _strings(child)
    elif isinstance(expr, dict):
        yield from expr.get("ranges", {})
        for child in expr.values():
            yield from _strings(child)


def _fresh(used: set[str], count: int) -> list[str]:
    prefix = "_p"
    while True:
        names = [f"{prefix}{position}" for position in range(count)]
        if used.isdisjoint(names):
            return names
        prefix = "_" + prefix


def _from_ranges(loops: list[str], axes: list[str]) -> dict[str, Any]:
    return {loop: {"from": axis} for loop, axis in zip(loops, axes, strict=True)}


def _index(name: Any, indices: list[Any]) -> Any:
    if not indices:
        return name
    return {"op": "index", "args": [name, *indices]}


def _faq(output: list[str], ranges: dict[str, Any], expr: Any) -> dict[str, Any]:
    return {"op": "faq", "args": [], "output_idx": output, "ranges": ranges, "expr": expr}


def _add_offset(coordinate: Any, offset: int) -> Any:
    if type(coordinate) is int:
        return coordinate + offset
    return {"op": "+", "args": [coordinate, offset]} if offset else coordinate


def _range_parents(bounds: dict[str, Any], index_sets: dict[str, Any]) -> list[str]:
    axis = index_sets.get(bounds.get("from"), {})
    return bounds.get("of") or (axis.get("of", []) if axis.get("kind") == "ragged" else [])


def _replace_ranges(
    ranges: dict[str, Any],
    substitutions: dict[str, Any],
    index_sets: dict[str, Any],
    where: str,
) -> dict[str, Any]:
    out = {}
    for symbol, bounds in ranges.items():
        if isinstance(bounds, list):
            bounds = _replace_symbols(bounds, substitutions, index_sets, where)
        elif isinstance(bounds, dict):
            parents = _range_parents(bounds, index_sets)
            renamed = [substitutions.get(name, name) for name in parents]
            if any(not isinstance(name, str) for name in renamed):
                raise _unsupported(where, "requires a loop name for a dependent range parent")
            if renamed != parents:
                bounds = {**bounds, "of": renamed}
        out[symbol] = bounds
    return out


def _replace_symbols(
    expr: Any, substitutions: dict[str, Any], index_sets: dict[str, Any], where: str
) -> Any:
    if isinstance(expr, str):
        return substitutions.get(expr, expr)
    if isinstance(expr, list):
        return [_replace_symbols(child, substitutions, index_sets, where) for child in expr]
    if isinstance(expr, dict):
        binders = _tpl_binders(expr)
        nested = {k: v for k, v in substitutions.items() if k not in binders}
        out = dict(expr)
        for key in _value_fields(expr, index_sets):
            out[key] = _replace_symbols(expr[key], nested, index_sets, where)
        if "ranges" in expr:
            out["ranges"] = _replace_ranges(expr["ranges"], nested, index_sets, where)
        return out
    return expr


def _unshadow_loops(
    expr: Any,
    shadow_renames: dict[str, str],
    enclosing: dict[str, str],
    index_sets: dict[str, Any],
    own_renames: dict[str, str] | None = None,
) -> Any:
    """Rename nested binders that would capture a lifted result coordinate."""
    if isinstance(expr, str):
        return enclosing.get(expr, expr)
    if isinstance(expr, list):
        return [_unshadow_loops(child, shadow_renames, enclosing, index_sets) for child in expr]
    if not isinstance(expr, dict):
        return expr

    binders = _tpl_binders(expr)
    local = {key: shadow_renames[key] for key in binders & shadow_renames.keys()}
    if own_renames is not None:
        local = own_renames
    visible = {key: value for key, value in enclosing.items() if key not in binders} | local

    def visit(child: Any) -> Any:
        return _unshadow_loops(child, shadow_renames, visible, index_sets)

    out = dict(expr)
    for key in _value_fields(expr, index_sets):
        out[key] = visit(expr[key])
    if "ranges" in expr:
        ranges = {}
        for symbol, bounds in expr["ranges"].items():
            if isinstance(bounds, list):
                bounds = visit(bounds)
            elif isinstance(bounds, dict):
                parents = _range_parents(bounds, index_sets)
                renamed = visit(parents)
                if renamed != parents:
                    bounds = {**bounds, "of": renamed}
            ranges[local.get(symbol, symbol)] = bounds
        out["ranges"] = ranges
    if "output_idx" in expr:
        out["output_idx"] = [local.get(symbol, symbol) for symbol in expr["output_idx"]]
    if local and "join" in expr:
        # A join can name the node's own range symbols directly. Its other
        # on-columns and all overlap factor names keep their own namespaces.
        joins = []
        for clause in expr["join"]:
            rewritten = dict(clause)
            if "on" in clause:
                rewritten["on"] = [[local.get(key, key) for key in pair] for pair in clause["on"]]
            if "syms" in clause:
                rewritten["syms"] = [local.get(symbol, symbol) for symbol in clause["syms"]]
            joins.append(rewritten)
        out["join"] = joins
    return out


def _preserve_integral_axes(
    node: dict[str, Any],
    lift_loops: list[str],
    index_sets: dict[str, Any],
    extra_used: set[str] | None = None,
) -> dict[str, Any]:
    """Keep an integral's spatial axis even if it shadows a result loop."""
    outputs = set(_output(node))
    conflicting = set()

    def record(expr: dict[str, Any], _path: str) -> None:
        if expr.get("op") == "integral" and expr.get("var") in outputs:
            conflicting.add(expr["var"])

    _walk_json(node, on_obj=record)
    if not conflicting:
        return node
    used = set(_strings(node)) | set(lift_loops) | (extra_used or set())
    fresh = _fresh(used, len(conflicting))
    aliases = dict(zip(sorted(conflicting), fresh, strict=True))
    return _unshadow_loops(node, {}, {}, index_sets, own_renames=aliases)


@dataclass(frozen=True)
class _Variable:
    """A component variable read as an array at the cell (``_Cell.read_array``)."""

    name: str


@dataclass
class _Cell:
    variables: _Variables
    path: tuple[str, ...]
    lift_loops: list[str]
    own_loops: list[str]
    at_axis: dict[str, str]
    where: str
    output_faq: dict[str, Any] | None = None
    #: The variable the equation defines, whose axes the result has.
    target: str | None = None

    def fail(self, reason: str) -> MountLiftError:
        return _unsupported(self.where, reason)

    def at_cell(self, key: str | None, own: list[Any]) -> list[Any]:
        """The subscripts that read ``key`` at the cell and at ``own``."""
        try:
            return self.variables.place(key, self.lift_loops, own)
        except ValueError as why:
            raise self.fail(f"cannot place a subscript: {why}") from None

    def reads_component(self, expr: Any, bound: set[str]) -> bool:
        if isinstance(expr, str):
            return expr not in bound and self.variables.resolve(self.path, expr) is not None
        if isinstance(expr, list):
            return any(self.reads_component(child, bound) for child in expr)
        if isinstance(expr, dict):
            inner = bound | _tpl_binders(expr)
            return any(
                self.reads_component(expr[key], inner)
                for key in _value_fields(expr, self.variables.index_sets)
            )
        return False

    def rewrite(self, expr: Any, bound: set[str]) -> Any:
        if isinstance(expr, str):
            key = self.variables.resolve(self.path, expr) if expr not in bound else None
            if key is None:
                return expr
            axes = self.variables.shapes[key]
            if missing := next((axis for axis in axes if axis not in self.at_axis), None):
                raise self.fail(
                    f"cannot read {expr!r} per cell because the result has no axis {missing!r}"
                )
            return _index(expr, self.at_cell(key, [self.at_axis[axis] for axis in axes]))
        if isinstance(expr, list):
            return [self.rewrite(child, bound) for child in expr]
        op = _op(expr)
        if op == "index":
            args = expr.get("args", [])
            if not args:
                return expr
            base, *subscripts = args
            distributed = self.distribute_index(base, subscripts, bound)
            if distributed is not None:
                return self.rewrite(distributed, bound)
            rewritten = [self.rewrite(subscript, bound) for subscript in subscripts]
            # esm-spec §4.7 item 2: `index(E, s…)` at the cell is `E` with this
            # cell's inputs, indexed on `E`'s own axes. A component variable
            # keeps the direct form `index(v, q…, s…)`.
            read = self.read_array(base, bound)
            if isinstance(read, _Variable) and read.name in self.variables.foreign:
                return {**expr, "args": [read.name, *rewritten]}
            if isinstance(read, _Variable):
                key = self.variables.resolve(self.path, read.name)
                if key == "_var" and len(rewritten) == self.variables.placeholder_rank:
                    for axis in self.variables.shapes[key][len(rewritten) :]:
                        if axis not in self.at_axis:
                            raise self.fail(
                                f"cannot read '_var' without a result loop over {axis!r}"
                            )
                        rewritten.append(self.at_axis[axis])
                return {**expr, "args": [read.name, *self.at_cell(key, rewritten)]}
            return {**expr, "args": [read, *rewritten]}
        if op == "faq":
            return self.nested_faq(expr, bound)
        if op == "makearray":
            return self.nested_makearray(expr, bound)
        if op == "apply_operator":
            raise self.fail("cannot read an unexpanded definition reference per cell")
        if op in {"reshape", "transpose", "concat"}:
            if self.reads_component(expr, bound):
                raise self.fail(f"cannot read {op!r} of a component variable per cell")
            return expr
        if op is None:
            return expr
        if _is_const_array(expr):
            raise self.fail(
                "cannot read an array constant in a value position per cell: the lifted "
                "equation computes one element and nothing says which"
            )
        out = dict(expr)
        inner = bound | _tpl_binders(expr)
        # An elementwise operator reads its operand at the cell; any other
        # operator says itself how it reads an array.
        takes_whole = op != "broadcast" and op not in _SCALAR_OPS
        for key in _value_fields(expr, self.variables.index_sets):
            if takes_whole and key == "args":
                out[key] = [a if _is_const_array(a) else self.rewrite(a, inner) for a in expr[key]]
            else:
                out[key] = self.rewrite(expr[key], inner)
        return out

    def distribute_index(self, base: Any, subscripts: list[Any], bound: set[str]) -> Any:
        """Distribute a full, in-bounds gather over a common named axis frame."""
        if not isinstance(base, dict) or not subscripts or not self.reads_component(base, bound):
            return None

        axes = None
        has_gather = False
        may_change_rank = False

        def project(expr: Any, subs: list[Any], in_branch: bool = False) -> Any:
            nonlocal axes, has_gather, may_change_rank
            if isinstance(expr, str):
                key = self.variables.resolve(self.path, expr) if expr not in bound else None
                if key is None:
                    return expr if expr in bound else None
                shape = self.variables.shapes.get(key)
                if shape is None or expr in self.variables.foreign:
                    return None
                if not shape:
                    return expr
                if len(shape) != len(subs) or (axes is not None and axes != shape):
                    return None
                axes = shape
                return _index(expr, subs)
            if isinstance(expr, (int, float)):
                return expr
            op = _op(expr)
            if op == "index":
                # A projected conditional can skip a gather in an untaken arm.
                if in_branch:
                    return None
                args = expr.get("args", [])
                if not args:
                    return None
                base, *indices = args
                # A full gather of a named array is scalar if each index is scalar.
                if (
                    isinstance(base, str)
                    and self.array_rank(base, bound) == len(indices)
                    and all(project(index, []) is not None for index in indices)
                ):
                    has_gather = True
                    return expr
                return None
            if op == "broadcast":
                op = expr.get("fn")
            if not isinstance(op, str) or op not in scalar_fn_names():
                return None
            args = expr.get("args", [])
            conditional = bool(subs) and op == "ifelse"
            if conditional and len(args) == 3:
                cond, yes, no = (self.array_rank(arg, bound) for arg in args)
                may_change_rank |= cond is None and yes != no
            args = [
                project(arg, subs, in_branch or (conditional and i > 0))
                for i, arg in enumerate(args)
            ]
            if any(arg is None for arg in args):
                return None
            return {"op": op, "args": args}

        projected = project(base, subscripts)
        if projected is None or axes is None:
            return None
        # A scalar condition can select an arm with a different rank.
        if has_gather and may_change_rank:
            return None
        for axis, sub in zip(axes, subscripts, strict=True):
            decl = self.variables.index_sets.get(axis, {})
            if decl.get("kind") != "interval":
                return None
            if type(sub) is int and type(decl.get("size")) is int and 1 <= sub <= decl["size"]:
                continue
            if (
                self.output_faq is None
                or not isinstance(sub, str)
                or sub not in self.own_loops
                or _range_axis(self.output_faq, sub) != axis
            ):
                return None
        return projected

    def array_rank(self, expr: Any, bound: set[str]) -> int | None:
        """The rank of an array-valued expression over its own axes (``None`` for a
        scalar). An elementwise operation's is its operands' largest (§4.3.4 rule 2
        pads the others)."""
        if isinstance(expr, str):
            key = self.variables.resolve(self.path, expr) if expr not in bound else None
            shape = self.variables.shapes.get(key) if key is not None else None
            return len(shape) if shape else None
        op = _op(expr)
        if op is None:
            return None
        args = expr.get("args") or []
        if op == "faq":
            return len(_output(expr)) or None
        if op == "makearray":
            regions = expr.get("regions") or []
            return len(regions[0]) if regions else None
        if op == "index":
            rank = self.array_rank(args[0], bound) if args else None
            rest = None if rank is None else rank - (len(args) - 1)
            return rest if rest and rest > 0 else None
        if op in {"transpose", "concat"}:
            return self.array_rank(args[0], bound) if args else None
        if op == "reshape":
            return len(expr.get("shape") or []) or None
        if op in {"const", "D", "ic", "Pre", "apply_operator"}:
            return None
        ranks = [r for r in (self.array_rank(arg, bound) for arg in args) if r is not None]
        return max(ranks) if ranks else None

    def read_array(self, expr: Any, bound: set[str]) -> Any:
        """An array-valued expression read as an array at the cell (§4.7 item 2):
        the expression with this cell's inputs, over its own axes. A component
        variable is returned as a ``_Variable``, read by the caller at the lift
        coordinates; an array-valued ``faq`` keeps its output loops with its body
        read at the cell; a ``makearray`` keeps its regions with each value read at
        the cell; any other operation keeps its op with each array operand read the
        same way and each scalar one read at the cell. A ``reshape``, ``transpose`` or
        ``concat`` stays refused."""
        if isinstance(expr, str):
            if expr not in bound and self.variables.resolve(self.path, expr) is not None:
                return _Variable(expr)
            return expr
        if not isinstance(expr, dict) or not self.reads_component(expr, bound):
            return expr
        op = _op(expr)
        if op == "faq":
            return self.indexed_faq(expr, bound) if _output(expr) else self.rewrite(expr, bound)
        if op == "index":
            return self.rewrite(expr, bound)
        if op == "apply_operator":
            raise self.fail("cannot read an unexpanded definition reference per cell")
        if op in {"reshape", "transpose", "concat"}:
            # Read at the cell, the operand would read the enclosing lift loop; read
            # over every column, the op's shape, perm or axis would need renumbering.
            raise self.fail(f"cannot read {op!r} of a component variable per cell")
        if op == "makearray":
            return {**expr, "values": [self.array_operand(v, bound) for v in expr["values"]]}
        if "args" in expr:
            return {**expr, "args": [self.array_operand(a, bound) for a in expr["args"]]}
        return expr

    def array_value(self, expr: Any, bound: set[str]) -> Any:
        """``read_array`` as a value: a component variable becomes the array over its
        own axes at the cell, a ``faq`` over its own index sets."""
        read = self.read_array(expr, bound)
        if not isinstance(read, _Variable):
            return read
        key = self.variables.resolve(self.path, read.name)
        shape = self.variables.shapes[key]
        used = set(bound) | set(self.lift_loops) | set(self.own_loops) | {read.name}
        loops = _fresh(used, len(shape))
        return _faq(loops, _from_ranges(loops, shape), _index(read.name, self.at_cell(key, loops)))

    def array_operand(self, expr: Any, bound: set[str]) -> Any:
        """An operand of an array read at the cell: an array one read as an array, a
        scalar one read at the cell."""
        if _is_const_array(expr):
            return expr
        if self.array_rank(expr, bound) is not None:
            return self.array_value(expr, bound)
        return self.rewrite(expr, bound)

    def faq_body(self, node: dict[str, Any], bound: set[str]) -> dict[str, Any]:
        inner = bound | _tpl_binders(node)
        out = dict(node)
        for key in _FAQ_BODY:
            if key in node:
                out[key] = self.rewrite(node[key], inner)
        if "args" in node:
            # Named inputs denote whole arrays. A computed input keeps its output
            # loops and reads the component at this cell, like an indexed FAQ base.
            out["args"] = [
                self.indexed_faq(arg, inner) if _op(arg) == "faq" and _output(arg) else arg
                for arg in node["args"]
            ]
        return out

    def indexed_faq(self, node: dict[str, Any], bound: set[str]) -> dict[str, Any]:
        out = self.faq_body(node, bound)
        inputs = list(out.get("args", ()))

        def collect(expr: Any) -> None:
            if isinstance(expr, list):
                for child in expr:
                    collect(child)
            elif isinstance(expr, dict) and _op(expr) != "faq":
                if _op(expr) == "index":
                    args = expr["args"]
                    if (
                        args
                        and isinstance(args[0], str)
                        and self.reads_lifted(args)
                        and args[0] not in inputs
                    ):
                        inputs.append(args[0])
                for key in _value_fields(expr, self.variables.index_sets):
                    collect(expr[key])

        for key in _FAQ_BODY:
            if key in out:
                collect(out[key])
        out["args"] = inputs
        return out

    def reads_lifted(self, args: list[Any]) -> bool:
        """Whether the ``index`` arguments ``args`` read a lifted variable at the cell."""
        if self.variables.stored is None:
            return args[1 : 1 + len(self.lift_loops)] == self.lift_loops
        return (
            bool(self.lift_loops)
            and self.variables.resolve(self.path, args[0]) in self.variables.stored
            and all(loop in args[1:] for loop in self.lift_loops)
        )

    def prepend_faq(self, node: dict[str, Any], lift_ranges: dict[str, Any]) -> dict[str, Any]:
        used = set(_strings(node)) | set(self.lift_loops)
        # Reuse one rename per shadowing name throughout the body and its operand list.
        names = _fresh(used, len(self.own_loops))
        renames = dict(zip(self.own_loops, names, strict=True))
        scoped = {
            **node,
            **{
                key: _unshadow_loops(node[key], renames, {}, self.variables.index_sets)
                for key in ("args", *_FAQ_BODY)
                if key in node
            },
        }
        return {
            **self.faq_body(scoped, set()),
            "output_idx": self.at_cell(self.target, _output(node)),
            "ranges": {**lift_ranges, **node.get("ranges", {})},
        }

    def gathered_faq(
        self, node: dict[str, Any], substitutions: dict[str, Any], bound: set[str]
    ) -> Any:
        ranges = {
            key: val for key, val in node.get("ranges", {}).items() if key not in substitutions
        }
        ranges = _replace_ranges(ranges, substitutions, self.variables.index_sets, self.where)
        body = {
            key: _replace_symbols(node[key], substitutions, self.variables.index_sets, self.where)
            for key in ("args", *_FAQ_BODY)
            if key in node
        }
        if not ranges and "filter" not in node:
            return self.rewrite(body["expr"], bound)
        return self.faq_body({**node, **body, "ranges": ranges, "output_idx": []}, bound)

    def nested_faq(self, node: dict[str, Any], bound: set[str]) -> Any:
        outputs = _output(node)
        if not outputs:
            return self.faq_body(node, bound)
        substitutions = {}
        for position, symbol in enumerate(outputs):
            if not isinstance(symbol, str):
                continue  # a literal output index: a dimension with no loop to gather
            axis = _range_axis(node, symbol)
            if axis is not None:
                loop = self.at_axis.get(axis)
            elif len(outputs) == len(self.own_loops):
                loop = self.own_loops[position]
            else:
                loop = None
            if loop is None:
                raise self.fail(f"cannot gather output loop {symbol!r} of a nested faq")
            substitutions[symbol] = (
                loop
                if axis is not None
                else self.inline_coordinate(node, symbol, self.position(loop), 1)
            )
        return self.gathered_faq(node, substitutions, bound)

    def position(self, loop: str) -> Any:
        bounds = (self.output_faq or {}).get("ranges", {}).get(loop)
        if isinstance(bounds, list) and len(bounds) in (2, 3) and type(bounds[0]) is int:
            start = bounds[0]
            step = bounds[1] if len(bounds) == 3 else 1
            if type(step) is int and step != 1:
                return _add_offset({"op": "/", "args": [_add_offset(loop, -start), step]}, 1)
            return _add_offset(loop, 1 - start)
        return loop

    def inline_coordinate(
        self, node: dict[str, Any], symbol: str, coordinate: Any, origin: int
    ) -> Any:
        bounds = node.get("ranges", {}).get(symbol)
        if bounds is None or _range_axis(node, symbol) is not None:
            return _add_offset(coordinate, 1 - origin)
        if isinstance(bounds, list) and len(bounds) in (2, 3):
            start = bounds[0]
            step = bounds[1] if len(bounds) == 3 else 1
            if type(start) is int and type(step) is int:
                if step == 1:
                    return _add_offset(coordinate, start - origin)
                position = _add_offset(coordinate, -origin)
                if type(position) is int:
                    return start + step * position
                return _add_offset({"op": "*", "args": [position, step]}, start)
        raise self.fail(f"requires a folded interval for faq output {symbol!r}")

    def nested_makearray(self, node: dict[str, Any], bound: set[str]) -> Any:
        rank = len(self.own_loops)
        # The NumPy interpreter keeps the leading zero cells of a makearray.
        coordinates = [self.position(loop) for loop in self.own_loops]
        result: Any = 0
        for region, value in zip(node["regions"], node["values"], strict=True):
            if len(region) != rank:
                raise self.fail(
                    f"cannot read a nested makearray of rank {len(region)} at rank {rank}"
                )
            tests = []
            for coordinate, (lower, upper) in zip(coordinates, region, strict=True):
                if type(lower) is not int or type(upper) is not int:
                    raise self.fail("requires folded integer bounds for a nested makearray")
                tests.extend(
                    [
                        {"op": ">=", "args": [coordinate, lower]},
                        {"op": "<=", "args": [coordinate, upper]},
                    ]
                )
            if is_empty_region(region):
                continue  # esm-spec §4.3.2: an empty region contributes nothing
            if _op(value) == "faq" and _output(value):
                value = self.region_faq(value, region, coordinates, bound)
            else:
                value = self.rewrite(value, bound)
            if tests:
                test = {"op": "and", "args": tests}
                result = {"op": "ifelse", "args": [test, value, result]}
            else:
                result = value
        return result

    def region_faq(
        self, node: dict[str, Any], region: list[list[int]], coordinates: list[Any], bound: set[str]
    ) -> Any:
        used = set(_strings(node)) | set(self.own_loops) | set(self.lift_loops) | bound
        try:
            node = _cover_region(node, region, _fresh(used, len(region)))
        except ValueError as why:
            raise self.fail(str(why)) from None
        outputs = _output(node)
        substitutions = {}
        for symbol, coordinate, (lower, upper) in zip(outputs, coordinates, region, strict=True):
            # ifelse evaluates both branches in the array interpreter. Use a
            # valid region coordinate there even at cells that discard this
            # value, so a translated gather cannot go out of bounds.
            if lower == upper:
                position = lower
            else:
                position = {
                    "op": "max",
                    "args": [lower, {"op": "min", "args": [coordinate, upper]}],
                }
            substitutions[symbol] = self.inline_coordinate(node, symbol, position, lower)
        return self.gathered_faq(node, substitutions, bound)


def _axis_size(host: dict[str, Any], env: dict[str, int], axis: str) -> Any:
    size = host[axis].get("size")
    return env.get(size, size) if isinstance(size, str) else size


def _lift_makearray(
    rhs: dict[str, Any],
    cell: _Cell,
    axes: list[str],
    sizes: list[Any],
    own_shape: list[str],
) -> dict[str, Any]:
    if None in sizes:
        raise cell.fail("needs a declared size on every lift axis for a makearray right-hand side")
    lift_bounds = [[1, size] for size in sizes]
    lift_ranges = _from_ranges(cell.lift_loops, axes)
    regions = []
    values = []
    # Each sibling region can use the same fresh own loops.
    reserved = set(cell.own_loops)
    for region, value in zip(rhs["regions"], rhs["values"], strict=True):
        if len(region) != len(own_shape):
            raise cell.fail(f"cannot lift a makearray region of rank {len(region)} for {own_shape}")
        regions.append(cell.variables.place(cell.target, lift_bounds, region))
        if is_empty_region(region):
            values.append(0)
        elif isinstance(value, (int, float)):
            values.append(value)
        elif _op(value) == "faq" and _output(value):
            value = _preserve_integral_axes(
                value, cell.lift_loops, cell.variables.index_sets, reserved
            )
            try:
                value = _cover_region(value, region, cell.own_loops)
            except ValueError as why:
                raise cell.fail(str(why)) from None
            outputs = _output(value)
            region_cell = _Cell(
                cell.variables,
                cell.path,
                cell.lift_loops,
                outputs,
                dict(zip(own_shape, outputs, strict=True)),
                cell.where,
                value,
                cell.target,
            )
            values.append(region_cell.prepend_faq(value, lift_ranges))
        else:
            if any(lower != upper or type(lower) is not int for lower, upper in region):
                raise cell.fail("can lift a scalar makearray region only over singleton own axes")
            region_ranges = dict(zip(cell.own_loops, region, strict=True))
            scalar_cell = _Cell(cell.variables, cell.path, cell.lift_loops, [], {}, cell.where)
            values.append(
                _faq(
                    cell.at_cell(cell.target, cell.own_loops),
                    {**lift_ranges, **region_ranges},
                    scalar_cell.rewrite(value, set()),
                )
            )
    return {**rhs, "regions": regions, "values": values}


def _lift_equation(
    equation: dict[str, Any],
    variables: _Variables,
    path: tuple[str, ...],
    axes: list[str],
    sizes: list[Any],
    where: str,
) -> None:
    lhs, rhs = equation["lhs"], equation["rhs"]
    where = f"{where}, equation for {lhs!r}"
    target = _target(lhs, rhs)
    if target is None:
        raise _unsupported(
            where, "requires a variable, an identity indexed definition, D(x), or ic(x)"
        )
    name, kind = target
    qualified = variables.resolve(path, name)
    if qualified is None:
        raise _unsupported(where, f"cannot find variable {name!r} in the component")
    own_shape = variables.shapes[qualified]
    fresh = _fresh(set(_strings(lhs)) | set(_strings(rhs)), len(axes) + len(own_shape))
    lift_loops = fresh[: len(axes)]
    own_loops = fresh[len(axes) :]
    lift_ranges = _from_ranges(lift_loops, axes)
    top_outputs = _output(rhs) if _op(rhs) == "faq" else []
    if top_outputs:
        rhs = _preserve_integral_axes(rhs, lift_loops, variables.index_sets, set(_strings(lhs)))
        top_outputs = _output(rhs)
        if len(top_outputs) != len(own_shape):
            raise _unsupported(where, f"faq output indices do not match shape {own_shape}")
        own_loops = top_outputs
        loop_axes = [
            _range_axis(rhs, symbol) or axis
            for symbol, axis in zip(own_loops, own_shape, strict=True)
        ]
    else:
        loop_axes = own_shape
    if len(set(loop_axes)) != len(loop_axes):
        raise _unsupported(where, f"an index set appears twice in the result shape {own_shape}")
    cell = _Cell(
        variables,
        path,
        lift_loops,
        own_loops,
        dict(zip(loop_axes, own_loops)),
        where,
        rhs if top_outputs else None,
        qualified,
    )

    loops = cell.at_cell(qualified, own_loops)
    ranges = {**lift_ranges, **_from_ranges(own_loops, own_shape)}
    if top_outputs:
        new_rhs = cell.prepend_faq(rhs, lift_ranges)
        ranges = new_rhs["ranges"]
    elif _op(rhs) == "makearray":
        new_rhs = _lift_makearray(rhs, cell, axes, sizes, own_shape)
    else:
        new_rhs = _faq(loops, ranges, cell.rewrite(rhs, set()))
    equation["rhs"] = new_rhs
    if kind == "indexed":
        equation["lhs"] = name
    if kind == "D":
        equation["lhs"] = _faq(
            loops, ranges, {"op": "D", "args": [_index(name, loops)], "wrt": "t"}
        )


def lift_component(
    component: dict[str, Any],
    axes: list[str],
    leaf_index_sets: dict[str, Any],
    host_index_sets: dict[str, Any],
    host_env: dict[str, int],
    where: str,
    lifted_siblings: frozenset[str] = frozenset(),
    self_name: str | None = None,
) -> None:
    """Rewrite one extracted, fully expanded component in place."""
    for axis in axes:
        if axis in leaf_index_sets:
            raise MountLiftError(
                LIFT_OVER_INVALID,
                f"{where}: lift_over names index set {axis!r}, already used by the mounted "
                "component; use index_set_rename or lift over a different axis",
            )
        if axis not in host_index_sets:
            raise MountLiftError(
                UNDEFINED_INDEX_SET,
                f"{where}: lift_over names index set {axis!r}, which the mounting "
                "document does not declare",
            )

    sizes = [_axis_size(host_index_sets, host_env, axis) for axis in axes]
    if lifted_siblings:
        _refuse_lifted_reads(component, lifted_siblings, where, self_name)
    variables = _variable_shapes(component, leaf_index_sets)
    for path, system in _systems(component):
        system.pop("tests", None)
        system.pop("examples", None)
        for events in ("events", "continuous_events", "discrete_events"):
            if system.get(events) is not None:
                raise _unsupported(where, f"cannot lift {events} in system {'.'.join(path)!r}")
        if system.get("reactions"):
            raise _unsupported(where, "cannot lift a reaction system's reactions")
        for name, declaration in _declarations(system).items():
            key = ".".join((*path, name))
            declaration["shape"] = [*axes, *variables.shapes[key]]
            default = declaration.get("default")
            if isinstance(default, list):
                for axis, size in reversed(list(zip(axes, sizes, strict=True))):
                    if type(size) is not int:
                        raise _unsupported(
                            where,
                            f"cannot replicate {key!r}'s array default over {axis!r} "
                            "because its size does not fold to an integer",
                        )
                    default = [deepcopy(default) for _ in range(size)]
                declaration["default"] = default
        if (placeholder := system.get("placeholder")) is not None:
            placeholder["shape"] = [*axes, *placeholder["shape"]]
        for equation in _equations(system):
            _lift_equation(equation, variables, path, axes, sizes, where)
