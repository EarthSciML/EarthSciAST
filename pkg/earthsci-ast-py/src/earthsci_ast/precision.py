"""Declared working precision of ESM variables (esm-spec §11.3)."""

from __future__ import annotations

from collections.abc import Iterable, Iterator, Mapping
from typing import TYPE_CHECKING, Any, Literal, NamedTuple

import numpy as np

from .classification import in_left_hand_frame
from .error_handling import (
    FLOAT32_UNSUPPORTED,
    KEY_PRECISION_INSUFFICIENT,
    MIXED_ELEMENT_TYPE,
    TOLERANCE_BELOW_WORKING_PRECISION,
)
from .errors import SimulationError
from .esm_types import EsmFile, Expr, ExprNode, Model, ModelVariable, ReactionSystem
from .expr_walk import _operator_nodes, iter_children, loop_symbols
from .json_walk import pointer_token
from .op_registry import unary_elementary
from .solver import _declared_minor

if TYPE_CHECKING:
    from .flatten import FlattenedSystem

# The first esm version at which a root that declares no `domain.element_type`
# leaves its precision unspecified (esm-spec §11.3.3). An older root that omits
# it declares binary64.
UNSPECIFIED_PRECISION_SINCE = (2, 4)


def _omitted_precision(version: str | None) -> Literal["Float64", "unspecified"]:
    parts = _declared_minor({"esm": version})
    return "Float64" if parts is None or parts < UNSPECIFIED_PRECISION_SINCE else "unspecified"


def precision_source(document: EsmFile, variable: ModelVariable | None = None) -> str:
    """Return the declared element type, or `unspecified` for eligible omission.

    Pass no variable to query the document default (also used by species and
    reaction-system parameters).
    """
    if variable is not None and variable.element_type is not None:
        return variable.element_type
    if document.domain is not None and document.domain.element_type is not None:
        return document.domain.element_type
    return _omitted_precision(document.esm)


def unspecified_keys(document: EsmFile) -> list[tuple[str, str]]:
    """``(pointer, message)`` for every unspecified variable used directly as
    an operand of ``==`` / ``!=`` or as a ``join.on`` key (esm-spec §11.3.3 P8).

    Empty unless the document's own precision is unspecified. An indexed read
    is its array; a loop or binder symbol is not a variable.
    """
    if precision_source(document) != "unspecified":
        return []
    unspecified: dict[str, bool] = {}
    expressions: list[tuple[str, str, Any]] = []

    def equations(scope: str, pointer: str, block: str, eqs) -> None:
        for i, eq in enumerate(eqs or []):
            at = f"{pointer}/{block}/{i}"
            expressions.append((scope, f"{at}/lhs", eq.lhs))
            expressions.append((scope, f"{at}/rhs", in_left_hand_frame(eq.lhs, eq.rhs)))

    def model(scope: str, pointer: str, m: Model) -> None:
        for name, var in m.variables.items():
            unspecified[f"{scope}.{name}"] = var.element_type is None
        equations(scope, pointer, "equations", m.equations)
        equations(scope, pointer, "initialization_equations", m.initialization_equations)
        for key, sub in (m.subsystems or {}).items():
            if isinstance(sub, Model):
                model(f"{scope}.{key}", f"{pointer}/subsystems/{pointer_token(key)}", sub)

    def reaction_system(scope: str, pointer: str, rs: ReactionSystem) -> None:
        for entry in list(rs.species) + list(rs.parameters):
            unspecified[f"{scope}.{entry.name}"] = True
        for i, reaction in enumerate(rs.reactions):
            expressions.append((scope, f"{pointer}/reactions/{i}/rate", reaction.rate_constant))
        equations(scope, pointer, "constraint_equations", rs.constraint_equations)
        for key, sub in (rs.subsystems or {}).items():
            if isinstance(sub, ReactionSystem):
                reaction_system(f"{scope}.{key}", f"{pointer}/subsystems/{pointer_token(key)}", sub)

    for name, m in (document.models or {}).items():
        if isinstance(m, Model):
            model(name, f"/models/{pointer_token(name)}", m)
    for name, rs in (document.reaction_systems or {}).items():
        if isinstance(rs, ReactionSystem):
            reaction_system(name, f"/reaction_systems/{pointer_token(name)}", rs)

    sites: list[tuple[str, str]] = []
    keyless: set[int] = set()
    for scope, pointer, expr in expressions:

        def found(key: str, op: str, scope=scope, pointer=pointer) -> None:
            for variable in (f"{scope}.{key}", key):
                if variable in unspecified:
                    if unspecified[variable]:
                        sites.append(
                            (
                                pointer,
                                f"{variable} has unspecified precision in {op} at {pointer}",
                            )
                        )
                    return

        _visit_keys(expr, [], found, keyless)
    return sites


