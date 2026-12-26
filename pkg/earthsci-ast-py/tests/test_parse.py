"""Tests for the parse module."""

import json
import pytest

from earthsci_ast import load_document, load_string
from earthsci_ast.parse import _parse_expression, SchemaValidationError
from earthsci_ast.esm_types import ExprNode, EsmFile


def test_load_invalid_json():
    """Test that invalid JSON raises JSONDecodeError."""
    invalid_json = '{"invalid": json,}'
    with pytest.raises(json.JSONDecodeError):
        load_string(invalid_json)


def test_load_invalid_schema():
    """Test that JSON not matching schema raises SchemaValidationError."""
    invalid_esm = '{"invalid": "schema"}'
    with pytest.raises(SchemaValidationError):
        load_string(invalid_esm)


def test_parse_simple_expression():
    """Test parsing of simple expressions."""
    # Test number
    assert _parse_expression(42) == 42
    assert _parse_expression(3.14) == 3.14

    # Test string
    assert _parse_expression("x") == "x"

    # Test expression node
    expr_data = {"op": "+", "args": [1, 2]}
    expr = _parse_expression(expr_data)
    assert isinstance(expr, ExprNode)
    assert expr.op == "+"
    assert expr.args == [1, 2]


def test_parse_nested_expression():
    """Test parsing of nested expressions."""
    expr_data = {"op": "*", "args": [{"op": "+", "args": ["x", 1]}, 2]}
    expr = _parse_expression(expr_data)
    assert isinstance(expr, ExprNode)
    assert expr.op == "*"
    assert len(expr.args) == 2
    assert expr.args[1] == 2

    nested_expr = expr.args[0]
    assert isinstance(nested_expr, ExprNode)
    assert nested_expr.op == "+"
    assert nested_expr.args == ["x", 1]


def test_load_minimal_valid_esm():
    """Test loading a minimal valid ESM file."""
    minimal_esm = {
        "esm": "1.0.0",
        "metadata": {"name": "Test Model"},
        "models": {
            "test_model": {
                "variables": {"x": {"type": "unknown"}},
                "equations": [{"lhs": "x", "rhs": 1}],
            }
        },
    }

    json_str = json.dumps(minimal_esm)
    esm_file = load_string(json_str)

    assert isinstance(esm_file, EsmFile)
    assert esm_file.version == "1.0.0"
    assert esm_file.metadata.title == "Test Model"
    assert len(esm_file.models) == 1

    model = esm_file.models["test_model"]
    assert model.name == "test_model"
    assert len(model.variables) == 1
    assert "x" in model.variables
    assert model.variables["x"].type == "unknown"
    assert len(model.equations) == 1


def test_load_reaction_system():
    """Test loading an ESM file with reaction system."""
    rs_esm = {
        "esm": "1.0.0",
        "metadata": {"name": "Reaction Test"},
        "reaction_systems": {
            "test_reactions": {
                "species": {"A": {"units": "mol"}, "B": {"units": "mol"}, "C": {"units": "mol"}},
                "parameters": {"k1": {"units": "1/(mol*s)", "default": 0.1}},
                "reactions": [
                    {
                        "id": "R1",
                        "name": "A + B -> C",
                        "substrates": [
                            {"species": "A", "stoichiometry": 1},
                            {"species": "B", "stoichiometry": 1},
                        ],
                        "products": [{"species": "C", "stoichiometry": 1}],
                        "rate": "k1",
                    }
                ],
            }
        },
    }

    json_str = json.dumps(rs_esm)
    esm_file = load_string(json_str)

    assert len(esm_file.reaction_systems) == 1
    rs = esm_file.reaction_systems["test_reactions"]
    assert rs.name == "test_reactions"

    # Check species
    assert len(rs.species) == 3
    species_names = [sp.name for sp in rs.species]
    assert "A" in species_names
    assert "B" in species_names
    assert "C" in species_names

    # Check parameters
    assert len(rs.parameters) == 1
    param = rs.parameters[0]
    assert param.name == "k1"
    assert param.units == "1/(mol*s)"
    assert param.value == 0.1

    # Check reactions
    assert len(rs.reactions) == 1
    reaction = rs.reactions[0]
    assert reaction.name == "A + B -> C"
    assert reaction.reactants == {"A": 1.0, "B": 1.0}
    assert reaction.products == {"C": 1.0}


def test_expression_with_metadata():
    """Test parsing expressions with wrt and dim metadata."""
    expr_data = {"op": "D", "args": ["x"], "wrt": "t"}
    expr = _parse_expression(expr_data)
    assert isinstance(expr, ExprNode)
    assert expr.op == "D"
    assert expr.args == ["x"]
    assert expr.wrt == "t"
    assert expr.dim is None

    expr_data_with_dim = {"op": "grad", "args": ["T"], "dim": "x"}
    expr = _parse_expression(expr_data_with_dim)
    assert expr.dim == "x"


