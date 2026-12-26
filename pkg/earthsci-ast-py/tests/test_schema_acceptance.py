"""The compiled reading of ``esm-schema.json`` gives ``jsonschema``'s verdict.

:mod:`earthsci_ast.schema_acceptance` decides whether a document is valid and
leaves the diagnostics to ``jsonschema``. These tests hold the two together: on
every fixture of the shared corpus, on mutations of those fixtures, and keyword
by keyword on schemas the bundled one does not contain.
"""

from __future__ import annotations

import copy
import json
import random
import warnings

import jsonschema
import pytest
from conftest import CONFORMANCE_DIR, FIXTURES_ROOT, INVALID_DIR, VALID_DIR

from earthsci_ast import parse, schema_acceptance
from earthsci_ast.parse import _get_schema

#: Mutations tried per document, and the size of the documents mutated.
_MUTATIONS = 12
_LARGEST_MUTATED = 20_000


@pytest.fixture(scope="module")
def validator():
    return jsonschema.Draft202012Validator(_get_schema())


def _groups():
    """The corpus directories, one level down, so that a failure names one."""
    out = []
    for root in (VALID_DIR, INVALID_DIR, CONFORMANCE_DIR):
        out.append((root, "*.esm"))
        out.extend((d, "**/*.esm") for d in sorted(root.iterdir()) if d.is_dir())
    return [g for g in out if next(g[0].glob(g[1]), None) is not None]


def _documents(directory, pattern):
    for path in sorted(directory.glob(pattern)):
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
        except ValueError:
            continue  # a fixture of the JSON reader's own refusals
        yield path, document


def _described(errors):
    return [
        (e.validator, e.message, list(e.absolute_path), list(e.absolute_schema_path))
        for e in errors
    ]


@pytest.mark.parametrize(
    "directory, pattern",
    _groups(),
    ids=lambda v: str(v.relative_to(FIXTURES_ROOT)) if hasattr(v, "relative_to") else "",
)
def test_agrees_with_jsonschema_on_the_corpus(directory, pattern, validator):
    for path, document in _documents(directory, pattern):
        expected = list(validator.iter_errors(document))
        assert schema_acceptance.accepts(document) == (not expected), path
        assert _described(schema_acceptance.schema_errors(document)) == _described(expected), path


def test_the_loader_reports_jsonschemas_errors_in_order(validator):
    """The error a load raises carries the whole list, malformed containers and
    all."""
    document = json.loads((VALID_DIR / "minimal_chemistry.esm").read_text(encoding="utf-8"))
    document["unknown_block"] = 1
    document["metadata"].pop("name")
    document["models"] = {**(document.get("models") or {}), "Bad": {"variables": 3}}
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        with pytest.raises(parse.SchemaValidationError) as raised:
            parse.load_document(document)
    expected = list(validator.iter_errors(document))
    assert len(expected) > 1
    assert _described(raised.value.schema_errors) == _described(expected)


def _containers(value):
    stack = [value]
    while stack:
        node = stack.pop()
        if isinstance(node, dict):
            if node:
                yield node
            stack.extend(node.values())
        elif isinstance(node, list):
            if node:
                yield node
            stack.extend(node)


def _mutate(document, rng):
    """One edit of a copy of ``document``: an entry removed, replaced, repeated
    or renamed."""
    document = copy.deepcopy(document)
    node = rng.choice(list(_containers(document)))
    key = rng.choice(list(node)) if isinstance(node, dict) else rng.randrange(len(node))
    kind = rng.randrange(4)
    if kind == 0:
        del node[key]
    elif kind == 1:
        node[key] = copy.deepcopy(
            rng.choice(
                [None, True, 0, 1, -1, 1.0, 0.5, float("nan"), "", "t", "D", "x y", [], {}, [1]]
                + [{"op": "D", "args": ["x"]}, {"op": "faq"}, {"ref": "a.esm"}]
            )
        )
    elif isinstance(node, dict):
        if kind == 2:
            node["unknown_key"] = node[key]
        else:
            node[rng.choice(["op", "args", "units", "id", "type", "expr"])] = node.pop(key)
    elif kind == 2:
        node.append(node[key])
    else:
        node[key] = [node[key]]
    return document


def test_agrees_with_jsonschema_on_mutated_documents(validator):
    rng = random.Random(0)
    verdicts = set()
    for path, document in _documents(VALID_DIR, "*.esm"):
        if path.stat().st_size > _LARGEST_MUTATED or not isinstance(document, dict):
            continue
        for _ in range(_MUTATIONS):
            mutated = _mutate(document, rng)
            expected = validator.is_valid(mutated)
            verdicts.add(expected)
            assert schema_acceptance.accepts(mutated) == expected, (path, json.dumps(mutated))
    assert verdicts == {True, False}


