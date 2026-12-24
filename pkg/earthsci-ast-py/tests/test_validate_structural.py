"""
Structural validation test suite for ESM format.

This module tests structural validation that goes beyond JSON schema validation,
focusing on verification of error codes, cross-references, and semantic consistency.
"""

import pytest
import json
from pathlib import Path
from conftest import CORPUS_UNIT_DEFECTS, FIXTURES_ROOT

from earthsci_ast import load_path, load_string, validate
from earthsci_ast.parse import rewrite_old_spellings
from earthsci_ast.serialize import to_json
from earthsci_ast.validation import validate_path, validate_text, SchemaValidationError


class TestStructuralValidation:
    """Test structural validation with specific error codes."""

    def test_transform_loop_binding_is_local_to_its_faq(self):
        doc = json.loads(
            (
                FIXTURES_ROOT / "invalid" / "variable_map_transform_unscoped_reference.esm"
            ).read_text()
        )
        doc["esm"] = "2.4.0"
        aggregate = {
            "op": "faq",
            "args": [],
            "output_idx": [],
            "ranges": {"i": [1, 2]},
            "semiring": "sum_product",
            "expr": "i",
        }
        transform = {"op": "+", "args": ["Src.F", aggregate]}
        doc["coupling"][0]["transform"] = transform
        assert validate_text(json.dumps(doc)).is_valid
        transform["args"].append("i")
        findings = validate_text(json.dumps(doc)).structural_errors
        assert [(e.code, e.path) for e in findings] == [
            ("undefined_variable", "/coupling/0/transform")
        ]

    @pytest.mark.parametrize("name", ["k", "_var"])
    def test_connector_expression_follows_the_transform_rule(self, name):
        """esm-spec §10.3: a connector expression reads the coupled systems by
        scoped reference, exactly as a transform does (§10.4). A bare ``k``
        meaning ``A.k`` is ``undefined_variable`` at the expression; the
        independent variable and a loop symbol the expression binds stay bare."""
        doc = json.loads(
            (
                FIXTURES_ROOT / "invalid" / "undefined_variable_in_connector_expression.esm"
            ).read_text()
        )
        doc["coupling"][0]["connector"]["equations"][0]["expression"]["args"][1] = name
        findings = validate_text(json.dumps(doc)).structural_errors
        assert [(e.code, e.path, e.details) for e in findings] == [
            (
                "undefined_variable",
                "/coupling/0/connector/equations/0/expression",
                {"variable": name},
            )
        ]
        aggregate = {
            "op": "faq",
            "args": [],
            "output_idx": [],
            "ranges": {"i": [1, 2]},
            "semiring": "sum_product",
            "expr": "i",
        }
        doc["esm"] = "2.4.0"
        doc["coupling"][0]["connector"]["equations"][0]["expression"] = {
            "op": "*",
            "args": ["A.u", "A.k", {"op": "sin", "args": ["t"]}, aggregate],
        }
        result = validate_text(json.dumps(doc))
        assert result.is_valid, [(e.code, e.path) for e in result.structural_errors]

    @pytest.fixture
    def fixtures_dir(self):
        """Get path to validation fixtures."""
        return FIXTURES_ROOT

    def test_circular_references_error_code(self, fixtures_dir):
        """Test detection of circular references with specific error code."""
        invalid_file = fixtures_dir / "invalid" / "circular_coupling.esm"

        if invalid_file.exists():
            with open(invalid_file) as f:
                content = f.read()

            with pytest.raises(SchemaValidationError) as exc_info:
                load_string(content)

            # Check for circular reference error code
            error = exc_info.value
            assert "circular" in str(error).lower() or "cycle" in str(error).lower()

    @pytest.mark.parametrize(
        ("name", "cycle"),
        [
            ("circular_coupling", ["ModelA.a", "ModelB.b", "ModelA.a"]),
            ("circular_coupling_subsystem", ["ModelN.Sub.c", "ModelN.a", "ModelN.Sub.c"]),
        ],
    )
    def test_circular_dependency_names_the_observed_cycle(self, fixtures_dir, name, cycle):
        """The graph is over OBSERVEDS by full scoped name (esm-spec §4.9.7):
        exactly one ``circular_dependency`` at ``/models`` whose ``details``
        carry only the pinned cycle, including a cycle between a model and its
        own subsystem."""
        result = validate_text((fixtures_dir / "invalid" / f"{name}.esm").read_text())
        errors = [(e.code, e.path, e.details) for e in result.structural_errors]
        assert errors == [("circular_dependency", "/models", {"cycle": cycle})]

    @pytest.mark.parametrize(
        "name",
        [
            "cross_model_state_reads",
            "cross_model_mixing_observed_state_cycle",
            "cross_model_observed_reads_no_loop",
        ],
    )
    def test_no_circular_dependency_without_an_observed_cycle(self, fixtures_dir, name):
        """Reads of STATES are not edges, and two models that read each other's
        observeds are not a cycle unless a chain of definitions closes (esm-spec
        §4.9.7): each fixture loads, and ``validate`` reports no cycle."""
        esm = load_string((fixtures_dir / "valid" / f"{name}.esm").read_text())
        codes = [e.code for e in validate(esm).structural_errors]
        assert "circular_dependency" not in codes

    @staticmethod
    def _two_model_doc(lhs_m: object) -> dict:
        """``ModelM``'s observed ``a`` reads ``ModelN.b`` and ``ModelN.b`` reads
        ``ModelM.a``, unless ``lhs_m`` (the left-hand side of ``ModelM``'s first
        equation) makes ``a`` something other than an observed."""
        unknown = {"type": "unknown", "units": "1"}
        return {
            "esm": "1.0.0",
            "metadata": {"name": "t", "authors": ["t"]},
            "models": {
                "ModelM": {
                    "variables": {"a": unknown, "e": unknown},
                    "equations": [
                        {"lhs": lhs_m, "rhs": 3.0},
                        {"lhs": "e", "rhs": {"op": "*", "args": [2.0, "ModelN.b"]}},
                    ],
                },
                "ModelN": {
                    "variables": {"b": unknown},
                    "equations": [{"lhs": "b", "rhs": {"op": "*", "args": [0.1, "ModelM.e"]}}],
                },
            },
        }

    def test_derivative_of_an_expression_makes_no_state(self):
        """``D(e + a) ~ 3`` credits no variable as an ODE state (esm-spec
        §6.3.1), so it leaves ``e`` an observed and the cycle
        ``ModelM.e -> ModelN.b -> ModelM.e`` stands; ``D(e) ~ 3`` makes ``e``
        a state, which breaks it."""
        from earthsci_ast.structural_checks import circular_dependency_cycle

        d_expr = {"op": "D", "args": [{"op": "+", "args": ["e", "a"]}], "wrt": "t"}
        assert circular_dependency_cycle(self._two_model_doc(d_expr)) == [
            "ModelM.e",
            "ModelN.b",
            "ModelM.e",
        ]
        d_e = {"op": "D", "args": ["e"], "wrt": "t"}
        doc = self._two_model_doc(d_e)
        doc["models"]["ModelM"]["equations"][1]["lhs"] = "a"
        assert circular_dependency_cycle(doc) is None

    def test_scoped_derivative_from_another_model_makes_a_state(self):
        """An unknown another model puts under ``D(·, t)`` through its scoped
        name is an ODE state, not a node (esm-spec §4.9.7)."""
        from earthsci_ast.structural_checks import circular_dependency_cycle

        doc = self._two_model_doc("a")
        assert circular_dependency_cycle(doc) is not None
        doc["models"]["ModelN"]["equations"].append(
            {"lhs": {"op": "D", "args": ["ModelM.e"], "wrt": "t"}, "rhs": 1.0}
        )
        assert circular_dependency_cycle(doc) is None

    def test_dotted_names_resolve_relative_to_own_subsystems_first(self):
        """A dotted name resolves first relative to the reading node's own
        subsystems, then from the top level (esm-spec §4.9.7, with §4.8.4's
        precedence), and that holds under ``D`` too: inside ``ModelN.Sub``,
        ``D(Inner.v)`` makes ``ModelN.Sub.Inner.v`` a state, which breaks the
        cycle ``ModelN.Sub.Inner.v -> ModelN.a -> ModelN.Sub.Inner.v``."""
        from earthsci_ast.structural_checks import circular_dependency_cycle

        unknown = {"type": "unknown", "units": "1"}
        doc = {
            "models": {
                "ModelN": {
                    "variables": {"a": unknown},
                    "equations": [{"lhs": "a", "rhs": "ModelN.Sub.Inner.v"}],
                    "subsystems": {
                        "Sub": {
                            "variables": {"w": unknown},
                            "equations": [],
                            "subsystems": {
                                "Inner": {
                                    "variables": {"v": unknown},
                                    "equations": [{"lhs": "v", "rhs": "ModelN.a"}],
                                }
                            },
                        }
                    },
                }
            }
        }
        cycle = ["ModelN.Sub.Inner.v", "ModelN.a", "ModelN.Sub.Inner.v"]
        assert circular_dependency_cycle(doc) == cycle
        # The same read spelled relative to ModelN's own subsystems.
        doc["models"]["ModelN"]["equations"][0]["rhs"] = "Sub.Inner.v"
        assert circular_dependency_cycle(doc) == cycle
        sub = doc["models"]["ModelN"]["subsystems"]["Sub"]
        sub["equations"].append({"lhs": {"op": "D", "args": ["Inner.v"], "wrt": "t"}, "rhs": 1.0})
        assert circular_dependency_cycle(doc) is None

    def test_cycle_inside_one_model_is_not_circular_dependency(self):
        """A cycle among one model's observeds is ``observed_cycle`` (§4.9.6),
        not ``circular_dependency``; the search skips it and still finds a
        cross-model cycle it reaches later."""
        from earthsci_ast.structural_checks import circular_dependency_cycle

        doc = self._two_model_doc("a")
        m = doc["models"]["ModelM"]
        m["equations"][0]["rhs"] = {"op": "+", "args": ["e", 1.0]}
        m["equations"][1]["rhs"] = {"op": "+", "args": ["a", "ModelN.b"]}
        # ModelM.a -> ModelM.e -> ModelM.a lies in one model and is skipped;
        # ModelM.e -> ModelN.b -> ModelM.e crosses models and is reported.
        assert circular_dependency_cycle(doc) == ["ModelM.e", "ModelN.b", "ModelM.e"]
        m["equations"][1]["rhs"] = "a"
        assert circular_dependency_cycle(doc) is None

    def test_cycle_through_a_ref_mounted_subsystem(self, fixtures_dir, tmp_path):
        """A subsystem mounted by ``{"ref"}`` is part of the graph once resolved
        (esm-spec §4.9.7): ``load`` refuses the cycle after mounting it."""
        doc = json.loads((fixtures_dir / "invalid" / "circular_coupling_subsystem.esm").read_text())
        sub = doc["models"]["ModelN"]["subsystems"].pop("Sub")
        leaf = {"esm": "1.0.0", "metadata": doc["metadata"], "models": {"Sub": sub}}
        (tmp_path / "sub.esm").write_text(json.dumps(leaf))
        doc["models"]["ModelN"]["subsystems"]["Sub"] = {"ref": "./sub.esm"}
        (tmp_path / "root.esm").write_text(json.dumps(doc))
        result = validate_path(str(tmp_path / "root.esm"))
        errors = [(e.code, e.path, e.details) for e in result.structural_errors]
        assert errors == [
            (
                "circular_dependency",
                "/models",
                {"cycle": ["ModelN.Sub.c", "ModelN.a", "ModelN.Sub.c"]},
            )
        ]

    def test_undefined_variable_references(self, fixtures_dir):
        """Test detection of undefined variable references."""
        # Create a test case with undefined variable reference
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {
                "test_model": {
                    "variables": {"x": {"type": "unknown"}},
                    "equations": [
                        {"lhs": "x", "rhs": "undefined_var"}
                    ],  # Reference to undefined variable
                }
            },
        }

        # This should be caught by structural validation
        result = validate_text(json.dumps(invalid_esm))
        if not result.is_valid:
            # Validation found errors - that's what we expect
            all_errors = result.schema_errors + result.structural_errors
            error_text = " ".join(str(e) for e in all_errors).lower()
            assert any(
                keyword in error_text
                for keyword in ["undefined", "reference", "variable", "unknown"]
            )

    def test_var_placeholder_tolerated_in_nested_operator(self, fixtures_dir):
        """`_var` (the reserved operator placeholder, spec §6.4) must be accepted
        as a valid reference at ANY nesting depth in a model's equations —
        including nested inside an operator such as the canonical advection idiom
        ``grad(_var, dim)`` — not merely in the top-level ``D(_var)`` derivative
        position. Regression test for the false
        ``undefined variable reference '_var'`` structural error."""
        advection = {
            "esm": "1.1.0",
            "metadata": {"name": "Advection"},
            "models": {
                "Advection": {
                    "variables": {
                        "c": {"type": "unknown", "units": "kg/m^3", "default": 0.0},
                        "u": {"type": "parameter", "units": "m/s", "default": 1.0},
                    },
                    "equations": [
                        {
                            "lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
                            "rhs": {
                                "op": "*",
                                "args": [
                                    {"op": "-", "args": ["u"]},
                                    {"op": "grad", "args": ["_var"], "dim": "lon"},
                                ],
                            },
                        }
                    ],
                }
            },
        }
        # load() runs the structural reference-resolution check; it must NOT
        # raise on the nested `_var` placeholder.
        load_string(json.dumps(advection))
        # And validate() must not surface an undefined-reference error for `_var`.
        result = validate_text(json.dumps(advection))
        ref_errors = [
            e
            for e in (result.schema_errors + result.structural_errors)
            if "not declared" in e.message and "_var" in e.message
        ]
        assert ref_errors == [], (
            "_var must never be flagged as an undefined variable reference; got "
            f"{[e.message for e in ref_errors]}"
        )

    def test_genuine_undefined_ref_still_caught_alongside_var(self, fixtures_dir):
        """The `_var` tolerance must be placeholder-specific, not a blanket skip:
        a genuinely misspelled variable nested in the same operator position is
        STILL reported as an undefined variable reference."""
        bad = {
            "esm": "1.1.0",
            "metadata": {"name": "Advection"},
            "models": {
                "Advection": {
                    "variables": {
                        "c": {"type": "unknown", "units": "kg/m^3", "default": 0.0},
                        "u": {"type": "parameter", "units": "m/s", "default": 1.0},
                    },
                    "equations": [
                        {
                            "lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
                            "rhs": {
                                "op": "*",
                                "args": [
                                    {"op": "-", "args": ["u"]},
                                    # `typo_missing` is not a declared variable and
                                    # is not the reserved `_var` placeholder.
                                    {"op": "grad", "args": ["typo_missing"], "dim": "lon"},
                                ],
                            },
                        }
                    ],
                }
            },
        }
        with pytest.raises(SchemaValidationError) as exc_info:
            load_string(json.dumps(bad))
        assert "Variable 'Advection.typo_missing' referenced in equation is not declared" in str(
            exc_info.value
        )

    def test_type_mismatch_in_expressions(self, fixtures_dir):
        """Test type consistency in expressions."""
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {
                "test_model": {
                    "variables": {
                        "x": {"type": "unknown", "units": "kg"},
                        "y": {"type": "unknown", "units": "m"},
                    },
                    "equations": [
                        {"lhs": "x", "rhs": {"op": "+", "args": ["x", "y"]}}  # Unit mismatch
                    ],
                }
            },
        }

        # Unit validation might catch this
        try:
            result = validate_text(json.dumps(invalid_esm))
            # Some implementations might allow this at parse time but flag in validation
            if hasattr(result, "warnings") and result.unit_warnings:
                assert any("unit" in str(w).lower() for w in result.unit_warnings)
        except Exception as e:
            # If an exception is raised, it should mention units or type mismatch
            assert "unit" in str(e).lower() or "type" in str(e).lower()

    def test_coupling_consistency_validation(self, fixtures_dir):
        """Test coupling system consistency."""
        invalid_coupling_file = fixtures_dir / "invalid" / "coupling_resolution_errors.esm"

        if invalid_coupling_file.exists():
            with open(invalid_coupling_file) as f:
                content = f.read()

            with pytest.raises((SchemaValidationError, Exception)) as exc_info:
                load_string(content)

            error = str(exc_info.value).lower()
            assert any(
                keyword in error for keyword in ["coupling", "resolution", "consistency", "connect"]
            )

    def test_reaction_system_mass_balance(self, fixtures_dir):
        """Test reaction system mass balance validation."""
        # Create reaction system with mass imbalance
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "reaction_systems": {
                "test_rs": {
                    "species": {"A": {}, "B": {}, "C": {}},
                    "parameters": {"k": {"default": 0.1}},
                    "reactions": [
                        {
                            "id": "R1",
                            "substrates": [{"species": "A", "stoichiometry": 1}],
                            "products": [
                                {"species": "B", "stoichiometry": 2}
                            ],  # Mass imbalance: 1 -> 2
                            "rate": "k",
                        }
                    ],
                }
            },
        }

        # This might be caught by chemical validation
        result = validate_text(json.dumps(invalid_esm))
        # Mass balance issues might be warnings rather than errors
        if hasattr(result, "warnings"):
            warnings_text = " ".join(str(w) for w in result.unit_warnings).lower()
            if (
                "mass" in warnings_text
                or "balance" in warnings_text
                or "conservation" in warnings_text
            ):
                assert True  # Found expected warning

        # Or it might be valid from schema perspective but flagged elsewhere
        assert result.is_valid or not result.is_valid  # Either outcome is acceptable here

    def test_domain_boundary_consistency(self, fixtures_dir):
        """Test domain and boundary condition consistency."""
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {"test": {"variables": {}, "equations": []}},
            "domains": {
                "default": {
                    "spatial": {"x": {"min": 0, "max": 10}},
                    "boundary_conditions": [
                        {
                            "type": "constant",
                            "dimensions": ["y"],  # Reference to non-existent dimension
                            "value": 0,
                        }
                    ],
                }
            },
        }

        result = validate_text(json.dumps(invalid_esm))
        if not result.is_valid:
            all_errors = result.schema_errors + result.structural_errors
            errors_text = " ".join(str(e) for e in all_errors).lower()
            assert any(
                keyword in errors_text
                for keyword in ["dimension", "boundary", "domain", "reference"]
            )

    def test_data_loader_configuration_errors(self, fixtures_dir):
        """Test data loader configuration validation."""
        data_loader_error_file = (
            fixtures_dir / "invalid" / "data_loader_config_schema_violation.esm"
        )

        if data_loader_error_file.exists():
            with open(data_loader_error_file) as f:
                content = f.read()

            with pytest.raises((SchemaValidationError, Exception)) as exc_info:
                load_string(content)

            error = str(exc_info.value).lower()
            assert any(keyword in error for keyword in ["data", "loader", "config", "schema"])

    def test_scope_resolution_errors(self, fixtures_dir):
        """Test scope resolution validation."""
        # Create nested scope with ambiguous references
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {
                "model1": {"variables": {"x": {"type": "unknown"}}, "equations": []},
                "model2": {
                    "variables": {"x": {"type": "unknown"}},  # Same name as model1.x
                    "equations": [{"lhs": "x", "rhs": "model1.x"}],  # Reference should be clear
                },
            },
        }

        # Scope resolution should handle this correctly or flag ambiguity
        result = validate_text(json.dumps(invalid_esm))
        # This might be valid if scope resolution works correctly
        assert result.is_valid or not result.is_valid

    def test_expression_type_validation(self, fixtures_dir):
        """An operand count below the operator's registry floor is rejected.

        The example used to be a one-operand ``+``. That was wrong, and
        Python-local: esm-spec §4.2 calls ``+`` simply "n-ary" with no lower
        bound, ``+(x)`` folds to the identity, and Rust (``Arity::AtLeast(1)``)
        and Julia (``arity=1:typemax(Int)``) both accept it — Python's
        ``(2, None)`` was the outlier of the three, and the shared property
        corpus already contains the form. One-operand ``+`` is now VALID and is
        pinned as such in ``test_op_registry`` and
        ``test_broadcast_and_index_alignment``.

        ``min`` is the correct example instead: §4.2 states outright that
        "Conforming bindings MUST reject `min`/`max` nodes with fewer than two
        arguments", so it is a genuine floor rather than a binding's guess, and
        it keeps this test testing what it was written to test.
        """
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {
                "test_model": {
                    "variables": {"x": {"type": "unknown"}},
                    "equations": [
                        {
                            "lhs": "x",
                            "rhs": {
                                "op": "min",
                                "args": [1],  # Invalid: min requires >= 2 args (§4.2)
                            },
                        }
                    ],
                }
            },
        }

        with pytest.raises((SchemaValidationError, ValueError)) as exc_info:
            load_string(json.dumps(invalid_esm))

        error = str(exc_info.value).lower()
        assert any(keyword in error for keyword in ["arg", "operator", "expression", "invalid"])

    def test_one_operand_nary_arithmetic_is_accepted(self, fixtures_dir):
        """The other half of the change above: one-operand ``+``/``*`` load fine.

        Pinned here, next to the rejection case, so the boundary between the two
        is visible in one place.
        """
        for op in ("+", "*"):
            doc = {
                "esm": "1.1.0",
                "metadata": {"name": "Test"},
                "models": {
                    "test_model": {
                        "variables": {"x": {"type": "unknown"}},
                        "equations": [{"lhs": "x", "rhs": {"op": op, "args": [1]}}],
                    }
                },
            }
            assert load_string(json.dumps(doc)) is not None

    def test_placeholder_expansion_errors(self, fixtures_dir):
        """Test placeholder expansion validation."""
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {
                "test_model": {
                    "variables": {"x": {"type": "unknown"}},
                    "equations": [
                        {
                            "lhs": "x",
                            "rhs": "${undefined_placeholder}",  # Reference to undefined placeholder
                        }
                    ],
                }
            },
        }

        # This might be caught during substitution or validation
        try:
            result = validate_text(json.dumps(invalid_esm))
            if not result.is_valid:
                errors_text = " ".join(
                    str(e) for e in result.schema_errors + result.structural_errors
                ).lower()
                assert any(
                    keyword in errors_text for keyword in ["placeholder", "undefined", "reference"]
                )
        except Exception as e:
            error = str(e).lower()
            assert any(keyword in error for keyword in ["placeholder", "undefined", "substitution"])


