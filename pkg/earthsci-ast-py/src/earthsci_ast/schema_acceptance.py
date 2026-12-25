"""A yes/no reading of the bundled JSON Schema, for the documents that pass it.

:mod:`jsonschema` interprets a schema: at every instance node it builds
validators, resolves ``$ref`` s and collects errors. A document that is valid
needs none of that, only the verdict. :func:`compile_schema` turns a schema into
nested Python predicates that give the same verdict, and :func:`schema_errors`
asks ``jsonschema`` for the errors only when the predicate says there are some,
so every diagnostic is ``jsonschema``'s own.

``esm-schema.json`` stays the single definition. The predicates are derived from
it on first use, and nothing about the ``.esm`` format is written here. A
subschema that uses a keyword this module does not compile is handed whole to
``jsonschema``, so an addition to the schema can make a check slower but not
different. ``tests/test_schema_acceptance.py`` compares the two on the fixture
corpus and on mutations of it.
"""

from __future__ import annotations

import re
from collections.abc import Callable, Mapping
from contextvars import ContextVar
from functools import lru_cache
from numbers import Number
from typing import Any
from urllib.parse import unquote

import jsonschema

__all__ = ["accepts", "compile_schema", "require_valid", "schema_errors"]

Check = Callable[[Any], bool]

#: The objects the running :func:`accepts` has accepted, each with the predicate
#: that did. The document keeps them alive, so an id names one object.
_ACCEPTED: ContextVar[set[tuple[int, int]] | None] = ContextVar("accepted", default=None)

_Validator = jsonschema.Draft202012Validator

#: Keywords the compiled predicates read.
_COMPILED = frozenset(
    {
        "$ref",
        "additionalProperties",
        "allOf",
        "anyOf",
        "const",
        "contains",
        "dependentRequired",
        "else",
        "enum",
        "exclusiveMaximum",
        "exclusiveMinimum",
        "if",
        "items",
        "maxItems",
        "maxLength",
        "maxProperties",
        "maximum",
        "minItems",
        "minLength",
        "minProperties",
        "minimum",
        "not",
        "oneOf",
        "pattern",
        "properties",
        "propertyNames",
        "required",
        "then",
        "type",
    }
)
#: Keywords ``jsonschema`` validates and this module does not compile. ``format``
#: is only an annotation to a validator that has no format checker. The rest
#: are not validators of their own: they change how a neighbour is read, or
#: how a ``$ref`` below them resolves.
_DELEGATED = (frozenset(_Validator.VALIDATORS) - _COMPILED - {"format"}) | {
    "$anchor",
    "$dynamicAnchor",
    "$id",
    "maxContains",
    "minContains",
}


def _is_object(x: Any) -> bool:
    return isinstance(x, dict)


def _is_array(x: Any) -> bool:
    return isinstance(x, list)


def _is_string(x: Any) -> bool:
    return isinstance(x, str)


def _is_number(x: Any) -> bool:
    return isinstance(x, Number) and not isinstance(x, bool)


def _is_integer(x: Any) -> bool:
    if isinstance(x, int):
        return not isinstance(x, bool)
    return isinstance(x, float) and x.is_integer()


def _is_boolean(x: Any) -> bool:
    return isinstance(x, bool)


def _is_null(x: Any) -> bool:
    return x is None


_TYPE_CHECKS: dict[str, Check] = {
    "array": _is_array,
    "boolean": _is_boolean,
    "integer": _is_integer,
    "null": _is_null,
    "number": _is_number,
    "object": _is_object,
    "string": _is_string,
}

_JSON_TYPES = frozenset(_TYPE_CHECKS)

#: The JSON types an instance of each class ``json.loads`` produces can have.
_TYPES_OF_CLASS: dict[type, frozenset[str]] = {
    dict: frozenset({"object"}),
    list: frozenset({"array"}),
    str: frozenset({"string"}),
    bool: frozenset({"boolean"}),
    int: frozenset({"number", "integer"}),
    float: frozenset({"number", "integer"}),
    type(None): frozenset({"null"}),
}


def _always(_x: Any) -> bool:
    return True


def _never(_x: Any) -> bool:
    return False