_INSTANCES = [
    None,
    True,
    False,
    0,
    1,
    1.0,
    2,
    2.5,
    -3,
    float("nan"),
    float("inf"),
    "",
    "a",
    "b",
    "abc",
    [],
    [1],
    [1, 1],
    ["a", 2],
    [[1], [1]],
    {},
    {"a": 1},
    {"a": "x"},
    {"a": "x", "b": 2},
    {"a": "y", "b": "z"},
    {"b": {"a": {"b": {}}}},
    {"abc": True},
]

_SCHEMAS = [
    True,
    False,
    {},
    {"type": "integer"},
    {"type": "number"},
    {"type": ["string", "null"]},
    {"const": 1},
    {"const": True},
    {"const": [1]},
    {"const": "a"},
    {"enum": ["a", "b"]},
    {"enum": ["a", 0, None]},
    {"enum": [{"a": 1}, "a"]},
    {"minimum": 1},
    {"exclusiveMinimum": 1, "maximum": 2},
    {"exclusiveMaximum": 2},
    {"minLength": 1, "maxLength": 2},
    {"pattern": "b"},
    {"minItems": 1, "maxItems": 1},
    {"items": {"type": "integer"}},
    {"contains": {"const": 1}},
    {"required": ["a"]},
    {"minProperties": 1, "maxProperties": 1},
    {"properties": {"a": {"type": "string"}}},
    {"properties": {"a": True}, "additionalProperties": False},
    {"additionalProperties": {"type": "integer"}},
    {"propertyNames": {"maxLength": 1}},
    {"dependentRequired": {"a": ["b"]}},
    {"not": {"type": "string"}},
    {"anyOf": [{"type": "string"}, {"minimum": 2}]},
    {"oneOf": [{"type": "number"}, {"type": "integer"}, {"type": "object"}]},
    {"$defs": {"a b": {"anyOf": [{"type": "string"}]}}, "$ref": "#/$defs/a%20b/anyOf/0"},
    {"oneOf": [{"$ref": "#/$defs/n"}, {"minimum": 2}], "$defs": {"n": {"type": "integer"}}},
    {"allOf": [{"type": "object"}, {"required": ["b"]}]},
    {"if": {"type": "string"}, "then": {"minLength": 2}, "else": {"type": "object"}},
    {
        "allOf": [
            {
                "if": {"required": ["a"], "properties": {"a": {"const": value}}},
                "then": {"required": ["b"]},
            }
            for value in ("x", "y")
        ]
    },
    {
        "$ref": "#/$defs/tree",
        "$defs": {
            "tree": {"type": "object", "additionalProperties": {"$ref": "#/$defs/tree"}},
        },
    },
    # Keywords handed to jsonschema whole.
    {"uniqueItems": True},
    {"multipleOf": 2},
    {"patternProperties": {"^a": {"type": "integer"}}, "additionalProperties": False},
    {"prefixItems": [{"type": "integer"}], "items": {"type": "string"}},
    {"contains": {"const": 1}, "minContains": 2},
    {"properties": {"b": {"unevaluatedProperties": False}}},
    {"dependentSchemas": {"a": {"required": ["b"]}}},
    {"format": "date"},
]


@pytest.mark.parametrize("schema", _SCHEMAS, ids=json.dumps)
def test_each_keyword_reads_as_jsonschema_reads_it(schema):
    accepts = schema_acceptance.compile_schema(
        schema if isinstance(schema, dict) else {"allOf": [schema]}
    )
    validator = jsonschema.Draft202012Validator(schema)
    for instance in _INSTANCES:
        assert accepts(instance) == validator.is_valid(instance), instance


def test_no_part_of_the_bundled_schema_that_can_nest_is_delegated():
    """What ``jsonschema`` still reads in a valid document is flat: no schema
    handed to it leads into another, as an expression's does."""
    delegated = []

    class Recording(schema_acceptance._Compiler):
        def _delegate(self, schema):
            delegated.append(schema)
            return super()._delegate(schema)

    Recording(_get_schema()).compile_root()
    assert [s for s in delegated if "$ref" in json.dumps(s)] == []


def test_an_object_met_again_is_checked_against_each_rule_it_is_held_to():
    """One object can be valid where it first occurs and not where it occurs
    again under another rule."""
    schema = {
        "properties": {"a": {"$ref": "#/$defs/any"}, "b": {"$ref": "#/$defs/named"}},
        "$defs": {"any": {"type": "object"}, "named": {"required": ["name"]}},
    }
    one = {}
    accepts = schema_acceptance.compile_schema(schema)
    token = schema_acceptance._ACCEPTED.set(set())
    try:
        assert accepts({"a": one})
        assert not accepts({"a": one, "b": one})
    finally:
        schema_acceptance._ACCEPTED.reset(token)