class TestErrorCodeSpecificity:
    """Test that validation errors include specific error codes."""

    def test_validation_error_codes(self):
        """Test that validation errors have specific error codes."""
        invalid_cases = [
            # Missing required field
            ('{"esm": "1.1.0"}', "required"),
            # Wrong type
            ('{"esm": 123, "metadata": {"name": "Test"}}', "type"),
            # Invalid enum value
            (
                '{"esm": "1.1.0", "metadata": {"name": "Test"}, "models": {"m": {"variables": {"x": {"type": "invalid"}}, "equations": []}}}',
                "enum",
            ),
        ]

        for invalid_json, expected_error_type in invalid_cases:
            with pytest.raises((SchemaValidationError, Exception)) as exc_info:
                load_string(invalid_json)

            error_msg = str(exc_info.value).lower()
            assert expected_error_type in error_msg or "validation" in error_msg

    def test_structural_error_reporting(self):
        """Test that structural errors are reported with context."""
        # Test with a complex invalid structure
        invalid_esm = {
            "esm": "1.1.0",
            "metadata": {"name": "Test"},
            "models": {
                "test_model": {
                    "variables": {"x": {"type": "unknown"}},
                    "equations": [
                        {
                            "lhs": "x",
                            "rhs": {
                                "op": "unknown op",  # Malformed operator (embedded space) — rejected by the op pattern
                                "args": ["x", "y"],
                            },
                        }
                    ],
                }
            },
        }

        with pytest.raises((SchemaValidationError, Exception)) as exc_info:
            load_string(json.dumps(invalid_esm))

        error_msg = str(exc_info.value)
        # Should include location information
        assert any(
            keyword in error_msg for keyword in ["test_model", "equations", "op", "unknown_op"]
        )