def _visit_keys(expr: Any, bound: list[str], found, keyless: set[int]) -> bool:
    """Report every key ``expr`` compares to ``found``, and return whether it has
    an equality or a ``join``. ``keyless`` holds the nodes with neither, which
    have none wherever they occur."""
    if not isinstance(expr, ExprNode) or id(expr) in keyless:
        return False
    has_keys = expr.op in ("==", "!=") or bool(expr.join)
    outer = len(bound)
    bound.extend((expr.ranges or {}).keys())
    bound.extend(i for i in (expr.output_idx or []) if isinstance(i, str))
    if isinstance(expr.var, str):
        bound.append(expr.var)
    if expr.op in ("==", "!="):
        for arg in expr.args:
            while isinstance(arg, ExprNode) and arg.op == "index" and arg.args:
                arg = arg.args[0]
            if isinstance(arg, str) and arg not in bound:
                found(arg, expr.op)
    for clause in expr.join or []:
        for pair in clause.get("on") or []:
            for name in pair:
                found(name, "join.on")
    for child in iter_children(expr):
        has_keys |= _visit_keys(child, bound, found, keyless)
    del bound[outer:]
    if not has_keys:
        keyless.add(id(expr))
    return has_keys


# --------------------------------------------------------------------------- #
# Evaluation in the declared precisions (esm-spec §11.3.1)
# --------------------------------------------------------------------------- #

#: The least relative tolerance an integrator can keep on a binary32 state
#: (esm-spec §11.3.2).
FLOAT32_RELTOL_FLOOR = 2.0**-22
#: The greatest integer up to which binary32 holds every integer.
FLOAT32_EXACT_INTEGERS = 2**24

COMPARISONS = frozenset(("==", "!=", "<", "<=", ">", ">="))
#: Their result is an exact 0 or 1, which has the precision of what reads it.
PREDICATES = COMPARISONS | {"and", "or", "not"}


class PrecisionError(SimulationError):
    """A document that cannot be evaluated in the precisions it declares."""

    def __init__(self, code: str, message: str) -> None:
        self.code = code
        super().__init__(f"{code}: {message}")


class Float32UnsupportedError(PrecisionError):
    """A construct that would be computed in another precision than the binary32
    it is declared in (CONFORMANCE_SPEC §5.18.2, ``float32_unsupported``)."""

    code = FLOAT32_UNSUPPORTED

    def __init__(self, message: str) -> None:
        super().__init__(FLOAT32_UNSUPPORTED, message)


def effective_element_types(flat: FlattenedSystem) -> dict[str, str]:
    """The effective ``element_type`` of each variable, by flattened name: its own,
    else the document's. Empty when every variable is binary64."""
    document = _document_type(flat)
    tables = (flat.state_variables, flat.observed_variables, flat.parameters)
    found = {
        name: getattr(variable, "element_type", None) or document
        for table in tables
        for name, variable in table.items()
    }
    return found if "Float32" in found.values() else {}


def _document_type(flat: FlattenedSystem) -> str:
    return getattr(getattr(flat, "domain", None), "element_type", None) or "Float64"


class _Source(NamedTuple):
    element_type: str
    variable: str