def test_operator_field_requirements():
    """Test that operators enforce required field requirements."""
    # `D` carries NO per-op field mandate either: esm-spec §4.2 makes `wrt`
    # OPTIONAL and says an ABSENT `wrt` MEANS `t`, so the short spelling is a
    # legal node and parses cleanly. This used to raise
    # `Operator 'D' requires 'wrt' field to be specified` — refusing a document
    # the schema accepts and the other four bindings load (issue #407). `wrt`
    # stays `None` on the parsed node: the default belongs at the consumer, and
    # materializing it here would make the canonical encoding differ from every
    # other binding's. See tests/test_wrt_default_omitted.py.
    expr_d_no_wrt = _parse_expression({"op": "D", "args": ["x"]})
    assert expr_d_no_wrt.op == "D"
    assert expr_d_no_wrt.wrt is None

    # `grad` is an ordinary open-tier rewrite-target op with NO per-op field
    # mandate: `dim` is an OPTIONAL axis-naming scalar field (esm-spec §4.2 /
    # §4.9.1), so a `grad` without `dim` now parses cleanly — exactly like any
    # unregistered user op. Re-adding a bespoke `grad`-requires-`dim` check is a
    # regression.
    expr_grad_no_dim = _parse_expression({"op": "grad", "args": ["T"]})
    assert expr_grad_no_dim.op == "grad"
    assert expr_grad_no_dim.dim is None

    # Test that other operators work without these fields
    expr_data_other = {"op": "+", "args": [1, 2]}
    expr = _parse_expression(expr_data_other)
    assert isinstance(expr, ExprNode)
    assert expr.op == "+"
    assert expr.wrt is None
    assert expr.dim is None


def test_load_comprehensive_fields():
    """Test loading ESM file with events, data_sources, and coupling."""
    comprehensive_esm = {
        "esm": "1.0.0",
        "metadata": {"name": "Comprehensive Test"},
        "models": {
            "test_model": {
                "variables": {
                    "x": {"type": "unknown"},
                    # The data source is consumed by PARAMETERS: each carries
                    # its own units and the `from` binding naming a file
                    # variable of the source (esm-spec §8.5).
                    "temperature": {
                        "type": "parameter",
                        "units": "K",
                        "default": 0.0,
                        "shape": [],
                        "description": "Air temperature",
                        "update": {
                            "kind": "data",
                            "source": "weather",
                            "from": {"file_variable": "t"},
                        },
                    },
                    "pressure": {
                        "type": "parameter",
                        "units": "Pa",
                        "default": 0.0,
                        "shape": [],
                        "description": "Air pressure",
                        "update": {
                            "kind": "data",
                            "source": "weather",
                            "from": {"file_variable": "p"},
                        },
                    },
                },
                "equations": [{"lhs": "x", "rhs": 1}],
                "discrete_events": [
                    {
                        "name": "reset_event",
                        "trigger": {"type": "periodic", "interval": 100},
                        "affects": [{"lhs": "x", "rhs": 0}],
                    }
                ],
                "continuous_events": [
                    {
                        "name": "threshold_event",
                        "conditions": [{"op": ">", "args": ["x", 10]}],
                        "affects": [{"lhs": "x", "rhs": 5}],
                    }
                ],
            },
            "other_model": {
                "variables": {
                    "y": {"type": "unknown"},
                    "x_in": {"type": "parameter", "default": 0.0},
                },
                "equations": [{"lhs": "y", "rhs": "x_in"}],
            },
        },
        "data_sources": {
            # A source declares no `variables` map: it is pure I/O, not a
            # component, so it is also not a coupling endpoint below.
            "weather": {
                "kind": "grid",
                "source": {"url_template": "file:///data/era5_{date:%Y%m}.nc"},
            }
        },
        "coupling": [
            {
                "type": "operator_compose",
                # Every named system must be declared. A data source is NOT a
                # system, so only real models may appear here.
                "systems": ["test_model", "other_model"],
                "description": "Compose two models",
            },
            {
                "type": "variable_map",
                "from": "test_model.x",
                "to": "other_model.x_in",
                "transform": "param_to_var",
                "description": "Map x onto the receiving parameter",
            },
        ],
    }

    json_str = json.dumps(comprehensive_esm)
    esm_file = load_string(json_str)

    # Verify all fields are parsed correctly
    assert len(esm_file.events) == 2
    assert len(esm_file.data_sources) == 1
    assert len(esm_file.coupling) == 2

    # Check events
    event_names = {event.name for event in esm_file.events}
    assert "reset_event" in event_names
    assert "threshold_event" in event_names

    # Check the data source: located and decoded, with no variables of its own.
    assert "weather" in esm_file.data_sources
    data_source = esm_file.data_sources["weather"]
    assert data_source.name == "weather"
    assert data_source.kind.value == "grid"
    assert not hasattr(data_source, "variables")

    # Its bindings live on the consuming parameters, which own the units.
    variables = esm_file.models["test_model"].variables
    assert variables["temperature"].units == "K"
    assert variables["temperature"].update.kind == "data"
    assert variables["temperature"].update.source == "weather"
    assert variables["temperature"].update.from_source.file_variable == "t"
    assert variables["pressure"].update.from_source.file_variable == "p"

    # Check coupling
    assert len(esm_file.coupling) == 2


def test_malformed_variables_block_is_a_schema_error():
    """The passes that run ahead of the schema leave a ``variables`` block that is
    not an object for the schema to refuse."""
    document = {
        "esm": "2.5.0",
        "metadata": {"name": "malformed"},
        "models": {"M": {"variables": 3, "equations": []}},
    }
    with pytest.raises(SchemaValidationError) as raised:
        load_document(document)
    assert [list(e.absolute_path) for e in raised.value.schema_errors][0][:2] == ["models", "M"]