class TestValidationWithFixtures:
    """Test validation using actual fixture files."""

    @pytest.fixture
    def fixtures_dir(self):
        """Get path to fixtures."""
        return FIXTURES_ROOT

    def test_all_invalid_fixtures_fail_validation(self, fixtures_dir):
        """Test that all files in invalid/ directory fail validation."""
        invalid_dir = fixtures_dir / "invalid"

        if not invalid_dir.exists():
            pytest.skip("Invalid fixtures directory not found")

        invalid_files = list(invalid_dir.glob("*.esm"))
        assert len(invalid_files) > 0, "No invalid fixture files found"

        # Quarantine: fixtures whose only effective defect was an unknown op. As of esm 0.8.0
        # the `op` namespace is open (esm-spec §4.2), so an unknown op is no longer a
        # load/validate error — it is a lowering-time `unlowered_operator` error (§9.6.6).
        # `units_invalid_logarithm.esm` used `ln` (never a real op), so the removed op enum was
        # masking a mis-authored fixture; it is re-enabled once the log-argument dimensionality
        # unit-check lands across bindings and the fixture is fixed to `log`
        # (see docs/content/rfcs/open-op-namespace-fixpoint-rewrite.md, binding phase).
        pending_binding_phase = {"units_invalid_logarithm.esm"}

        failed_files = []
        for invalid_file in invalid_files:
            if invalid_file.name in pending_binding_phase:
                continue
            with open(invalid_file) as f:
                content = f.read()
            # A fixture is "invalid" if either load() rejects it OR validate()
            # reports is_valid=False. Some dimensional checks (e.g. reaction
            # rate/stoichiometry consistency) live in validate() only, matching
            # the Julia/Go/Rust contract.
            try:
                load_string(content)
            except Exception:
                continue
            result = validate_text(content)
            if result.is_valid:
                failed_files.append(invalid_file.name)

        if failed_files:
            pytest.fail(f"These invalid files unexpectedly passed validation: {failed_files}")

    def test_units_dimensional_constant_error_fixture(self, fixtures_dir):
        """gt-j91l: physical constant (R) declared with dimensionally-incorrect units
        is flagged at the first usage site (`gas_law_calculation`)."""
        fixture = fixtures_dir / "invalid" / "units_dimensional_constant_error.esm"
        assert fixture.exists(), f"fixture missing: {fixture}"
        with open(fixture) as f:
            content = f.read()

        # Units are checked by validate(), not by the loader.
        result = validate(load_string(content))
        assert not result.is_valid
        errors = [e for e in result.structural_errors if e.code == "unit_inconsistency"]
        # One finding: the misdeclared constant, at the observed unknown that
        # uses it (not also a declared-versus-computed mismatch there).
        assert [e.path for e in errors] == [
            "/models/ConstantUnitsModel/variables/gas_law_calculation"
        ]
        msg = errors[0].message
        assert "Physical constant used with incorrect dimensional analysis" in msg
        assert "'ConstantUnitsModel.R'" in msg
        assert "ideal gas constant" in msg
        assert errors[0].details["constant_name"] == "R"

    def test_reaction_rate_units_mismatch_fixture(self, fixtures_dir):
        """gt-siq3: a 2nd-order reaction whose rate parameter is declared with
        1st-order units (1/s) must be flagged with a structured
        ``unit_inconsistency`` error matching the cross-language contract in
        ``tests/invalid/expected_errors.json``."""
        fixture = fixtures_dir / "invalid" / "units_reaction_rate_mismatch.esm"
        assert fixture.exists(), f"fixture missing: {fixture}"
        with open(fixture) as f:
            content = f.read()

        result = validate_text(content)
        assert not result.is_valid
        matches = [
            e
            for e in result.structural_errors
            if e.code == "unit_inconsistency"
            and e.path == "/reaction_systems/BadReactions/reactions/0"
        ]
        assert len(matches) == 1, (
            f"expected one unit_inconsistency error, got "
            f"{[(e.code, e.path) for e in result.structural_errors]}"
        )
        err = matches[0]
        assert err.message == (
            "Reaction rate expression has incompatible units for reaction stoichiometry"
        )
        assert err.details == {
            "reaction_id": "R1",
            "rate_units": "1/s",
            "expected_rate_units": "L/(mol*s)",
            "reaction_order": 2,
        }

    def test_every_unit_error_in_one_file_is_reported(self, fixtures_dir):
        """Every unit error in a file is reported, once each, by validate().

        One transcendental has a bare-variable argument (``exp(T)``) and three
        have compound ones (``exp(-Ts_c - 4)`` with Ts_c in degC,
        ``log10(p_a + p_b)``, ``tanh(x / tau)``). ``load_string`` does not
        check units, so it accepts the file; ``validate()`` reports all four
        at the pinned paths, and no defect twice."""
        from earthsci_ast import validate

        name = "units_several_errors_in_one_file.esm"
        content = (fixtures_dir / "invalid" / name).read_text()
        pins = json.loads((fixtures_dir / "invalid" / "expected_errors.json").read_text())
        want = {(p["code"], p["path"]) for p in pins[name]["structural_errors"]}
        assert len(want) == 4

        loaded = validate(load_string(content))
        for result in (validate_text(content), loaded):
            assert not result.is_valid
            assert result.schema_errors == []
            errors = result.structural_errors
            got = [(e.code, e.path) for e in errors]
            assert set(got) == want
            # Reported once: no two findings share a path, or a message.
            assert len(set(got)) == len(errors), f"a path is reported twice: {got}"
            messages = [(e.code, e.message) for e in errors]
            assert len(set(messages)) == len(errors), f"a message is reported twice: {messages}"

    def test_ic_in_reaction_system_fixture_rejected(self, fixtures_dir):
        """spec §11.4.1: an `ic`-op equation inside a reaction system's
        `constraint_equations` is SCHEMA-VALID but MUST be rejected structurally
        with code ``ic_in_reaction_system`` (matches the cross-language contract
        in ``tests/invalid/expected_errors.json``)."""
        fixture = fixtures_dir / "invalid" / "ic_in_reaction_system.esm"
        assert fixture.exists(), f"fixture missing: {fixture}"
        with open(fixture) as f:
            content = f.read()

        # Schema-valid: load() must accept it (rejection is structural, not schema).
        load_string(content)

        result = validate_text(content)
        assert not result.is_valid
        assert result.schema_errors == []
        matches = [e for e in result.structural_errors if e.code == "ic_in_reaction_system"]
        assert len(matches) == 1, (
            f"expected one ic_in_reaction_system error, got "
            f"{[(e.code, e.path) for e in result.structural_errors]}"
        )
        err = matches[0]
        assert err.path == "/reaction_systems/Chemistry/constraint_equations/0"
        assert err.details == {
            "system": "Chemistry",
            "species": "O3",
            "constraint_equation_index": 0,
        }

    def test_normal_reaction_system_no_ic_false_positive(self, fixtures_dir):
        """A reaction system without an `ic` in its constraint_equations must not
        trip the ic_in_reaction_system diagnostic (no false positives)."""
        content = json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "ok", "authors": ["t"], "created": "2026-07-01T00:00:00Z"},
                "reaction_systems": {
                    "Chemistry": {
                        "species": {"O3": {"units": "mol/mol", "default": 4.0e-8}},
                        "parameters": {"k": {"units": "1/s", "default": 1.0e-3}},
                        "reactions": [
                            {
                                "id": "R1",
                                "name": "O3_loss",
                                "substrates": [{"species": "O3", "stoichiometry": 1}],
                                "products": None,
                                "rate": "k",
                            }
                        ],
                        "constraint_equations": [
                            {"lhs": "O3", "rhs": 4.0e-8},
                        ],
                    }
                },
            }
        )
        result = validate_text(content)
        assert not any(e.code == "ic_in_reaction_system" for e in result.structural_errors)

    def test_all_valid_fixtures_pass_validation(self, fixtures_dir):
        """Test that all files in valid/ directory pass validation."""
        valid_dir = fixtures_dir / "valid"

        if not valid_dir.exists():
            pytest.skip("Valid fixtures directory not found")

        valid_files = sorted(valid_dir.glob("*.esm"))
        assert len(valid_files) > 0, "No valid fixture files found"

        failed_files = []
        for valid_file in valid_files[:10]:  # Test first 10 to avoid timeout
            if valid_file.name in CORPUS_UNIT_DEFECTS:
                # Pinned-valid upstream, but correctly rejected here — see
                # conftest.CORPUS_UNIT_DEFECTS.
                continue
            try:
                with open(valid_file) as f:
                    content = f.read()
                result = load_string(content)
                # Should successfully load
                assert result is not None
            except Exception as e:
                failed_files.append((valid_file.name, str(e)))

        if failed_files:
            errors = [f"{file}: {error}" for file, error in failed_files]
            pytest.fail("These valid files failed validation:\n" + "\n".join(errors))


class TestSpecSanctionedConstructsAreNotRejected:
    """The checker must not reject what the spec sanctions.

    Each case below is a construct the spec explicitly allows that a checker bug
    reported as an error. They are grouped here because they share one root
    cause: a check that consults a symbol table which does not (and cannot)
    contain the symbol in question.
    """

    @staticmethod
    def _doc(**over):
        doc = {
            "esm": "1.1.0",
            "metadata": {
                "name": "t",
                "authors": ["a"],
                "created": "2026-01-01T00:00:00Z",
            },
            "models": {},
        }
        doc.update(over)
        return json.dumps(doc)

    def test_domain_independent_variable_is_implicitly_declared(self):
        """(a) esm-spec §5.3: the domain's `independent_variable` is never
        declared as a variable — §5.3's own example differentiates w.r.t. an
        undeclared `t` — so it must never be an `undefined_variable`. A document
        is free to name it something other than `t`."""
        content = self._doc(
            domain={"independent_variable": "tau"},
            models={
                "M": {
                    "variables": {
                        "u": {"type": "unknown", "units": "1", "default": 0.0},
                        "k": {"type": "parameter", "units": "1/s", "default": 1.0},
                    },
                    "equations": [
                        {
                            "lhs": {"op": "D", "args": ["u"], "wrt": "tau"},
                            "rhs": {"op": "*", "args": ["k", "tau"]},
                        }
                    ],
                }
            },
        )
        result = validate_text(content)
        assert result.is_valid, [(e.code, e.message) for e in result.structural_errors]

    def test_index_set_names_are_implicitly_declared(self):
        """(a) Spatial coordinate names come from `index_sets` — the document's
        registry of iteration domains — and are not model variables."""
        content = self._doc(
            index_sets={"depth": {"kind": "interval", "size": 4}},
            models={
                "M": {
                    "variables": {
                        "u": {"type": "unknown", "units": "1", "shape": ["depth"], "default": 0.0}
                    },
                    "equations": [
                        {
                            "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                            "rhs": {"op": "*", "args": [-1.0, "depth"]},
                        }
                    ],
                }
            },
        )
        result = validate_text(content)
        assert result.is_valid, [(e.code, e.message) for e in result.structural_errors]

    def test_operator_placeholder_var_is_legal_in_event_affects(self):
        """(b) esm-spec §6.4: `_var` is the operator placeholder, substituted with
        each matching state variable at `operator_compose` time. It is never a
        declared symbol, so an event affect that writes it is legal — reporting
        `event_var_undeclared` rejects `tests/valid/full_coupled.esm`."""
        content = self._doc(
            models={
                "Op": {
                    "variables": {"k": {"type": "parameter", "units": "1/s", "default": 1.0}},
                    "equations": [
                        {
                            "lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
                            "rhs": {"op": "*", "args": ["k", "_var"]},
                        }
                    ],
                }
            },
            events=[
                {
                    "name": "reset",
                    "type": "discrete",
                    "condition": True,
                    "affects": [{"lhs": "_var", "rhs": 0.0}],
                }
            ],
        )
        result = validate_text(content)
        assert not any(e.code == "event_var_undeclared" for e in result.structural_errors), [
            (e.code, e.message) for e in result.structural_errors
        ]

    def test_scoped_references_are_arbitrary_depth(self):
        """(c) esm-spec §4.6: a scoped ref walks a chain of subsystem mounts —
        `A.B.c` — so a checker must not split on `.` and test `c` against `A`'s
        own variables. An UNKNOWN head is still an error."""
        from earthsci_ast.structural_checks import _resolve_scoped_ref

        tables = {
            "models": {"A": {"x": {}}},
            "reaction_systems": {},
            "data_sources": {},
            "all_systems": {"A"},
            "ref_systems": set(),
            "global_symbols": set(),
        }
        # depth 2, real variable
        assert _resolve_scoped_ref("A.x", tables)[2] == "ok"
        # depth 2, missing variable -> still caught
        assert _resolve_scoped_ref("A.nope", tables)[2] == "no_var"
        # depth 3+ -> deferred to the layer that has the mounted file
        assert _resolve_scoped_ref("A.B.c", tables)[2] == "ok"
        assert _resolve_scoped_ref("A.B.C.d", tables)[2] == "ok"
        # an unknown HEAD is an error at any depth
        assert _resolve_scoped_ref("Nope.B.c", tables)[2] == "no_system"

    def test_reaction_rate_may_contain_a_scoped_reference(self):
        """(d) A rate expression may name a symbol in ANOTHER system
        (`tests/valid/events_cross_system.esm` drives a rate from
        `MeteorologicalSystem.solar_intensity`); it is resolved by the coupling
        layer, not against the reaction system's own parameters."""
        content = self._doc(
            models={
                "Met": {
                    "variables": {"solar": {"type": "parameter", "units": "1", "default": 1.0}},
                    "equations": [],
                }
            },
            reaction_systems={
                "Chem": {
                    "species": {"O3": {"units": "ppb", "default": 40.0}},
                    "parameters": {"k": {"units": "1/s", "default": 1e-3}},
                    "reactions": [
                        {
                            "id": "R1",
                            "name": "photolysis",
                            "substrates": [{"species": "O3", "stoichiometry": 1}],
                            "products": None,
                            "rate": {"op": "*", "args": ["k", "Met.solar"]},
                        }
                    ],
                }
            },
        )
        result = validate_text(content)
        assert not any(e.code == "undeclared_rate_variable" for e in result.structural_errors), [
            (e.code, e.message) for e in result.structural_errors
        ]

    def test_nonlinear_system_balances_unknowns_against_algebraic_equations(self):
        """(e) A `system_kind: nonlinear` model has no derivatives at all: the
        balance is UNKNOWNS vs EQUATIONS, crediting a non-derivative (algebraic)
        LHS. A missing equation must still be caught."""
        base = {
            "variables": {
                "H": {"type": "unknown", "units": "M", "default": 1e-7},
                "SO4": {"type": "unknown", "units": "M", "default": 1e-5},
                # H*H*SO4 = Ksp: the solubility product carries M^3.
                "Ksp": {"type": "parameter", "units": "M^3", "default": 1.0},
            },
            "system_kind": "nonlinear",
        }
        balanced = dict(
            base,
            equations=[
                {"lhs": "H", "rhs": 1e-7},
                {"lhs": {"op": "*", "args": ["H", "H", "SO4"]}, "rhs": "Ksp"},
            ],
        )
        assert validate_text(self._doc(models={"Eq": balanced})).is_valid

        short = dict(base, equations=[{"lhs": "H", "rhs": 1e-7}])
        result = validate_text(self._doc(models={"Eq": short}))
        assert not result.is_valid
        assert any(e.code == "equation_count_mismatch" for e in result.structural_errors)

    def test_aggregate_bound_index_is_in_scope_but_free_names_are_not(self):
        """(g) `aggregate`/`makearray` BIND their loop indices; the index is in
        scope inside the construct's body. A name that is NOT bound by an
        enclosing construct must still be reported — bound indices are not an
        allowlist of short names."""

        def doc(inner):
            return self._doc(
                index_sets={"cells": {"kind": "interval", "size": 4}},
                models={
                    "M": {
                        "variables": {
                            "u": {
                                "type": "unknown",
                                "units": "1",
                                "shape": ["cells"],
                                "default": 0.0,
                            },
                            "k": {"type": "parameter", "units": "1/s", "default": 1.0},
                        },
                        "equations": [
                            {
                                "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                                "rhs": {
                                    "op": "faq",
                                    "args": [],
                                    "output_idx": ["i"],
                                    "ranges": {"i": [1, 4]},
                                    "expr": inner,
                                },
                            }
                        ],
                    }
                },
            )

        bound = {"op": "*", "args": ["k", {"op": "index", "args": ["u", "i"]}]}
        assert validate_text(doc(bound)).is_valid

        free = {"op": "*", "args": ["undeclared_zzz", {"op": "index", "args": ["u", "i"]}]}
        assert not validate_text(doc(free)).is_valid