class PrecisionRules:
    """The precision each expression of one system is evaluated in, from the
    ``types`` :func:`effective_element_types` gives."""

    def __init__(self, types: Mapping[str, str]) -> None:
        self.types = types
        # An expression is kept so that its identity stays its own.
        self._found: dict[int, tuple[ExprNode, _Source | None, _Source | None]] = {}

    def of(self, e: Expr) -> str | None:
        """The precision ``e`` has, or ``None`` when it has that of what reads it.
        Raises ``mixed_element_type`` for operands that differ."""
        source = self._source(e) if self.types else None
        return source and source.element_type

    def of_operands(self, e: ExprNode) -> str | None:
        """The precision the operands of ``e`` agree on, or ``None`` when none of
        them has one."""
        if not self.types:
            return None
        self._source(e)
        source = self._found[id(e)][2]
        return source and source.element_type

    def _source(self, e: Expr) -> _Source | None:
        if isinstance(e, str) and e in self.types:
            return _Source(self.types[e], e)
        if not isinstance(e, ExprNode):
            return None
        if id(e) not in self._found:
            operands: _Source | None = None
            for child in iter_children(e):
                source = self._source(child)
                if operands is None:
                    operands = source
                elif source is not None and source.element_type != operands.element_type:
                    raise _mixed(f"operator '{e.op}'", operands, source)
            whole = None if e.op in PREDICATES else operands
            self._found[id(e)] = (e, whole, operands)
        return self._found[id(e)][1]

    def check_equation(self, target: str, definition: Expr) -> None:
        """Raise ``mixed_element_type`` unless ``definition`` has the precision of
        the variable ``target``."""
        source = self._source(definition) if self.types else None
        held = self.types.get(target)
        if source is not None and held is not None and source.element_type != held:
            raise _mixed("an equation", _Source(held, target), source)


def _mixed(where: str, x: _Source, y: _Source) -> PrecisionError:
    return PrecisionError(
        MIXED_ELEMENT_TYPE,
        f"{where} mixes element types: '{x.variable}' is {x.element_type} and '{y.variable}' is "
        f"{y.element_type}. Give the operands and the destination one element type; a comparison "
        "of two values of one type can be used in either (esm-spec §11.3.1)",
    )


def check_precisions(flat: FlattenedSystem) -> None:
    """Refuse a system that cannot be evaluated in its declared precisions,
    whatever its data is: one that mixes them, that has a subscript binary32
    cannot count to, or a derived index set that needs binary32 arithmetic."""
    types = effective_element_types(flat)
    if not types:
        return
    rules = PrecisionRules(types)
    if _document_type(flat) == "Float32":
        for name, size in _extents(flat).items():
            if size > FLOAT32_EXACT_INTEGERS:
                raise Float32UnsupportedError(
                    f"the index set '{name}' has {size} members, and binary32 counts exactly to "
                    f"{FLOAT32_EXACT_INTEGERS} (CONFORMANCE_SPEC §5.18.1)"
                )
    subscripts = _SubscriptRanges(rules, _extents(flat))
    for target, sides in _definitions(flat):
        for side in sides:
            rules.of(side)
        if target is not None:
            rules.check_equation(target, sides[-1])
        for side in sides:
            subscripts.check(side, types.get(target or "", _document_type(flat)))
    _refuse_binary32_producers(flat, rules)


def check_subscripts(flat: FlattenedSystem, expressions: Iterable[tuple[Expr, str]]) -> None:
    """Refuse one of ``expressions``, which are not equations of ``flat``, that has a
    subscript binary32 cannot count to. Each is given with the element type it has
    when it reads nothing that has one."""
    types = effective_element_types(flat)
    if not types:
        return
    rules = PrecisionRules(types)
    subscripts = _SubscriptRanges(rules, _extents(flat))
    for expression, element_type in expressions:
        subscripts.check(expression, rules.of(expression) or element_type)