def _conjunction(checks: list[Check]) -> Check:
    checks = [c for c in checks if c is not _always]
    if not checks:
        return _always
    if len(checks) == 1:
        return checks[0]
    if len(checks) == 2:
        first, second = checks
        return lambda x: first(x) and second(x)
    parts = tuple(checks)

    def check(x: Any) -> bool:
        for part in parts:
            if not part(x):
                return False
        return True

    return check


def _where(applies: Check, check: Check) -> Check:
    """``check``, for the instances it ``applies`` to; any other passes."""
    return lambda x: not applies(x) or check(x)


def _equals(constant: Any) -> Check | None:
    """Equality with a scalar ``const`` / ``enum`` member as ``jsonschema`` reads
    it: ``true`` is not ``1``. ``None`` for a constant that is not a scalar."""
    if isinstance(constant, bool) or constant is None:
        return lambda x: x is constant
    if isinstance(constant, (int, float, str)):
        return lambda x: not isinstance(x, bool) and bool(x == constant)
    return None


class _Compiler:
    """Predicates for the subschemas of one root schema."""

    def __init__(self, root: Mapping[str, Any]):
        self.root = root
        self.validator = _Validator(root)
        self.refs: dict[str, Check] = {}

    # -- entry points -------------------------------------------------------

    def compile_root(self) -> Check:
        # The root's own ``$id`` is the base its ``#/`` references already have.
        return self.compile({k: v for k, v in self.root.items() if k != "$id"})

    def compile(self, schema: Any) -> Check:
        if schema is True:
            return _always
        if schema is False:
            return _never
        if not _DELEGATED.isdisjoint(schema) or not self._understands(schema):
            return self._delegate(schema)
        return self._keywords(schema)

    def _understands(self, schema: Mapping[str, Any]) -> bool:
        """Whether every value of a compiled keyword has a form compiled here."""
        ref = schema.get("$ref", "#/")
        constants = [*schema.get("enum", ()), *([schema["const"]] if "const" in schema else ())]
        return ref.startswith("#/") and all(_equals(c) is not None for c in constants)

    def _delegate(self, schema: Mapping[str, Any]) -> Check:
        return self.validator.evolve(schema=schema).is_valid

    # -- one schema object --------------------------------------------------

    def _keywords(self, schema: Mapping[str, Any]) -> Check:
        checks: list[Check] = []
        if "$ref" in schema:
            checks.append(self._ref(schema["$ref"]))
        if "type" in schema:
            checks.append(self._type(schema["type"]))
        if "const" in schema:
            checks.append(self._one_of_constants([schema["const"]]))
        if "enum" in schema:
            checks.append(self._one_of_constants(schema["enum"]))
        for applies, check in (
            (_is_string, self._string(schema)),
            (_is_number, self._number(schema)),
            (_is_array, self._array(schema)),
            (_is_object, self._object(schema)),
        ):
            if check is _always:
                continue
            checks.append(
                check
                if any(schema.get("type") == t and c is applies for t, c in _TYPE_CHECKS.items())
                else _where(applies, check)
            )
        if "not" in schema:
            negated = self.compile(schema["not"])
            checks.append(lambda x: not negated(x))
        if "anyOf" in schema:
            branches = tuple(self.compile(s) for s in schema["anyOf"])
            checks.append(lambda x: any(branch(x) for branch in branches))
        if "oneOf" in schema:
            checks.append(self._one_of(schema["oneOf"]))
        if "if" in schema:
            checks.append(self._conditional(schema))
        if "allOf" in schema:
            checks.append(self._all_of(schema["allOf"]))
        return _conjunction(checks)

    def _ref(self, ref: str) -> Check:
        """The predicate a local ``$ref`` names, compiled once. A reference met
        while its own target is being compiled looks the finished one up."""
        if ref not in self.refs:
            refs = self.refs
            refs[ref] = lambda x: refs[ref](x)
            refs[ref] = self._once_per_object(self.compile(self._resolve(ref)))
        return self.refs[ref]

    @staticmethod
    def _once_per_object(check: Check) -> Check:
        """``check``, skipped for an object it already accepted in the running
        :func:`accepts`: a document can hold one object at many places."""

        def checked(x: Any) -> bool:
            accepted = _ACCEPTED.get() if isinstance(x, dict) else None
            if accepted is None:
                return check(x)
            key = (id(x), id(check))
            if key in accepted:
                return True
            if not check(x):
                return False
            accepted.add(key)
            return True

        return checked

    def _resolve(self, ref: str) -> Any:
        target: Any = self.root
        for token in unquote(ref[2:]).split("/"):
            if isinstance(target, list):
                target = target[int(token)]
                continue
            target = target[token.replace("~1", "/").replace("~0", "~")]
        return target

    def _type(self, types: str | list[str]) -> Check:
        if isinstance(types, str):
            return _TYPE_CHECKS[types]
        checks = tuple(_TYPE_CHECKS[t] for t in types)
        return lambda x: any(check(x) for check in checks)

    def _one_of_constants(self, constants: list[Any]) -> Check:
        if all(isinstance(c, str) for c in constants):
            allowed = frozenset(constants)
            return lambda x: isinstance(x, str) and x in allowed
        checks = tuple(c for c in map(_equals, constants) if c is not None)
        return lambda x: any(check(x) for check in checks)

    # -- keywords that apply to one instance type ----------------------------

    def _string(self, schema: Mapping[str, Any]) -> Check:
        checks: list[Check] = []
        if "minLength" in schema:
            shortest = schema["minLength"]
            checks.append(lambda x: len(x) >= shortest)
        if "maxLength" in schema:
            longest = schema["maxLength"]
            checks.append(lambda x: len(x) <= longest)
        if "pattern" in schema:
            search = lru_cache(maxsize=1024)(re.compile(schema["pattern"]).search)
            checks.append(lambda x: search(x) is not None)
        return _conjunction(checks)

    def _number(self, schema: Mapping[str, Any]) -> Check:
        # Each limit is the negation of the failure, which is what a NaN passes.
        checks: list[Check] = []
        if "minimum" in schema:
            least = schema["minimum"]
            checks.append(lambda x: not x < least)
        if "exclusiveMinimum" in schema:
            below = schema["exclusiveMinimum"]
            checks.append(lambda x: not x <= below)
        if "maximum" in schema:
            most = schema["maximum"]
            checks.append(lambda x: not x > most)
        if "exclusiveMaximum" in schema:
            above = schema["exclusiveMaximum"]
            checks.append(lambda x: not x >= above)
        return _conjunction(checks)

    def _array(self, schema: Mapping[str, Any]) -> Check:
        checks: list[Check] = []
        if "minItems" in schema:
            fewest = schema["minItems"]
            checks.append(lambda x: len(x) >= fewest)
        if "maxItems" in schema:
            most = schema["maxItems"]
            checks.append(lambda x: len(x) <= most)
        if "contains" in schema:
            wanted = self.compile(schema["contains"])
            checks.append(lambda x: any(wanted(v) for v in x))
        if "items" in schema:
            item = self.compile(schema["items"])

            def items(x: list) -> bool:
                for v in x:
                    if not item(v):
                        return False
                return True

            if item is not _always:
                checks.append(items)
        return _conjunction(checks)

    def _object(self, schema: Mapping[str, Any]) -> Check:
        checks: list[Check] = []
        if "minProperties" in schema:
            fewest = schema["minProperties"]
            checks.append(lambda x: len(x) >= fewest)
        if "maxProperties" in schema:
            most = schema["maxProperties"]
            checks.append(lambda x: len(x) <= most)
        if schema.get("required"):
            required = frozenset(schema["required"])
            checks.append(lambda x: required <= x.keys())
        if "dependentRequired" in schema:
            dependent = {k: frozenset(v) for k, v in schema["dependentRequired"].items()}
            checks.append(
                lambda x: all(needs <= x.keys() for k, needs in dependent.items() if k in x)
            )
        if "propertyNames" in schema:
            name = self.compile(schema["propertyNames"])
            checks.append(lambda x: all(name(k) for k in x))
        if "properties" in schema or "additionalProperties" in schema:
            named = {k: self.compile(s) for k, s in schema.get("properties", {}).items()}
            other = self.compile(schema.get("additionalProperties", True))

            def properties(x: dict) -> bool:
                for k, v in x.items():
                    if not named.get(k, other)(v):
                        return False
                return True

            checks.append(properties)
        return _conjunction(checks)

    # -- combinators ---------------------------------------------------------

    def _possible_types(self, schema: Any) -> frozenset[str]:
        """The JSON types an instance the schema accepts can have, read off its
        ``type`` or the ``type`` its ``$ref`` leads to."""
        seen: set[str] = set()
        while isinstance(schema, Mapping):
            if "type" in schema:
                types = schema["type"]
                return frozenset([types] if isinstance(types, str) else types)
            ref = schema.get("$ref", "")
            if not ref.startswith("#/") or ref in seen:
                break
            seen.add(ref)
            schema = self._resolve(ref)
        return _JSON_TYPES

    def _one_of(self, schemas: list[Any]) -> Check:
        """Exactly one branch accepts. Only the branches whose types include the
        instance's own can."""
        branches = [(self._possible_types(s), self.compile(s)) for s in schemas]

        def exactly_one(checks: tuple[Check, ...]) -> Check:
            if not checks:
                return _never
            if len(checks) == 1:
                return checks[0]
            return lambda x: sum(1 for check in checks if check(x)) == 1

        every = exactly_one(tuple(check for _types, check in branches))
        by_class = {
            cls: exactly_one(tuple(check for types, check in branches if types & of_class))
            for cls, of_class in _TYPES_OF_CLASS.items()
        }
        return lambda x: by_class.get(x.__class__, every)(x)

    def _conditional(self, schema: Mapping[str, Any]) -> Check:
        condition = self.compile(schema["if"])
        then = self.compile(schema.get("then", True))
        otherwise = self.compile(schema.get("else", True))
        return lambda x: then(x) if condition(x) else otherwise(x)

    def _all_of(self, schemas: list[Any]) -> Check:
        """Every branch accepts. The branches that say nothing unless a property
        has one given string value are looked up by that value."""
        always: list[Check] = []
        by_value: dict[str, dict[str, list[Check]]] = {}
        for schema in schemas:
            check = self.compile(schema)
            guard = self._string_guard(schema)
            if guard is None:
                always.append(check)
            else:
                by_value.setdefault(guard[0], {}).setdefault(guard[1], []).append(check)
        for key, groups in by_value.items():
            always.append(self._guarded(key, {v: _conjunction(c) for v, c in groups.items()}))
        return _conjunction(always)

    @staticmethod
    def _guarded(key: str, by_value: dict[str, Check]) -> Check:
        every = _conjunction(list(by_value.values()))

        def check(x: Any) -> bool:
            if not isinstance(x, dict):
                return every(x)
            value = x.get(key)
            if not isinstance(value, str):
                return True
            guarded = by_value.get(value)
            return guarded is None or guarded(x)

        return check

    @staticmethod
    def _string_guard(schema: Any) -> tuple[str, str] | None:
        """``(key, value)`` when ``schema`` is only an ``if`` / ``then`` whose
        condition fails for every object that does not have ``key`` equal to the
        string ``value``."""
        if not isinstance(schema, Mapping) or not schema.keys() <= {
            "if",
            "then",
            "$comment",
            "description",
        }:
            return None
        condition = schema.get("if")
        if not isinstance(condition, Mapping):
            return None
        for key in condition.get("required", ()):
            wanted = condition.get("properties", {}).get(key)
            if isinstance(wanted, Mapping) and isinstance(wanted.get("const"), str):
                return key, wanted["const"]
        return None


def compile_schema(schema: Mapping[str, Any]) -> Check:
    """A predicate that answers ``Draft202012Validator(schema).is_valid``."""
    return _Compiler(schema).compile_root()


@lru_cache(maxsize=1)
def _bundled() -> Check:
    from .parse import _get_schema

    return compile_schema(_get_schema())


def accepts(document: Any) -> bool:
    """Whether the bundled schema accepts ``document``."""
    token = _ACCEPTED.set(set())
    try:
        return _bundled()(document)
    finally:
        _ACCEPTED.reset(token)


def schema_errors(document: Any) -> list[jsonschema.ValidationError]:
    """Every violation of the bundled schema in ``document``, in ``jsonschema``'s
    order; empty for a valid document."""
    if accepts(document):
        return []
    from .parse import _get_schema

    return list(_Validator(_get_schema()).iter_errors(document))


def require_valid(document: Any) -> None:
    """Raise the violation ``jsonschema.validate`` raises, if there is one."""
    error = jsonschema.exceptions.best_match(schema_errors(document))
    if error is not None:
        raise error