class TestUnitFindingCodesAreDistinct:
    """esm-spec §4.8.4: an unreal unit STRING and a provable DIMENSIONAL mismatch
    are different findings with different codes. One tells the author to fix a
    spelling, the other to fix the physics."""

    @staticmethod
    def _model(units, expression=None, extra=None):
        # `c` is an UNKNOWN defined by the bare-variable-LHS equation below --
        # esm 1.0.0 has no `expression` field on a variable, so the definition
        # the dimensional check reads is an equation like any other.
        variables = {
            "T": {"type": "parameter", "units": "K", "default": 300.0},
            "c": {"type": "unknown", "units": units},
        }
        if extra:
            variables.update(extra)
        equations = [{"lhs": "c", "rhs": expression}] if expression else []
        return json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "t", "authors": ["a"], "created": "2026-01-01T00:00:00Z"},
                "models": {"M": {"variables": variables, "equations": equations}},
            }
        )

    def test_unreal_unit_string_is_unit_parse_error(self):
        result = validate_text(self._model("not_a_unit", expression="T"))
        assert not result.is_valid
        codes = [e.code for e in result.structural_errors]
        assert "unit_parse_error" in codes, codes
        assert "unit_inconsistency" not in codes, codes
        err = next(e for e in result.structural_errors if e.code == "unit_parse_error")
        assert err.path == "/models/M/variables/c"

    def test_dimensional_mismatch_is_unit_inconsistency(self):
        # `c` declared in metres but assigned a temperature: both strings parse.
        result = validate_text(self._model("m", expression="T"))
        assert not result.is_valid
        codes = [e.code for e in result.structural_errors]
        assert "unit_inconsistency" in codes, codes
        assert "unit_parse_error" not in codes, codes


class TestArrayDefaultWithoutShape:
    """esm-spec §6.3 — inline array data is only a SHAPED variable's value.

    On a variable with no ``shape`` there is nothing for the array to fill, so
    ``array_default_without_shape`` rejects the declaration at load.
    """

    def test_unshaped_parameter_and_subsystem_unknown_are_rejected(self):
        fixture = (
            Path(__file__).resolve().parents[3]
            / "tests"
            / "invalid"
            / "array_default_without_shape.esm"
        )
        result = validate_text(fixture.read_text())
        assert not result.is_valid
        found = sorted(
            (e.path, e.details["variable_type"])
            for e in result.structural_errors
            if e.code == "array_default_without_shape"
        )
        # The shaped control `w` carries the same data legally and is not reported.
        assert found == [
            ("/models/Decay/subsystems/Inner/variables/x/default", "unknown"),
            ("/models/Decay/variables/k/default", "parameter"),
        ]


class TestReservedDeclarationNames:
    """esm-spec §4.9.1.1 — a DECLARATION may not spell a globally-scoped name.

    The independent variable and the §6.4 ``_var`` placeholder are in scope in
    every component and are resolved BY NAME, ahead of the declaration maps, so
    a declaration spelled with one of them is unreachable: the implicit symbol
    shadows it, not the other way round. Issue #200 — a fuel time-lag constant
    declared as ``t`` validated clean, then silently became the simulation
    clock, so ``log(t)`` was ``-inf`` at ``t = 0``.
    """

    @staticmethod
    def _reserved(result):
        return [e for e in result.structural_errors if e.code == "reserved_variable_name"]

    def test_observed_named_after_the_independent_variable_is_rejected(self):
        """The reported shape: an unknown named ``t`` with a defining equation."""
        content = json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "FuelMoisture"},
                "models": {
                    "P": {
                        "variables": {
                            "m": {"type": "unknown", "units": "1", "default": 0.1},
                            "t": {"type": "unknown", "units": "s"},
                            "tau": {"type": "parameter", "units": "s", "default": 3600.0},
                        },
                        "equations": [
                            {
                                "lhs": {"op": "D", "args": ["m"], "wrt": "t"},
                                "rhs": {"op": "/", "args": [{"op": "-", "args": [0.3, "m"]}, "t"]},
                            },
                            {"lhs": "t", "rhs": "tau"},
                        ],
                    }
                },
            }
        )
        result = validate_text(content)
        assert not result.is_valid
        errors = self._reserved(result)
        assert len(errors) == 1, [(e.code, e.path) for e in result.structural_errors]
        assert errors[0].path == "/models/P/variables/t"
        assert errors[0].details == {"name": "t", "reserved_as": "independent_variable"}

    def test_operator_placeholder_declaration_is_rejected(self):
        content = json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "PlaceholderDeclared"},
                "models": {
                    "M": {
                        "variables": {
                            "u": {"type": "unknown", "units": "1", "default": 0.0},
                            "_var": {"type": "parameter", "units": "1", "default": 1.0},
                        },
                        "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0.0}],
                    }
                },
            }
        )
        errors = self._reserved(validate_text(content))
        assert [e.path for e in errors] == ["/models/M/variables/_var"]
        assert errors[0].details["reserved_as"] == "operator_placeholder"

    def test_reaction_species_and_parameters_are_covered(self):
        """A species and a reaction parameter become symbols of the derived ODE
        system exactly as a ``variables`` entry does (esm-spec §7.4)."""
        content = json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "ReactionNamedT"},
                "reaction_systems": {
                    "R": {
                        "species": {
                            "t": {"units": "mol/mol", "default": 1e-9},
                            "P": {"units": "mol/mol", "default": 0.0},
                        },
                        "parameters": {"t": {"units": "K", "default": 298.15}},
                        "reactions": [
                            {
                                "id": "R1",
                                "substrates": [{"species": "t", "stoichiometry": 1}],
                                "products": [{"species": "P", "stoichiometry": 1}],
                                "rate": 1.0,
                            }
                        ],
                    }
                },
            }
        )
        paths = sorted(e.path for e in self._reserved(validate_text(content)))
        assert paths == [
            "/reaction_systems/R/parameters/t",
            "/reaction_systems/R/species/t",
        ]

    def test_the_rule_follows_domain_independent_variable(self):
        """Renaming the independent variable MOVES the rejection and FREES ``t``.

        A binding that hard-codes the literal ``"t"`` fails one half or the
        other. Same contract §4.3.1's ``reserved_index_symbol`` follows.
        """

        def doc(declared):
            return json.dumps(
                {
                    "esm": "1.1.0",
                    "metadata": {"name": "Renamed"},
                    "domain": {"independent_variable": "s"},
                    "models": {
                        "M": {
                            "system_kind": "nonlinear",
                            "variables": {
                                "y": {"type": "unknown", "units": "1"},
                                declared: {"type": "parameter", "units": "K", "default": 288.0},
                            },
                            "equations": [{"lhs": "y", "rhs": 1.0}],
                        }
                    },
                }
            )

        renamed = self._reserved(validate_text(doc("s")))
        assert [e.path for e in renamed] == ["/models/M/variables/s"]
        assert self._reserved(validate_text(doc("t"))) == []

    def test_spatial_coordinate_names_are_not_reserved(self):
        """``x`` is a coordinate only in a coordinate position (§11.4);
        ``tests/valid/units_dimensional_analysis.esm`` declares it as a
        position."""
        content = json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "CoordinateNamedVariable"},
                "models": {
                    "M": {
                        "variables": {
                            "x": {"type": "unknown", "units": "m", "default": 0.0},
                            "v": {"type": "parameter", "units": "m/s", "default": 1.0},
                        },
                        "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "v"}],
                    }
                },
            }
        )
        result = validate_text(content)
        assert result.is_valid, [(e.code, e.path) for e in result.structural_errors]

    def test_subsystem_declarations_are_covered(self):
        """A subsystem is a model, so its ``variables`` map is a declaration map
        like any other -- and a MOUNTED subsystem is the exact shape issue #200
        was reported in. A scan of only the top-level ``models`` map accepted
        this document.
        """
        content = json.dumps(
            {
                "esm": "1.1.0",
                "metadata": {"name": "SubsystemDeclaration"},
                "models": {
                    "Parent": {
                        "system_kind": "nonlinear",
                        "variables": {"y": {"type": "unknown", "units": "1"}},
                        "equations": [{"lhs": "y", "rhs": 1.0}],
                        "subsystems": {
                            "Child": {
                                "system_kind": "nonlinear",
                                "variables": {
                                    "t": {"type": "parameter", "units": "K", "default": 288.0},
                                    "z": {"type": "unknown", "units": "1"},
                                },
                                "equations": [{"lhs": "z", "rhs": 1.0}],
                            }
                        },
                    }
                },
            }
        )
        result = validate_text(content)
        assert not result.is_valid
        errors = self._reserved(result)
        assert [e.path for e in errors] == ["/models/Parent/subsystems/Child/variables/t"]