def _definitions(flat: FlattenedSystem) -> Iterator[tuple[str | None, list[Expr]]]:
    """The variable each equation defines, where it is one, and its expressions:
    the right-hand side last."""
    for eq in (*flat.equations, *(flat.initialization_equations or ())):
        yield _defined(eq.lhs), [eq.lhs, eq.rhs]
    for target, definition in flat.field_ics:
        yield target, [definition]


def _defined(lhs: Expr) -> str | None:
    """The variable of ``x``, ``x[i]``, ``D(x)``, ``D(x[i])`` or a ``faq`` of one."""
    while isinstance(lhs, ExprNode):
        if lhs.op == "faq" and lhs.expr is not None:
            lhs = lhs.expr
        elif lhs.op in ("D", "ic", "index") and lhs.args:
            lhs = lhs.args[0]
        else:
            return None
    return lhs if isinstance(lhs, str) else None


def _extents(flat: FlattenedSystem) -> dict[str, int]:
    """The size of each index set the document gives one."""
    found = {}
    for name, entry in (flat.index_sets or {}).items():
        size = entry.get("size")
        if entry.get("kind") == "categorical" and entry.get("members") is not None:
            size = len(entry["members"])
        if isinstance(size, int):
            found[name] = size
    return found


# --------------------------------------------------------------------------- #
# Subscripts
# --------------------------------------------------------------------------- #

_Interval = tuple[float, float]


class _SubscriptRanges:
    """Finds a subscript that is evaluated in binary32 and can pass the integers
    binary32 holds, by interval arithmetic over the ranges of the loops. What
    reads anything else than a loop index has no range (CONFORMANCE_SPEC
    §5.18.1)."""

    def __init__(self, rules: PrecisionRules, extents: Mapping[str, int]) -> None:
        self._rules = rules
        self._extents = extents
        self._seen: set[tuple[Any, ...]] = set()

    def check(
        self, e: Expr, element_type: str, loops: Mapping[str, _Interval | None] | None = None
    ) -> None:
        """Raise ``float32_unsupported`` for a subscript of ``e``, which is evaluated
        in ``element_type`` inside ``loops``."""
        if not isinstance(e, ExprNode):
            return
        loops = loops or {}
        key = (id(e), element_type, tuple(sorted(loops.items(), key=lambda item: item[0])))
        if key in self._seen:
            return
        self._seen.add(key)
        if e.op in PREDICATES:
            element_type = self._rules.of_operands(e) or element_type
        if e.ranges:
            bound = {name: self._loop(spec) for name, spec in e.ranges.items()}
            if any(found is not None and found[0] > found[1] for found in bound.values()):
                return  # An empty loop evaluates nothing.
            loops = {**loops, **bound}
        if e.op == "index":
            for subscript in e.args[1:]:
                self._range(subscript, element_type, loops)
        for child in iter_children(e):
            self.check(child, element_type, loops)

    def _loop(self, spec: Any) -> _Interval | None:
        if isinstance(spec, Mapping):
            size = self._extents.get(str(spec.get("from")))
            return None if size is None or spec.get("of") else (1, size)
        if not isinstance(spec, (list, tuple)) or not all(type(n) is int for n in spec):
            return None
        start, stop, step = spec[0], spec[-1], spec[1] if len(spec) == 3 else 1
        return (start, stop) if step > 0 else (stop, start)

    def _range(
        self, e: Expr, element_type: str, loops: Mapping[str, _Interval | None]
    ) -> _Interval | None:
        if isinstance(e, str):
            found = loops.get(e)
        elif isinstance(e, ExprNode):
            if e.op in PREDICATES:
                element_type = self._rules.of_operands(e) or element_type
            args = [self._range(arg, element_type, loops) for arg in e.args]
            # A sum is computed from left to right, and every partial one counts.
            for count in range(2, len(args)):
                if e.op in ("+", "*", "-"):
                    self._limit(e, _interval_of(e.op, args[:count]), element_type)
            found = _interval_of(e.op, args)
        else:
            found = (float(e), float(e)) if isinstance(e, (int, float)) else None
        self._limit(e, found, element_type)
        return found

    def _limit(self, e: Expr, found: _Interval | None, element_type: str) -> None:
        if found is None or element_type != "Float32":
            return
        if max(map(abs, found)) > FLOAT32_EXACT_INTEGERS:
            raise Float32UnsupportedError(
                f"the index expression `{e}` is evaluated in binary32 and "
                f"reaches past {FLOAT32_EXACT_INTEGERS}, up to which binary32 counts exactly "
                "(CONFORMANCE_SPEC §5.18.1)"
            )


def _interval_of(op: str, args: list[_Interval | None]) -> _Interval | None:
    """The values ``op`` takes on operands in ``args``."""
    held = [arg for arg in args if arg is not None]
    if op == "ifelse":
        held = held if None not in args[1:] else []
        held = held[-2:]
    elif len(held) != len(args):
        return None
    if not held:
        return None
    if op == "ifelse":
        return min(low for low, _ in held), max(high for _, high in held)
    if op in ("min", "max"):
        choose = min if op == "min" else max
        return choose(low for low, _ in held), choose(high for _, high in held)
    low, high = held[0]
    if len(held) == 1:
        if op in ("-", "neg"):
            return -high, -low
        if op in ("floor", "ceil"):
            rounded = np.floor if op == "floor" else np.ceil
            return float(rounded(low)), float(rounded(high))
        if op == "abs":
            ends = sorted((abs(low), abs(high)))
            return (0.0 if low <= 0 <= high else ends[0]), ends[1]
        return (low, high) if op in ("+", "*") else None
    for a, b in held[1:]:
        if op == "+":
            low, high = low + a, high + b
        elif op == "-":
            low, high = low - b, high - a
        elif op == "*" or (op == "/" and (a > 0 or b < 0)):
            ends = [x * y if op == "*" else x / y for x in (low, high) for y in (a, b)]
            low, high = min(ends), max(ends)
        else:
            return None
    return low, high


# --------------------------------------------------------------------------- #
# Derived index sets
# --------------------------------------------------------------------------- #

#: Operators whose result can be rounded.
_ROUNDED = frozenset(("+", "-", "*", "/", "^", "atan2")) | (
    unary_elementary() - {"floor", "ceil", "abs", "sign"}
)


def read_by_derived_sets(flat: FlattenedSystem) -> tuple[frozenset[str], list[Expr]]:
    """Every name that the producers of the derived index sets read, directly or
    through other variables, and the expressions that read them. A producer is
    evaluated once, when the Problem is built."""
    definitions = {eq.lhs: eq.rhs for eq in flat.equations if isinstance(eq.lhs, str)}
    pending: list[Expr] = [
        node
        for eq in flat.equations
        for node in _operator_nodes(eq.rhs, set())
        if node.op == "faq" and node.distinct
    ]
    names: set[str] = set()
    expressions = []
    while pending:
        expressions.append(pending.pop())
        found = _referenced(expressions[-1]) - names
        names |= found
        pending += [definitions[name] for name in found if name in definitions]
    return frozenset(names), expressions


def _referenced(e: Expr) -> set[str]:
    from .system_resolution import _expr_referenced_names

    return _expr_referenced_names(e)


def _refuse_binary32_producers(flat: FlattenedSystem, rules: PrecisionRules) -> None:
    """The members of a derived index set are found in binary64. Refuse a producer
    that computes with binary32 values: exact copies of them are all it may read."""
    for expression in read_by_derived_sets(flat)[1]:
        for node in _operator_nodes(expression, set()):
            sums = node.op == "faq" and not node.distinct and _folds_a_sum(node)
            if (node.op in _ROUNDED or sums) and rules.of(node) == "Float32":
                raise Float32UnsupportedError(
                    f"a derived index set depends on the binary32 arithmetic of a '{node.op}', "
                    "and its members are found in binary64 (CONFORMANCE_SPEC §5.18.2)"
                )


def _folds_a_sum(node: ExprNode) -> bool:
    from .numpy_interpreter import _resolve_semiring

    contracted = set(node.ranges or {}) - {s for s in node.output_idx or [] if isinstance(s, str)}
    return bool(contracted) and _resolve_semiring(node)[0] in ("+", "*")