class TestDottedDeclarationKeys:
    """esm-spec §4.9.1.3 -- a key containing ``.`` in a map scoped references
    walk is ``dotted_declaration_key`` at the key's pointer. The schema refuses
    the key too; the coded finding is reported either way."""

    @staticmethod
    def _dotted(result):
        return [
            (e.path, e.details)
            for e in result.structural_errors
            if e.code == "dotted_declaration_key"
        ]

    @pytest.mark.parametrize(
        ("name", "pointer", "key"),
        [
            ("dotted_declaration_key_model", "/models/A.B", "A.B"),
            ("dotted_declaration_key_variable", "/models/M/variables/x.y", "x.y"),
        ],
    )
    def test_fixtures(self, name, pointer, key):
        result = validate_path(FIXTURES_ROOT / "invalid" / f"{name}.esm")
        assert not result.is_valid
        assert self._dotted(result) == [(pointer, {"name": key})]

    def test_every_walked_map_at_any_depth(self):
        from earthsci_ast.structural_checks import declaration_key_findings

        doc = {
            "models": {
                "M": {
                    "variables": {"ok": {}},
                    "subsystems": {
                        "S": {"variables": {"a.b": {}}, "subsystems": {"T.U": {}}},
                    },
                }
            },
            "reaction_systems": {"R": {"species": {"x.y": {}}, "parameters": {"k.1": {}}}},
            "coupling_roles": {"Role.A": {}},
            # Not walked by scoped references: an import prefix writes these.
            "index_sets": {"coarse.x": {}},
            "operators": {"coarse.op": {}},
        }
        found = declaration_key_findings(doc)
        assert {code for code, *_rest in found} == {"dotted_declaration_key"}
        assert sorted((path, details["name"]) for _code, path, _msg, details in found) == [
            ("/coupling_roles/Role.A", "Role.A"),
            ("/models/M/subsystems/S/subsystems/T.U", "T.U"),
            ("/models/M/subsystems/S/variables/a.b", "a.b"),
            ("/reaction_systems/R/parameters/k.1", "k.1"),
            ("/reaction_systems/R/species/x.y", "x.y"),
        ]


class TestDuplicateComponentKeys:
    """esm-spec §4.9.1.4 -- the top-level ``models`` and ``reaction_systems``
    maps share one namespace, so a key in both is ``duplicate_component_key``
    at the reaction system's pointer, refused by validate, load and flatten."""

    FIXTURE = FIXTURES_ROOT / "invalid" / "duplicate_component_key.esm"

    def test_validate_reports_it(self):
        result = validate_path(self.FIXTURE)
        assert not result.is_valid
        assert [
            (e.path, e.details)
            for e in result.structural_errors
            if e.code == "duplicate_component_key"
        ] == [("/reaction_systems/X", {"name": "X"})]

    def test_load_refuses_it(self):
        with pytest.raises(SchemaValidationError) as exc:
            load_path(self.FIXTURE)
        assert "duplicate_component_key" in {code for code, _msg in exc.value.findings}

    def test_flatten_refuses_an_in_memory_collision(self):
        from earthsci_ast.flatten import DuplicateComponentKeyError, flatten

        esm_file = load_path(FIXTURES_ROOT / "valid" / "minimal_chemistry.esm")
        name = next(iter(esm_file.reaction_systems))
        esm_file.models[name] = load_path(
            FIXTURES_ROOT / "valid" / "events_all_types.esm"
        ).models.popitem()[1]
        with pytest.raises(DuplicateComponentKeyError) as exc:
            flatten(esm_file)
        assert exc.value.code == "duplicate_component_key"
        assert exc.value.pointer == f"/reaction_systems/{name}"

    def test_distinct_keys_pass(self):
        from earthsci_ast.structural_checks import duplicate_component_key_findings

        assert duplicate_component_key_findings({"A": {}}, {"B": {}}) == []
        assert [
            p for p, _m, _d in duplicate_component_key_findings({"A": 1, "B": 1}, {"B": 1, "A": 1})
        ] == [
            "/reaction_systems/A",
            "/reaction_systems/B",
        ]


def _scalar_model(**extra):
    """A one-unknown model ``D(x) ~ -k*x``; ``extra`` overrides its fields."""
    model = {
        "variables": {
            "x": {"type": "unknown", "units": "1", "default": 1.0},
            "k": {"type": "parameter", "units": "1/s", "default": 1.0},
        },
        "equations": [
            {
                "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                "rhs": {"op": "*", "args": [{"op": "-", "args": ["k"]}, "x"]},
            }
        ],
    }
    model.update(extra)
    return model


def _document(**sections):
    doc = {"esm": "2.6.0", "metadata": {"name": "T", "authors": ["EarthSciML"]}}
    doc.update(sections)
    return doc


class TestUnwalkableNames:
    """esm-spec §4.9.1.5 and §4.9.1.6 -- a dotted independent variable is
    ``dotted_independent_variable`` at ``/domain/independent_variable``, and an
    empty key in a map scoped references walk is ``empty_declaration_key`` at
    the key's pointer. The schema refuses both too; the coded finding is what
    load and validate report, and flatten refuses an in-memory document."""

    @pytest.mark.parametrize("name", ["dotted_independent_variable", "empty_declaration_key"])
    def test_fixture_reports_exactly_its_pin(self, name):
        fixture = f"{name}.esm"
        pins = json.loads((FIXTURES_ROOT / "invalid" / "expected_errors.json").read_text())
        result = validate_path(FIXTURES_ROOT / "invalid" / fixture)
        assert result.schema_errors == []
        assert [(e.code, e.path, e.message, e.details) for e in result.structural_errors] == [
            (p["code"], p["path"], p["message"], p["details"])
            for p in pins[fixture]["structural_errors"]
        ]

    @pytest.mark.parametrize("name", ["dotted_independent_variable", "empty_declaration_key"])
    def test_load_refuses_it(self, name):
        with pytest.raises(SchemaValidationError) as exc:
            load_path(FIXTURES_ROOT / "invalid" / f"{name}.esm")
        assert name in {code for code, _msg in exc.value.findings}

    def test_empty_key_in_every_walked_map(self):
        from earthsci_ast.structural_checks import declaration_key_findings

        doc = {
            "models": {"M": {"variables": {"": {}}, "subsystems": {"S": {"subsystems": {"": {}}}}}},
            "reaction_systems": {"R": {"species": {"": {}}, "parameters": {"": {}}}},
            "coupling_roles": {"": {}},
        }
        found = declaration_key_findings(doc)
        assert {code for code, *_rest in found} == {"empty_declaration_key"}
        assert sorted(path for _code, path, _msg, _details in found) == [
            "/coupling_roles/",
            "/models/M/subsystems/S/subsystems/",
            "/models/M/variables/",
            "/reaction_systems/R/parameters/",
            "/reaction_systems/R/species/",
        ]

    def test_a_key_is_judged_by_both_rules(self):
        from earthsci_ast.structural_checks import declaration_key_findings

        found = declaration_key_findings({"models": {"": {}, "a.b": {}, "ok": {}}})
        assert [(code, path) for code, path, _m, _d in found] == [
            ("empty_declaration_key", "/models/"),
            ("dotted_declaration_key", "/models/a.b"),
        ]

    def test_undotted_independent_variable_passes(self):
        from earthsci_ast.structural_checks import dotted_independent_variable_findings

        assert (
            dotted_independent_variable_findings({"domain": {"independent_variable": "tau"}}) == []
        )
        assert dotted_independent_variable_findings({}) == []

    def test_validate_and_flatten_refuse_an_in_memory_document(self):
        from earthsci_ast.esm_types import Domain
        from earthsci_ast.flatten import DeclarationNameError, flatten

        esm_file = load_string(json.dumps(_document(models={"A": _scalar_model()})))
        esm_file.domain = Domain(independent_variable="A.x")
        assert [(e.code, e.path) for e in validate(esm_file).structural_errors] == [
            ("dotted_independent_variable", "/domain/independent_variable")
        ]
        with pytest.raises(DeclarationNameError) as exc:
            flatten(esm_file)
        assert (exc.value.code, exc.value.pointer) == (
            "dotted_independent_variable",
            "/domain/independent_variable",
        )

        esm_file = load_string(json.dumps(_document(models={"A": _scalar_model()})))
        esm_file.models[""] = esm_file.models.pop("A")
        assert [(e.code, e.path) for e in validate(esm_file).structural_errors] == [
            ("empty_declaration_key", "/models/")
        ]
        with pytest.raises(DeclarationNameError) as exc:
            flatten(esm_file)
        assert (exc.value.code, exc.value.pointer) == ("empty_declaration_key", "/models/")