# --------------------------------------------------------------------------- #
# Keys
# --------------------------------------------------------------------------- #


def binary32_keys(flat: FlattenedSystem, types: Mapping[str, str]) -> frozenset[str]:
    """The binary32 variables whose value reaches an equality or a join key of a
    system (esm-spec §11.3.3 P8)."""
    return binary32_keys_of((side for _, sides in _definitions(flat) for side in sides), types)


def binary32_keys_of(expressions: Iterable[Expr], types: Mapping[str, str]) -> frozenset[str]:
    """:func:`binary32_keys` of some expressions over flattened names."""
    from .numpy_interpreter import _scoped_array_name

    if not types:
        return frozenset()
    names: set[str] = set()
    seen: set[int] = set()
    scope = {name: name for name in types}
    for expression in expressions:
        for node in _operator_nodes(expression, seen):
            if node.op in ("==", "!="):
                names.update(*(_key_reads(arg, frozenset()) for arg in node.args))
            for clause in node.join or []:
                for pair in clause.get("on") or []:
                    columns = (_scoped_array_name(name, scope) for name in pair)
                    names.update(name for name in columns if name is not None)
    return frozenset(name for name in names if types.get(name) == "Float32")


def _key_reads(e: Expr, bound: frozenset[str]) -> Iterator[str]:
    """The names an operand of an equality reads, but for those inside a comparison
    or a logical operator, which gives an exact flag, and those it binds."""
    if isinstance(e, str):
        if e not in bound:
            yield e
    elif isinstance(e, ExprNode) and e.op not in PREDICATES:
        bound = bound.union(loop_symbols(e))
        for child in iter_children(e):
            yield from _key_reads(child, bound)


def refuse_inexact_key(name: str, values: Any) -> None:
    """Refuse ``values`` of the binary32 key ``name`` that binary32 cannot hold: two
    keys that differ could become one."""
    lost = first_inexact(values)
    if lost is not None:
        raise PrecisionError(
            KEY_PRECISION_INSUFFICIENT,
            f"'{name}' is binary32 and is used as a key, and its data holds {lost!r}, which "
            f"binary32 cannot represent (it would be {rounded(lost)!r}); declare the key "
            '"Float64" (esm-spec §11.3.3)',
        )


def first_inexact(values: Any) -> float | None:
    """The first of ``values`` that binary32 cannot hold."""
    held = np.asarray(values, dtype=float)
    inexact = held[np.isfinite(held) & (rounded(held) != held)]
    return float(inexact[0]) if inexact.size else None


# --------------------------------------------------------------------------- #
# Values
# --------------------------------------------------------------------------- #


def rounded(values: Any) -> Any:
    """``values`` rounded to binary32, in binary64."""
    with np.errstate(over="ignore", under="ignore"):
        found = np.asarray(values, dtype=float).astype(np.float32).astype(float)
    return found if isinstance(values, np.ndarray) else float(found)


def round_declared(
    values: dict[str, Any], types: Mapping[str, str], aliases: Mapping[str, str]
) -> None:
    """Round the entries of ``values`` that hold a binary32 variable. ``aliases`` maps
    another name of a variable to its own."""
    for name, value in values.items():
        if types.get(aliases.get(name, name)) == "Float32":
            values[name] = rounded(value)


def refuse_tolerance(reltol: float, source: str, states: Iterable[str]) -> None:
    """Refuse the relative tolerance ``source`` sets if one of ``states`` is binary32
    and cannot be integrated to it (esm-spec §11.3.2)."""
    name = next(iter(states), None)
    if name is not None and reltol < FLOAT32_RELTOL_FLOOR:
        raise PrecisionError(
            TOLERANCE_BELOW_WORKING_PRECISION,
            f"{source} sets the relative tolerance {reltol}, below {FLOAT32_RELTOL_FLOOR}, the "
            f"least one for a binary32 state such as '{name}' (esm-spec §11.3.2)",
        )