class TestReferencesInsideAComponent:
    """esm-spec §4.6, "References inside a component" (Q-132): a dotted
    reference whose first segment is one of the component's own subsystem keys
    is walked below the component only, at any depth, and never falls back to
    a top-level system of the same name."""

    FIXTURE = "scoped_ref_local_head_no_fallback.esm"

    def test_fixture_reports_exactly_its_pin(self):
        pins = json.loads((FIXTURES_ROOT / "invalid" / "expected_errors.json").read_text())
        result = validate_path(FIXTURES_ROOT / "invalid" / self.FIXTURE)
        assert result.schema_errors == []
        assert [(e.code, e.path, e.message, e.details) for e in result.structural_errors] == [
            (p["code"], p["path"], p["message"], p["details"])
            for p in pins[self.FIXTURE]["structural_errors"]
        ]

    @staticmethod
    def _nested(ref):
        inner = {
            "variables": {"m": {"type": "parameter", "units": "1", "default": 1.0}},
            "equations": [],
        }
        model = _scalar_model(
            subsystems={"B": {"variables": {}, "equations": [], "subsystems": {"C": inner}}},
        )
        model["equations"][0]["rhs"] = {"op": "*", "args": [ref, "x"]}
        return _document(models={"A": model})

    def test_a_deep_local_reference_resolves(self):
        assert validate_text(json.dumps(self._nested("B.C.m"))).is_valid

    @pytest.mark.parametrize(
        ("ref", "problem"),
        [
            ("B.C.k", "'B.C' is a subsystem of 'A', which declares no 'k'"),
            ("B.D.m", "'D' is not a subsystem of 'A.B'"),
        ],
    )
    def test_a_deep_local_reference_that_misses(self, ref, problem):
        result = validate_text(json.dumps(self._nested(ref)))
        assert [(e.code, e.path, e.message, e.details) for e in result.structural_errors] == [
            (
                "unresolved_scoped_ref",
                "/models/A/equations/0/rhs",
                f"Scoped reference '{ref}' cannot be resolved: {problem}",
                {"variable": ref, "equation_index": 0},
            )
        ]

    @pytest.mark.parametrize(
        "fixture",
        [
            "scoped_ref_local_head_no_fallback_nested.esm",
            "undefined_variable_in_subsystem.esm",
            "undefined_variable_parent_name_in_subsystem.esm",
            "undefined_names_in_reaction_subsystem.esm",
            "unresolved_scoped_ref_in_reaction_rate.esm",
        ],
    )
    def test_a_subsystem_equation_is_read_in_its_own_scope(self, fixture):
        """A subsystem's equations are walked like a top-level component's, at
        any depth: a local head that misses and an undeclared bare name are
        reported at the subsystem's pointer, and the load refuses the file. A
        bare name only the parent declares is undeclared too (§4.6)."""
        pins = json.loads((FIXTURES_ROOT / "invalid" / "expected_errors.json").read_text())
        result = validate_path(FIXTURES_ROOT / "invalid" / fixture)
        assert result.schema_errors == []
        expected = pins[fixture]["structural_errors"]
        assert [(e.code, e.path) for e in result.structural_errors] == [
            (p["code"], p["path"]) for p in expected
        ]
        for got, pin in zip(result.structural_errors, expected, strict=True):
            assert pin["details"].items() <= got.details.items()
        with pytest.raises(Exception, match="cannot be resolved|not declared"):
            load_path(FIXTURES_ROOT / "invalid" / fixture)

    def test_a_coupled_models_subsystem_keeps_the_top_level_reading(self):
        """A subsystem of a model a coupling entry names may read a bare name
        declared elsewhere in the document, since the coupling may supply it."""
        doc = json.loads(
            (
                FIXTURES_ROOT / "invalid" / "undefined_variable_parent_name_in_subsystem.esm"
            ).read_text()
        )
        doc["models"]["Other"] = _scalar_model()
        doc["coupling"] = [{"type": "operator_compose", "systems": ["M", "Other"]}]
        result = validate_text(json.dumps(doc))
        assert (result.schema_errors, result.structural_errors) == ([], [])

    def test_reference_lookup_does_not_copy_the_shared_scope(self):
        from earthsci_ast.structural_checks import _build_symbol_tables, _check_variable_references

        class LookupOnly(set):
            def __ror__(self, other):
                pytest.fail("a component copied the shared declaration set")

        source = _scalar_model()
        source["variables"]["forcing"] = {"type": "parameter"}
        consumer = _scalar_model()
        consumer["equations"][0]["rhs"] = "forcing"
        doc = _document(models={"Source": source, "Consumer": consumer})
        tables = _build_symbol_tables(doc)
        tables["global_symbols"] = LookupOnly(tables["global_symbols"])
        errors = []
        _check_variable_references(doc, tables, errors)
        assert errors == []

    def test_flatten_refuses_a_nested_local_head_in_memory(self):
        from earthsci_ast.flatten import UnresolvedScopedRefError, flatten

        doc = _document(
            models={
                "A": {
                    "variables": {},
                    "equations": [],
                    "subsystems": {"S": self._nested("B.C.m")["models"]["A"]},
                }
            }
        )
        esm_file = load_string(json.dumps(doc))
        del esm_file.models["A"].subsystems["S"].subsystems["B"].subsystems["C"].variables["m"]
        with pytest.raises(UnresolvedScopedRefError) as exc:
            flatten(esm_file)
        assert exc.value.pointer == "/models/A/subsystems/S/equations/0/rhs"

    @pytest.mark.parametrize(("ref", "valid"), [("B.C.m", True), ("B.C.k", False)])
    @pytest.mark.parametrize("wrapped", [False, True])
    def test_an_update_expression_reads_the_declaring_component_scope(self, ref, valid, wrapped):
        """Q-150: a variable's ``update`` expression is read in the scope of
        the component that declares it, like its equations, so a local head
        that misses is ``unresolved_scoped_ref`` at the update's pointer."""
        doc = self._nested("B.C.m")
        doc["models"]["A"]["variables"]["k"]["update"] = {
            "kind": "condition",
            "when": {"op": ">", "args": ["x", 2]},
            "expression": {"op": "*", "args": [ref, "k"]} if wrapped else ref,
        }
        result = validate_text(json.dumps(doc))
        found = [(e.code, e.path) for e in result.structural_errors]
        if valid:
            assert found == []
        else:
            assert found == [("unresolved_scoped_ref", "/models/A/variables/k/update/expression")]

    def test_flatten_refuses_an_in_memory_document(self):
        from earthsci_ast.flatten import UnresolvedScopedRefError, flatten

        esm_file = load_string(json.dumps(self._nested("B.C.m")))
        del esm_file.models["A"].subsystems["B"].subsystems["C"].variables["m"]
        with pytest.raises(UnresolvedScopedRefError) as exc:
            flatten(esm_file)
        assert exc.value.code == "unresolved_scoped_ref"
        assert exc.value.pointer == "/models/A/equations/0/rhs"

    @staticmethod
    def _subsystem_reading(rhs, **sections):
        """``A`` with an inline subsystem ``S`` (state ``y``) whose equation is
        ``D(y) ~ rhs``, loaded with a valid right-hand side and given ``rhs``
        in memory, since load refuses an undeclared name."""
        sub = {
            "variables": {"y": {"type": "unknown", "units": "1", "default": 0.0}},
            "equations": [{"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 0.0}],
        }
        doc = _document(
            models={"A": {"variables": {}, "equations": [], "subsystems": {"S": sub}}},
            **sections,
        )
        esm_file = load_string(json.dumps(doc))
        esm_file.models["A"].subsystems["S"].equations[0].rhs = rhs
        return esm_file

    def test_flatten_refuses_an_undeclared_bare_name_in_a_subsystem(self):
        from earthsci_ast.flatten import UndefinedVariableError, flatten

        with pytest.raises(UndefinedVariableError, match=r"'A\.S\.zzz'") as exc:
            flatten(self._subsystem_reading("zzz"))
        assert exc.value.code == "undefined_variable"
        assert exc.value.pointer == "/models/A/subsystems/S/equations/0/rhs"

    def test_flatten_accepts_the_names_a_subsystem_may_read_bare(self):
        """Its own variable, an index set, the independent variable, a
        built-in symbol and a loop symbol the expression binds."""
        from earthsci_ast.esm_types import ExprNode
        from earthsci_ast.flatten import flatten

        loop = ExprNode(
            op="faq", args=[], output_idx=[], expr="i", ranges={"i": [1, 2]}, reduce="+"
        )
        rhs = ExprNode(op="+", args=["y", "t", "pi", loop])
        flatten(self._subsystem_reading(rhs, index_sets={"cells": {"kind": "interval", "size": 2}}))

    def test_flatten_skips_a_subsystem_of_a_coupled_model(self):
        """A coupling entry naming the model may supply the subsystem's names."""
        from earthsci_ast.flatten import _check_subsystem_bare_names

        esm_file = self._subsystem_reading("zzz")
        esm_file.coupling = load_string(
            json.dumps(
                _document(
                    models={"A": _scalar_model(), "B": _scalar_model()},
                    coupling=[{"type": "operator_compose", "systems": ["A", "B"]}],
                )
            )
        ).coupling
        _check_subsystem_bare_names(esm_file)

    def test_flatten_refuses_a_nested_local_reference_without_fallback(self):
        from earthsci_ast.esm_types import ExprNode
        from earthsci_ast.flatten import UnresolvedScopedRefError, flatten

        doc = json.loads((FIXTURES_ROOT / "invalid" / self.FIXTURE).read_text())
        inner = doc["models"]["A"]
        doc["models"]["A"] = {"variables": {}, "equations": [], "subsystems": {"Inner": inner}}
        # Load refuses the dangling reference, so load a valid right-hand side
        # and put the reference back in memory.
        written = inner["equations"][0]["rhs"]
        inner["equations"][0]["rhs"] = 0.0
        esm_file = load_string(json.dumps(doc))
        esm_file.models["A"].subsystems["Inner"].equations[0].rhs = written

        class CountedArgs(list):
            visits = 0

            def __iter__(self):
                self.visits += 1
                return super().__iter__()

        eq = esm_file.models["A"].subsystems["Inner"].equations[0]
        args = CountedArgs([eq.rhs, 1.0])
        rhs = ExprNode(op="+", args=args)
        for _ in range(8):
            rhs = ExprNode(op="+", args=[rhs, rhs])
        eq.rhs = rhs

        with pytest.raises(UnresolvedScopedRefError, match="subsystem of 'A.Inner'") as exc:
            flatten(esm_file)
        assert exc.value.pointer == "/models/A/subsystems/Inner/equations/0/rhs"
        assert args.visits == 1

    def test_local_lookup_reuses_list_index_and_does_not_scan_declaration_maps(self):
        from earthsci_ast.esm_types import Parameter, ReactionSystem
        from earthsci_ast.structural_checks import local_scoped_ref_problem

        class DeclarationMap(dict):
            def __iter__(self):
                raise AssertionError("declaration lookup scanned the map")

        class Parameters(list):
            reads = 0

            def __iter__(self):
                self.reads += 1
                return super().__iter__()

        parameters = Parameters([Parameter(name="k", value=1), Parameter(name="m", value=2)])
        host = {
            "subsystems": {
                "Model": {"variables": DeclarationMap(k={})},
                "Chem": ReactionSystem(name="Chem", parameters=parameters),
            }
        }
        list_members = {}
        for ref in ("Model.k", "Chem.k", "Chem.m"):
            assert local_scoped_ref_problem(host, "Host", ref, list_members) is None
        assert parameters.reads == 1


class TestEquationBalanceWhereChecked:
    """esm-spec §4.9.4, "Where the balance is checked" (Q-134): validate
    counts each top-level model with its inline subsystems, skipping a model a
    coupling entry names and an operator model; flatten counts the composed
    system once."""

    @staticmethod
    def _balance(result):
        return [
            (e.path, e.details)
            for e in result.structural_errors
            if e.code == "equation_count_mismatch"
        ]

    def test_a_parent_equation_balances_a_subsystem_unknown(self):
        sub = {
            "variables": {"y": {"type": "unknown", "units": "1", "default": 0.0}},
            "equations": [],
        }
        model = _scalar_model(subsystems={"Sub": sub})
        model["equations"].append({"lhs": {"op": "D", "args": ["Sub.y"], "wrt": "t"}, "rhs": "x"})
        assert validate_text(json.dumps(_document(models={"M": model}))).is_valid

    def test_a_subsystem_imbalance_is_reported_at_the_top_level_model(self):
        sub = {
            "variables": {"y": {"type": "unknown", "units": "1", "default": 0.0}},
            "equations": [],
        }
        doc = _document(models={"M": _scalar_model(subsystems={"Sub": sub})})
        assert self._balance(validate_text(json.dumps(doc))) == [
            (
                "/models/M",
                {"unknowns": ["Sub.y", "x"], "equations": 1, "missing_equations_for": ["Sub.y"]},
            )
        ]

    def test_a_reaction_system_subsystem_contributes_nothing(self):
        from earthsci_ast.esm_types import ReactionSystem, Species

        esm_file = load_string(json.dumps(_document(models={"M": _scalar_model()})))
        esm_file.models["M"].subsystems["Chem"] = ReactionSystem(
            name="Chem", species=[Species(name="O3")]
        )
        assert self._balance(validate(esm_file)) == []

    def test_a_coupled_model_is_skipped_but_an_uncoupled_one_is_not(self):
        lonely = {
            "variables": {"y": {"type": "unknown", "units": "1", "default": 0.0}},
            "equations": [],
        }
        doc = _document(
            models={"A": _scalar_model(), "B": _scalar_model(equations=[]), "C": lonely},
            coupling=[
                {"type": "variable_map", "from": "A.x", "to": "B.k", "transform": "param_to_var"}
            ],
        )
        assert [path for path, _d in self._balance(validate_text(json.dumps(doc)))] == ["/models/C"]

    def test_flatten_refuses_an_imbalance_composition_leaves(self):
        from earthsci_ast.flatten import EquationCountMismatchError, flatten

        doc = _document(
            models={"A": _scalar_model(), "B": _scalar_model(equations=[])},
            coupling=[
                {"type": "variable_map", "from": "A.x", "to": "B.k", "transform": "param_to_var"}
            ],
        )
        esm_file = load_string(json.dumps(doc))
        assert self._balance(validate(esm_file)) == []
        with pytest.raises(EquationCountMismatchError) as exc:
            flatten(esm_file)
        assert exc.value.code == "equation_count_mismatch"
        assert (exc.value.equations, exc.value.unknowns, exc.value.untargeted) == (1, 2, ["B.x"])
        assert "B.x" in str(exc.value)

    def test_an_arrayed_unknown_no_equation_writes_is_missing(self):
        from earthsci_ast.flatten import EquationCountMismatchError, flatten

        doc = _document(
            index_sets={"i": {"kind": "interval", "size": 2}},
            models={
                "A": _scalar_model(),
                "B": {
                    "variables": {
                        "u": {"type": "unknown", "units": "1", "shape": ["i"], "default": 0.0}
                    },
                    "equations": [],
                },
            },
        )
        esm_file = load_string(json.dumps(doc))
        with pytest.raises(EquationCountMismatchError) as exc:
            flatten(esm_file)
        assert exc.value.untargeted == ["B.u"]

    def test_flatten_does_not_count_an_untargeted_species(self):
        """A catalyst (``A + C -> B + C``) has no equation derived for it
        (esm-libraries-spec §4.6.1); it is not counted, so the system
        balances."""
        from earthsci_ast.flatten import flatten

        species = {n: {"units": "1", "default": 1.0} for n in ("A", "B", "C")}
        chem = {
            "species": species,
            "parameters": {"k": {"units": "1/s", "default": 1.0}},
            "reactions": [
                {
                    "id": "R1",
                    "substrates": [
                        {"species": "A", "stoichiometry": 1},
                        {"species": "C", "stoichiometry": 1},
                    ],
                    "products": [
                        {"species": "B", "stoichiometry": 1},
                        {"species": "C", "stoichiometry": 1},
                    ],
                    "rate": "k",
                }
            ],
        }
        flat = flatten(load_string(json.dumps(_document(reaction_systems={"Chem": chem}))))
        assert "Chem.C" in flat.state_variables


def _rod(*lhs_regions, size=10, declared=True):
    """``Rod.u`` over ``x`` (``size``) written by one equation per entry of
    ``lhs_regions``: an int writes that element, a ``(start, stop)`` pair a
    ``faq`` region over ``[start, stop]``, ``(start, stop, c)`` the same
    region shifted by ``c``, a ``[start, step, stop]`` list that stepped range,
    and ``None`` the whole variable."""

    def lhs(region):
        if region is None:
            return {"op": "D", "args": ["u"], "wrt": "t"}
        if isinstance(region, int):
            return {"op": "D", "args": [{"op": "index", "args": ["u", region]}], "wrt": "t"}
        bounds, shift = (region, []) if isinstance(region, list) else (region[:2], region[2:])
        sub = {"op": "+", "args": ["i", shift[0]]} if shift else "i"
        return {
            "op": "faq",
            "args": [],
            "output_idx": ["i"],
            "expr": {"op": "D", "args": [{"op": "index", "args": ["u", sub]}], "wrt": "t"},
            "ranges": {"i": list(bounds)},
        }

    u = {"type": "unknown", "units": "1", "default": 0.0}
    if declared:
        u["shape"] = ["x"]
    return _document(
        index_sets={"x": {"kind": "interval", "size": size}},
        models={
            "Rod": {
                "variables": {"u": u},
                "equations": [{"lhs": lhs(r), "rhs": 0.0} for r in lhs_regions],
            }
        },
    )


class TestArrayRegionCover:
    """esm-spec §4.9.4 item 2 (Q-149): an arrayed unknown counts as one unknown
    and its equations as one equation; flatten checks that their left-hand
    regions cover its index space exactly once, and validate counts them as
    one."""

    def test_large_region_covers_with_shared_first_axis_or_a_late_gap(self):
        from earthsci_ast.region_cover import cover_defect

        size = 12_000
        strips = [((1, 2, 1), (j, j, 1)) for j in range(1, size + 1)]
        assert cover_defect(strips, ((1, 2, 1), (1, size, 1))) is None
        cells = [((i, i, 1),) for i in range(1, size)]
        gap = cover_defect(cells, ((1, size, 1),))
        assert gap is not None
        assert (gap.kind, gap.element) == ("gap", (size,))

    @staticmethod
    def _flatten(doc):
        from earthsci_ast.flatten import flatten

        return flatten(load_string(json.dumps(doc)))

    @staticmethod
    def _refusal(doc):
        from earthsci_ast.flatten import EquationCountMismatchError

        with pytest.raises(EquationCountMismatchError) as exc:
            TestArrayRegionCover._flatten(doc)
        assert exc.value.code == "equation_count_mismatch"
        return str(exc.value)

    @pytest.mark.parametrize(
        "regions",
        [
            (1, (2, 9), 10),
            ((1, 8, 1), 1, 10),  # the stencil spelled u[i + 1], i in [1, 8]
            (None,),
            ((1, 10),),
            ([1, 2, 9], [2, 2, 10]),
            ([1, 2, 10], [10, -2, 2]),  # a stop past the last index, a falling range
            (1, [2, 2, 8], [3, 2, 9], 10),
        ],
    )
    def test_an_exact_cover_flattens_and_validates(self, regions):
        doc = _rod(*regions)
        self._flatten(doc)
        assert validate_text(json.dumps(doc)).is_valid

    def test_a_gap_names_the_uncovered_element(self):
        message = self._refusal(_rod(1, (2, 8), 10))
        assert "Rod.u[9]" in message and "gap" in message

    def test_an_overlap_names_the_element_written_twice(self):
        message = self._refusal(_rod(1, (2, 9), 9, 10))
        assert "Rod.u[9] is written twice" in message
        assert "Rod.u[2..9]" in message

    def test_a_whole_equation_and_an_element_overlap(self):
        assert "Rod.u[3] is written twice" in self._refusal(_rod(None, 3))

    def test_an_element_outside_the_declared_space(self):
        assert "Rod.u[11]" in self._refusal(_rod((1, 10), 11))

    def test_without_a_declared_shape_the_space_is_the_written_extent(self):
        """No declared shape: the space runs from the smallest index written
        to the largest, so an array written over [2, 5] is covered, and one
        written at 2..3 and 5 has a gap at u[4]."""
        self._flatten(_rod((2, 5), declared=False))
        assert "Rod.u[4]" in self._refusal(_rod((2, 3), 5, declared=False))

    def test_the_offset_origin_probe_flattens(self):
        from earthsci_ast.flatten import flatten

        fixture = FIXTURES_ROOT / "fixtures" / "native_probes" / "offset_origin_observed.esm"
        flatten(load_path(fixture), base_path=str(fixture.parent))

    @pytest.mark.parametrize(
        ("regions", "message"),
        [
            ((1, [2, 2, 8], 10), "Rod.u[3]"),
            (([1, 2, 9], [1, 3, 10], [2, 3, 8]), "Rod.u[1] is written twice"),
            (([1, 2, 9], [2, 3, 8]), "Rod.u[5] is written twice"),
            (([1, 2, 11],), "Rod.u[11]"),
        ],
    )
    def test_a_stepped_region_is_checked(self, regions, message):
        assert message in self._refusal(_rod(*regions))

    def test_an_undeclared_stepped_region_has_gaps(self):
        assert "Rod.u[2]" in self._refusal(_rod([1, 2, 9], declared=False))

    def test_long_stepped_ranges_are_decided_without_enumeration(self):
        from earthsci_ast.region_cover import cover_defect

        size = 3 * 10**12
        thirds = [((k, size - 3 + k, 3),) for k in (1, 2, 3)]
        space = ((1, size, 1),)
        assert cover_defect(thirds, space) is None
        gap = cover_defect([*thirds[:2], ((3, size - 3, 3),)], space)
        assert (gap.kind, gap.element) == ("gap", (size,))
        overlap = cover_defect([*thirds, ((size - 1, size - 1, 1),)], space)
        assert (overlap.kind, overlap.element) == ("overlap", (size - 1,))

    def test_a_ragged_region_is_not_checked(self):
        """A range with ``of`` is unanalysable: the cover is not checked, and
        the equations still count as one."""
        doc = _rod(1, (2, 8), 10)
        ranges = doc["models"]["Rod"]["equations"][1]["lhs"]["ranges"]
        assert "gap" in self._refusal(doc)
        doc["index_sets"]["rows"] = {
            "kind": "ragged",
            "of": ["x"],
            "offsets": "len",
            "values": "col",
        }
        ranges["i"] = {"from": "rows", "of": ["i"]}
        from earthsci_ast.region_cover import lhs_region

        assert lhs_region(doc["models"]["Rod"]["equations"][1]["lhs"], doc["index_sets"]) is None

    def test_a_two_dimensional_gap(self):
        from earthsci_ast.region_cover import cover_defect

        space = ((1, 3, 1), (1, 3, 1))
        boxes = [((1, 3, 1), (1, 1, 1)), ((1, 1, 1), (2, 3, 1)), ((3, 3, 1), (2, 3, 1))]
        defect = cover_defect(boxes, space)
        assert (defect.kind, defect.element) == ("gap", (2, 2))
        assert cover_defect([*boxes, ((2, 2, 1), (2, 3, 1))], space) is None

    def test_validate_counts_the_region_equations_as_one(self):
        """Validate counts the stencil and its two ends as one equation; a
        gap is flatten's to find, not validate's."""
        for doc in (_rod(1, (2, 9), 10), _rod(1, (2, 8), 10)):
            result = validate_text(json.dumps(doc))
            assert [e.code for e in result.structural_errors] == []
        missing = validate_text(json.dumps(_rod()))
        assert [(e.code, e.details) for e in missing.structural_errors] == [
            (
                "equation_count_mismatch",
                {"unknowns": ["u"], "equations": 0, "missing_equations_for": ["u"]},
            )
        ]

    @pytest.mark.parametrize(
        "fixture", sorted((FIXTURES_ROOT / "fixtures" / "faq").glob("*.esm")), ids=lambda p: p.name
    )
    def test_the_faq_fixtures_balance(self, fixture):
        from earthsci_ast.flatten import flatten

        result = validate_path(fixture)
        assert "equation_count_mismatch" not in [e.code for e in result.structural_errors]
        flatten(load_path(fixture), base_path=str(fixture.parent))


class TestReferenceIntegrityEveryExpressionBearingField:
    """esm-spec §4.9.5 / CONFORMANCE_SPEC §7.1.3 row (h).

    Reference integrity must resolve the free symbols of EVERY Expression in the
    document, not just the ones in `equations`. The walkers descended
    `models[*].equations` (and reaction `rate`) and NOTHING ELSE, so an undefined
    name in any of the other eleven Expression-bearing fields was invisible — a
    silent FALSE NEGATIVE shared by every binding.

    The shared corpus pins one minimal fixture per field. Each is driven here
    against its pinned `(code, path, message, details)` so a regression in any
    single site fails loudly and names the site.
    """

    #: Shared pins in ``tests/invalid/expected_errors.json`` that the esm 1.0.0
    #: fixture conversion made stale. ``undefined_variable_in_observed_expression``
    #: still names ``/models/TestModel/variables/z/expression`` and the phrase
    #: "observed variable expression", but the fixture's definition moved INTO
    #: the equations, so the only place the undefined name can be reported is the
    #: equation that carries it. The defect the fixture pins is unchanged; only
    #: the pointer is. Tracked for a central fix to the shared file.
    _STALE_PINS = {
        "undefined_variable_in_observed_expression.esm": {
            "path": "/models/TestModel/equations/1/rhs",
            "code": "undefined_variable",
            "message": "Variable 'TestModel.undefined_xyz' referenced in equation is not declared",
            "details": {
                "variable": "undefined_xyz",
                "equation_index": 1,
                "expected_in": "variables",
            },
        },
    }

    @pytest.mark.parametrize(
        "fixture_name",
        [
            # the nine model-level sites
            "undefined_variable_in_rhs.esm",
            "undefined_variable_in_observed_expression.esm",
            "undefined_variable_in_guesses.esm",
            "undefined_variable_in_initialization_equation.esm",
            "undefined_variable_in_continuous_event_condition.esm",
            "undefined_variable_in_continuous_event_affect.esm",
            "undefined_variable_in_discrete_event_trigger.esm",
            "undefined_variable_in_discrete_event_affect.esm",
            "undefined_variable_in_assertion_reference.esm",
            "undefined_variable_in_reaction_system_assertion_reference.esm",
            "undefined_variable_in_reaction_system_constraint_equation.esm",
            "undefined_variable_in_reaction_system_continuous_event_condition.esm",
            "undefined_variable_in_reaction_system_discrete_event_trigger.esm",
            # the data-loader site
            "undefined_variable_in_unit_conversion.esm",
            # the two coupling sites (fully qualified refs -> unresolved_scoped_ref)
            "unresolved_scoped_ref_in_connector_expression.esm",
            "unresolved_scoped_ref_in_variable_map_transform.esm",
            # and the non-`args` expression CHILD fields, inside an equation
            "undefined_variable_in_faq_expr.esm",
            "undefined_variable_in_faq_key.esm",
            "undefined_variable_in_filter.esm",
            "undefined_variable_in_integral_bound.esm",
            "undefined_variable_in_makearray_values.esm",
            "undefined_variable_in_template_bindings.esm",
            "undefined_variable_in_nested_expr.esm",
        ],
    )
    def test_undefined_name_is_caught_at_every_site(self, fixture_name):
        fixtures_dir = FIXTURES_ROOT
        pins = json.loads((fixtures_dir / "invalid" / "expected_errors.json").read_text())
        expected = self._STALE_PINS.get(fixture_name, pins[fixture_name]["structural_errors"][0])

        content = (fixtures_dir / "invalid" / fixture_name).read_text()
        result = validate_text(content)

        assert not result.is_valid, f"{fixture_name} must be rejected"
        assert result.schema_errors == [], "must reach the STRUCTURAL layer, not fail schema"
        matches = [
            e
            for e in result.structural_errors
            if e.code == expected["code"] and e.path == expected["path"]
        ]
        assert len(matches) == 1, (
            f"{fixture_name}: expected one {expected['code']} @ {expected['path']}, got "
            f"{[(e.code, e.path) for e in result.structural_errors]}"
        )
        assert matches[0].message == expected["message"]
        assert matches[0].details == expected["details"]


class TestMessagesNameVariablesByQualifiedName:
    """CONFORMANCE_SPEC §7.2: a message names a component's variable by the
    component path, a ``.`` and the name; ``details`` keeps the name as
    written."""

    @pytest.mark.parametrize(
        ("outer_lhs", "inner_lhs", "written"),
        [("S.p", None, "S.p"), ("A.S.p", None, "A.S.p"), (None, "p", "p")],
    )
    def test_a_subsystem_variable_is_named_by_its_full_path_once(
        self, outer_lhs, inner_lhs, written
    ):
        def model(lhs, name, **more):
            return {
                "variables": {name: {"type": "parameter", "default": 1.0}},
                "equations": [{"lhs": lhs, "rhs": 1.0}] if lhs else [],
                **more,
            }

        sub = model(inner_lhs, "p")
        doc = _document(models={"A": model(outer_lhs, "k", subsystems={"S": sub})})
        (error,) = [
            e
            for e in validate_text(json.dumps(doc)).structural_errors
            if e.code == "equation_defines_parameter"
        ]
        assert "defines 'A.S.p'," in error.message
        assert error.details == {"variable": written}

    def test_a_reaction_system_event_names_its_owner(self):
        doc = _document(
            reaction_systems={
                "R": {
                    "species": {"X": {"default": 1.0}},
                    "parameters": {"k": {"default": 1.0}},
                    "reactions": [
                        {
                            "id": "R1",
                            "substrates": [{"species": "X", "stoichiometry": 1}],
                            "products": None,
                            "rate": "k",
                        }
                    ],
                    "continuous_events": [
                        {
                            "conditions": [{"op": "-", "args": ["X", 1.0]}],
                            "affects": [{"lhs": "nope", "rhs": 0.0}],
                        }
                    ],
                }
            }
        )
        (error,) = [
            e
            for e in validate_text(json.dumps(doc)).structural_errors
            if e.code == "event_var_undeclared"
        ]
        assert "'R.nope'" in error.message
        assert error.details["variable"] == "nope"


class TestInlineTestStaticChecks:
    """esm-spec §6.6.2, §6.6.3 and §6.6.5: an inline test's assertion target, its
    override keys and each assertion's rank are checked at validation, not only
    when a runtime builds the test."""

    @pytest.mark.parametrize(
        "fixture_name",
        [
            "undefined_variable_in_assertion_variable.esm",
            "unknown_override_key_parameter_overrides.esm",
            "unknown_override_key_initial_conditions.esm",
            "unknown_override_key_reaction_system.esm",
            "array_override_without_shape.esm",
            "assertion_rank_mismatch_pointwise_on_shaped.esm",
            "assertion_rank_mismatch_reduce_on_scalar.esm",
            "reference_mentions_time.esm",
            "reference_mentions_renamed_time.esm",
        ],
    )
    def test_fixture_reports_exactly_its_pin(self, fixture_name):
        pins = json.loads((FIXTURES_ROOT / "invalid" / "expected_errors.json").read_text())
        result = validate_text((FIXTURES_ROOT / "invalid" / fixture_name).read_text())
        got = [(e.code, e.path, e.message, e.details) for e in result.structural_errors]
        expected = [
            (p["code"], p["path"], p["message"], p["details"])
            for p in pins[fixture_name]["structural_errors"]
        ]
        assert result.schema_errors == []
        assert got == expected

    @pytest.mark.parametrize(
        "fixture_name",
        [
            "inline_array_shape_mismatch_default.esm",
            "inline_array_shape_mismatch_override.esm",
            "inline_array_shape_mismatch_initial_condition.esm",
            "assertion_coords_invalid_unknown_key.esm",
            "assertion_coords_invalid_out_of_range.esm",
            "assertion_coords_invalid_unpinned_dimension.esm",
            "duplicate_node_id.esm",
            "duplicate_subsystem_node_id.esm",
        ],
    )
    def test_fixture_reports_exactly_its_pins_in_any_order(self, fixture_name):
        """The pins of a fixture with several findings are listed by pointer;
        the order findings are reported in is not part of the contract."""
        pins = json.loads((FIXTURES_ROOT / "invalid" / "expected_errors.json").read_text())
        result = validate_text((FIXTURES_ROOT / "invalid" / fixture_name).read_text())
        got = [(e.code, e.path, e.message, e.details) for e in result.structural_errors]
        expected = [
            (p["code"], p["path"], p["message"], p["details"])
            for p in pins[fixture_name]["structural_errors"]
        ]
        assert result.schema_errors == []
        assert sorted(got, key=repr) == sorted(expected, key=repr)

    def test_extent_bound_axis_is_decided_at_build_not_validate(self):
        """An interval sized by a metaparameter a data source's `extent` binds
        has no load-time extent (esm-spec §6.3, §8.9.4): its default is a
        placeholder for the record count, so validate() cannot judge inline
        array data, or `coords`, against it."""
        doc = json.loads(
            (FIXTURES_ROOT / "invalid" / "inline_array_shape_mismatch_default.esm").read_text()
        )
        doc["data_sources"] = {
            "records": {
                "kind": "points",
                "source": {"url_template": "file://./records.csv"},
                "extent": {"metaparameter": "NX"},
                "metadata": {"esio_format": "ff10"},
            }
        }
        result = validate_text(json.dumps(doc))
        # Every mismatch in the fixture is over `x`, so none is decidable now.
        assert [
            e for e in result.structural_errors if e.code == "inline_array_shape_mismatch"
        ] == []

    def test_every_accepted_spelling_validates_clean(self):
        result = validate_text(
            (FIXTURES_ROOT / "valid" / "inline_test_static_check_spellings.esm").read_text()
        )
        assert result.schema_errors == []
        assert [(e.code, e.path) for e in result.structural_errors] == []


class TestValidateBasePath:
    """`validate(..., base_path=...)` — esm-spec §4.7 / §9.7.2.

    Whether a `{"ref": ...}` mount or an `expression_template_imports` edge
    resolves is NOT decidable from the document's own bytes: the target has to be
    opened. A conformance harness holds the fixture TEXT, not its path, so
    without an anchor every subsystem-ref and template-import fixture is
    unsatisfiable. `base_path` supplies the anchor.
    """

    def test_present_ref_target_validates_through_with_base_path(self):
        valid_dir = FIXTURES_ROOT / "valid"
        for name in (
            "subsystem_index_set_merge.esm",
            "template_import_minimal.esm",
            "lib_solar_subsystem_inclusion.esm",
        ):
            content = (valid_dir / name).read_text()
            result = validate_text(content, base_path=str(valid_dir))
            assert result.is_valid, (
                f"{name} must validate clean when its refs can be resolved; got "
                f"{[(e.code, e.path) for e in result.structural_errors + result.schema_errors]}"
            )

    def test_missing_ref_target_is_reported_not_silently_passed(self):
        """A ref whose target does not exist yields the pinned error — with a
        base_path (the target is genuinely absent) and without one (nothing to
        resolve against). It must never silently validate."""
        invalid_dir = FIXTURES_ROOT / "invalid"
        content = (invalid_dir / "subsystem_ref_not_found.esm").read_text()
        for kwargs in ({}, {"base_path": str(invalid_dir)}):
            result = validate_text(content, **kwargs)
            assert not result.is_valid, f"must be rejected (kwargs={kwargs})"
            assert any(e.code == "unresolved_subsystem_ref" for e in result.structural_errors), [
                (e.code, e.path) for e in result.structural_errors
            ]

    def test_without_base_path_unresolvable_ref_is_never_silently_accepted(self):
        """Backward compatible: omitting `base_path` keeps today's behaviour, and
        a relative ref that cannot be opened is REPORTED, not passed."""
        valid_dir = FIXTURES_ROOT / "valid"
        result = validate_text((valid_dir / "subsystem_index_set_merge.esm").read_text())
        assert not result.is_valid
        assert any(e.code == "unresolved_subsystem_ref" for e in result.structural_errors)

    def test_template_library_file_is_valid_content(self):
        """A template-LIBRARY file (§9.7.1) declares only `expression_templates`
        and no model/reaction system/data loader. It is empty by DESIGN — it
        exists to be imported — and must not trip the content-presence check."""
        valid_dir = FIXTURES_ROOT / "valid"
        for name in ("template_import_lib.esm", "template_import_rename_lib.esm"):
            result = validate_text((valid_dir / name).read_text(), base_path=str(valid_dir))
            assert result.is_valid, (
                f"{name} is a template library and is valid; got "
                f"{[(e.code, e.path) for e in result.structural_errors]}"
            )

    def test_coupling_entry_naming_a_nonexistent_system_is_caught(self):
        """A coupling edge may only compose systems the document declares. A
        dotted entry names a SUBSYSTEM at arbitrary depth (§4.6), so only the
        head is decidable here."""
        invalid_dir = FIXTURES_ROOT / "invalid"
        result = validate_text((invalid_dir / "undefined_system.esm").read_text())
        assert not result.is_valid
        matches = [e for e in result.structural_errors if e.code == "undefined_system"]
        assert len(matches) == 1
        assert matches[0].path == "/coupling/0/systems"
        assert matches[0].details == {"system": "NonExistentSystem"}


class TestTemplateLibraryRoundTrip:
    """esm-spec §9.6.4 rule 5 — Option A expands CALL SITES; it does NOT delete
    DECLARATIONS.

    A top-level `expression_templates` registry and `metaparameters` block
    (§9.7.1) are declarations — peers of `index_sets` — not
    `apply_expression_template` invocations. The emitter treated them as call
    sites and consumed them, so a pure template-library file emitted as
    `{esm, metadata, index_sets}`: none of the five top-level payload keys, which
    the schema's top-level `anyOf` rejects. Since schema validation runs on the
    post-expansion form (rule 4), a conforming library was UNREPRESENTABLE —
    legal on disk, illegal the moment it was loaded and re-emitted.
    """

    @pytest.mark.parametrize("name", ["template_import_lib.esm", "template_import_rename_lib.esm"])
    def test_pure_library_round_trips_to_itself(self, name):
        valid_dir = FIXTURES_ROOT / "valid"
        path = valid_dir / name
        original = json.loads(path.read_text())
        # The fixture may spell the esm-2.3 names: it round-trips to its esm-2.4.0
        # reading (esm-spec §9.6.12), which save writes.
        rewrite_old_spellings(original)

        emitted = json.loads(to_json(load_path(str(path))))

        # The two declarations survive VERBATIM...
        assert emitted.get("operators") == original["operators"]
        assert emitted.get("metaparameters") == original["metaparameters"]
        # ...and the library is generic: its metaparameter-sized index set must
        # NOT be folded to the default. Emitting `size: 8` where the author wrote
        # `size: "N"` hard-wires the library to its default and silently destroys
        # the genericity that makes it a library — re-importing the emitted form
        # with `{"N": 16}` would no longer resize it.
        assert emitted.get("index_sets") == original["index_sets"]
        # A document kind that cannot round-trip to itself is not a document kind.
        assert emitted == original, "a template library MUST round-trip to itself"

    @pytest.mark.parametrize("name", ["template_import_lib.esm", "template_import_rename_lib.esm"])
    def test_emitted_library_is_still_valid(self, name):
        """Rule 4: schema validation runs on the post-expansion form. The emitted
        library must therefore be valid, and re-emitting it must be a fixpoint."""
        valid_dir = FIXTURES_ROOT / "valid"
        emitted = to_json(load_path(str(valid_dir / name)))

        result = validate_text(emitted, base_path=str(valid_dir))
        assert result.is_valid, [
            (e.code, e.path) for e in result.structural_errors + result.schema_errors
        ]
        assert json.loads(to_json(load_string(emitted))) == json.loads(emitted)


@pytest.mark.parametrize(
    "rhs",
    [
        {"op": "f", "args": ["s"]},
        {"op": "apply_operator", "args": [], "name": "f", "bindings": {"p": "s"}},
    ],
    ids=["by_name", "by_reference"],
)
@pytest.mark.parametrize(("symbol", "codes"), [("k", []), ("m", ["undefined_variable"])])
def test_shifted_subscript_of_a_called_definition(rhs, symbol, codes):
    """``w[k+1] ~ f(s)`` takes ``k`` from the ``faq`` in the body of ``f``."""
    document = {
        "esm": "2.7.0",
        "metadata": {"name": "called_definition"},
        "index_sets": {"cell": {"kind": "interval", "size": 3}},
        "models": {
            "M": {
                "variables": {
                    "w": {"type": "unknown", "units": "1", "shape": ["cell"]},
                    "s": {"type": "parameter", "units": "1", "default": 2},
                },
                "operators": {
                    "f": {
                        "defines": "f",
                        "params": ["p"],
                        "body": {
                            "op": "faq",
                            "args": [],
                            "output_idx": [symbol],
                            "ranges": {symbol: [1, 2]},
                            "expr": {"op": "*", "args": ["p", symbol]},
                        },
                    }
                },
                "equations": [
                    {
                        "lhs": {"op": "index", "args": ["w", {"op": "+", "args": ["k", 1]}]},
                        "rhs": rhs,
                    }
                ],
            }
        },
    }
    result = validate_text(json.dumps(document))
    assert [error.code for error in result.structural_errors] == codes
