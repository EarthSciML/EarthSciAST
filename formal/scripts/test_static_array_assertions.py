#!/usr/bin/env python3
"""Check Lean on state-free array assertions and constant-gather faults."""

import importlib.util
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CONFORMANCE = ROOT / "tests" / "conformance"
SHAPED_REPLAYS = ROOT / "tests" / "differential" / "shaped"
SPEC = importlib.util.spec_from_file_location(
    "lean_inline_tests", ROOT / "scripts" / "run-lean-inline-tests.py"
)
ADAPTER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ADAPTER)


class StaticArrayAssertions(unittest.TestCase):
    def request_static(self, model, documents):
        request = [{"test_id": "probe", "assertion_idx": 1}]
        payload = "".join(
            json.dumps({"document": document, "requests": request}) + "\n" for document in documents
        )
        proc = subprocess.run(
            [ADAPTER.BINARY, "static-assertions-jsonl", model],
            input=payload,
            text=True,
            capture_output=True,
            check=True,
        )
        return [json.loads(line) for line in proc.stdout.splitlines()]

    def check_passes(self, manifest_path, fixture):
        result = ADAPTER.run_fixture(manifest_path, fixture)
        self.assertIn("assertions", result, result)
        self.assertTrue(result["assertions"], result)
        for assertion in result["assertions"]:
            self.assertTrue(assertion["passed"], assertion)

    def test_indexed_definition_from_positional_operator(self):
        vector = {
            "op": "faq",
            "args": [],
            "output_idx": ["i"],
            "ranges": {"i": {"from": "cells"}},
            "expr": "x",
        }
        model = {
            "operators": {"make_vector": {"params": ["x"], "body": vector}},
            "variables": {
                "y": {"type": "unknown", "shape": ["cells"]},
                "result": {"type": "unknown"},
            },
            "equations": [
                {
                    "lhs": {"op": "index", "args": ["y", "i"]},
                    "rhs": {"op": "make_vector", "args": [7]},
                },
                {"lhs": "result", "rhs": {"op": "index", "args": ["y", 2]}},
            ],
            "tests": [{"id": "probe", "assertions": [{"variable": "result", "time": 0}]}],
        }
        doc = {"index_sets": {"cells": {"kind": "interval", "size": 2}}, "models": {"M": model}}
        (result,) = self.request_static("M", [doc])
        self.assertEqual(ADAPTER.decode_float_bits(result["values"][0]), 7)

    def test_inline_subsystem_parameter(self):
        model = {
            "variables": {"k": {"type": "parameter", "default": 2}, "y": {"type": "unknown"}},
            "subsystems": {"S": {"variables": {"k": {"type": "parameter", "default": 7}}}},
            "equations": [{"lhs": "y", "rhs": {"op": "*", "args": ["k", "S.k"]}}],
            "tests": [
                {"id": "probe", "assertions": [{"variable": "y", "time": 0, "expected": 14}]}
            ],
        }
        (result,) = self.request_static("M", [{"models": {"M": model}}])
        self.assertEqual(ADAPTER.decode_float_bits(result["values"][0]), 14)

    def test_subsystem_parameter_in_loop(self):
        model = {
            "variables": {
                "k": {"type": "parameter", "default": 10},
                "y": {"type": "unknown"},
            },
            "subsystems": {
                "S": {"variables": {"k": {"type": "parameter", "default": 7}}, "equations": []}
            },
            "equations": [
                {
                    "lhs": "y",
                    "rhs": {
                        "op": "faq",
                        "args": [],
                        "output_idx": [],
                        "ranges": {"k": {"from": "cells"}},
                        "expr": {"op": "*", "args": ["S.k", "k"]},
                    },
                }
            ],
            "tests": [{"id": "probe", "assertions": [{"variable": "y", "time": 0}]}],
        }
        doc = {"models": {"M": model}, "index_sets": {"cells": {"kind": "interval", "size": 3}}}
        (result,) = self.request_static("M", [doc])
        self.assertEqual(ADAPTER.decode_float_bits(result["values"][0]), 42)

    def test_constant_gather_bounds(self):
        manifest_path = CONFORMANCE / "const_array_gather_bounds" / "manifest.json"
        fixtures = json.loads(manifest_path.read_text())["fixtures"]
        for model in sorted({fixture["model"] for fixture in fixtures}):
            group = [fixture for fixture in fixtures if fixture["model"] == model]
            lines = []
            for fixture in group:
                path = ADAPTER.INLINE.fixture_path(manifest_path, fixture)
                authored = ADAPTER.INLINE.authored_assertions(manifest_path, fixture)
                self.assertEqual(len(authored), 1, fixture["id"])
                assertion = authored[0]
                lines.append(
                    json.dumps(
                        {
                            "document": json.loads(path.read_text()),
                            "requests": [
                                {
                                    "test_id": assertion["test_id"],
                                    "assertion_idx": assertion["assertion_idx"],
                                }
                            ],
                        }
                    )
                )
            proc = subprocess.run(
                [ADAPTER.BINARY, "static-assertions-jsonl", model],
                input="\n".join(lines) + "\n",
                text=True,
                capture_output=True,
                check=True,
            )
            results = [json.loads(line) for line in proc.stdout.splitlines()]
            self.assertEqual(len(results), len(group), proc.stdout)
            for fixture, result in zip(group, results, strict=True):
                with self.subTest(fixture=fixture["id"]):
                    if fixture["outcome"] == "pass":
                        self.assertEqual(len(result.get("values", [])), 1, result)
                        actual = ADAPTER.decode_float_bits(result["values"][0])
                        self.assertEqual(actual, fixture["expected"])
                    else:
                        self.assertEqual(result.get("error"), fixture["error_code"], result)

    def test_shaped_observations(self):
        for tier in ("shaped_observed_scalar_broadcast", "pde_inline_observed_indexed_lhs"):
            manifest_path = CONFORMANCE / tier / "manifest.json"
            for fixture in json.loads(manifest_path.read_text())["fixtures"]:
                with self.subTest(fixture=fixture["id"]):
                    self.check_passes(manifest_path, fixture)

    def test_empty_index_set_trajectory_reads(self):
        path = CONFORMANCE / "array_expression_forms" / "manifest.json"
        fixtures = json.loads(path.read_text())["fixtures"]
        fixture = next(f for f in fixtures if f["id"] == "empty_index_set")
        scope = fixture["lean_assertion_exclusions"]
        self.assertEqual(set(scope), {"v", "x"})
        for name in scope:
            with self.subTest(variable=name):
                # Request this trajectory read alongside the static reductions.
                other = {key: reason for key, reason in scope.items() if key != name}
                result = ADAPTER.run_fixture(path, {**fixture, "lean_assertion_exclusions": other})
                self.assertEqual(result["code"], "unsupported_construct")
                self.assertEqual(result["reason"], f"requires integrated state {name}")

    def test_derivative_reduction_subscript(self):
        fixtures = CONFORMANCE / "pde_inline_observed_indexed_lhs" / "fixtures"
        path = fixtures / "refuse_derivative_bare_subscript.esm"
        doc = json.loads(path.read_text())
        model = doc["models"]["M"]
        equation = model["equations"][0]
        equation["lhs"] = {
            "op": "faq",
            "args": [],
            "output_idx": [],
            "ranges": {"k": {"from": "lev"}},
            "expr": equation["lhs"],
        }
        equation["rhs"] = 0
        model["tests"][0]["id"] = "probe"
        # A bound derivative reaches the static adapter's integration limit.
        (bound,) = self.request_static("M", [doc])
        self.assertIn("requires integrated state derivative_field", bound["error"])
        equation["lhs"]["expr"]["args"][0]["args"][1] = "j"
        (free,) = self.request_static("M", [doc])
        self.assertIn("unbound_index_symbol: derivative_field (j)", free["error"])

    def test_expression_subscript_of_a_derivative(self):
        fixtures = CONFORMANCE / "pde_inline_observed_indexed_lhs" / "fixtures"
        doc = json.loads((fixtures / "refuse_index_of_derivative.esm").read_text())
        model = doc["models"]["M"]
        model["tests"][0]["id"] = "probe"
        model["equations"][0]["lhs"]["args"][1] = {"op": "+", "args": ["k", 1]}
        (free,) = self.request_static("M", [doc])
        self.assertIn("unbound_index_symbol: derivative_field (k)", free["error"])

    def test_integral_binder_in_derivative_subscript(self):
        fixtures = CONFORMANCE / "pde_inline_observed_indexed_lhs" / "fixtures"
        doc = json.loads((fixtures / "refuse_index_of_derivative.esm").read_text())
        model = doc["models"]["M"]
        model["tests"][0]["id"] = "probe"
        model["equations"][0]["lhs"]["args"][1] = {
            "op": "integral",
            "var": "x",
            "lower": 0,
            "upper": 1,
            "args": [{"op": "+", "args": ["x", "k"]}],
        }
        (free,) = self.request_static("M", [doc])
        self.assertIn("unbound_index_symbol: derivative_field (k)", free["error"])

    def test_bare_index_refusals(self):
        # CONFORMANCE §5.36.2: each refused bare-index definition carries the
        # tier's diagnostic and names the variable.
        manifest_path = CONFORMANCE / "pde_inline_observed_indexed_lhs" / "manifest.json"
        for fixture in json.loads(manifest_path.read_text())["refusals"]:
            with self.subTest(fixture=fixture["id"]):
                result = ADAPTER.run_fixture(manifest_path, fixture)
                self.assertNotIn("assertions", result, result)
                self.assertEqual(result.get("status"), "refused", result)
                self.assertEqual(result.get("code"), fixture["diagnostic"], result)
                self.assertIn(fixture["names_variable"], result.get("reason", ""), result)

    def test_expected_faults(self):
        # The shared runner holds only the bindings in `required` to a fault. Lean
        # is held to it here, unless the asserted variable needs a solve.
        for tier in ("broadcast_alignment", "declared_shape_cover"):
            manifest_path = CONFORMANCE / tier / "manifest.json"
            refused = 0
            for fixture in json.loads(manifest_path.read_text())["fixtures"]:
                code = fixture.get("expected_fault", {}).get("code")
                # The adapter reads the document only as far as its values need, so
                # it leaves a repeated output index to validation.
                if code in (None, "repeated_output_index"):
                    continue
                with self.subTest(tier=tier, fixture=fixture["id"]):
                    result = ADAPTER.run_fixture(manifest_path, fixture)
                    self.assertEqual(result.get("status"), "refused", result)
                    if not result["reason"].startswith("requires integrated state"):
                        self.assertEqual(result.get("code"), code, result)
                        refused += 1
            self.assertGreater(refused, 0, tier)

    def test_unbound_gather_fails_closed(self):
        fixture = {
            "id": "undefined_variable_in_gather",
            "path": "invalid/undefined_variable_in_gather.esm",
            "model": "UnboundConstGatherOperand",
        }
        manifest_path = CONFORMANCE / "static_array_semantics" / "manifest.json"
        self.assertEqual(
            ADAPTER.run_fixture(manifest_path, fixture),
            {"error": "unbound: missingFactor"},
        )

    def test_lazy_cell_gather(self):
        fixtures = ("lazy_cell_gather", "lazy_cell_gather_parameter_index")
        documents = [json.loads((SHAPED_REPLAYS / f"{name}.esm").read_text()) for name in fixtures]
        for name, result in zip(fixtures, self.request_static("Probe", documents), strict=True):
            with self.subTest(fixture=name):
                self.assertEqual([ADAPTER.decode_float_bits(v) for v in result["values"]], [7.0])

    def test_gather_respects_scalar_conditional_shape(self):
        def node(op, *args, **fields):
            return {"op": op, "args": list(args), **fields}

        branch = node("ifelse", node("true"), 7, node("const", value=[8, 9]))
        base = node("+", branch, node("const", value=[10]))
        lazy = node(
            "broadcast",
            node("const", value=[1, 0]),
            node("const", value=[7, 8]),
            node("index", node("const", value=[9]), 0),
            fn="ifelse",
        )
        stable = node("+", lazy, node("ifelse", node("true"), 10, 20))
        equations = [
            {
                "lhs": name,
                "rhs": node(
                    "faq",
                    output_idx=["i"],
                    ranges={"i": {"from": "cells"}},
                    expr=node("index", operand, subscript),
                ),
            }
            for name, operand, subscript in (
                ("valid", base, 1),
                ("outside", base, 2),
                ("lazy", stable, 1),
            )
        ]
        document = {
            "esm": "2.4.0",
            "metadata": {"name": "ScalarConditionalGather"},
            "index_sets": {"cells": {"kind": "interval", "size": 1}},
            "models": {"Probe": {"variables": {}, "equations": equations}},
        }
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "gather.esm"
            path.write_text(json.dumps(document), encoding="utf-8")
            proc = subprocess.run(
                [ADAPTER.BINARY, "templates", path],
                text=True,
                capture_output=True,
                check=True,
            )
        valid, outside, lazy = json.loads(proc.stdout)["results"]
        self.assertEqual(valid["value"], 17)
        # A computed array read past its extent is the zero ghost (§4.3.3, Q-122).
        self.assertEqual(outside["value"], 0)
        self.assertEqual(lazy["value"], 17)

    def test_join_rejects_rounded_declared_integer_keys(self):
        path = CONFORMANCE / "static_array_semantics/fixtures/static_join_single_axis.esm"
        documents = []
        for source in ("exact", "const", "override"):
            document = json.loads(path.read_text())
            model = document["models"]["SingleAxisJoin"]
            equations = {eq["lhs"]: eq["rhs"] for eq in model["equations"]}
            equations["id"]["value"][0] = 2**53 + 4
            key_values = equations["selected_key"]["value"]
            key_values[0] = 2**53 + 4 if source == "exact" else 2**53 + 3
            if source == "override":
                model["equations"] = [
                    eq for eq in model["equations"] if eq["lhs"] != "selected_key"
                ]
                model["variables"]["selected_key"].update(type="parameter", default=[1, 2, 99, 4, 99])
                model["tests"][0]["parameter_overrides"] = {"selected_key": key_values}
            documents.append(document)
        exact, const, override = self.request_static("SingleAxisJoin", documents)
        self.assertEqual(ADAPTER.decode_float_bits(exact["values"][0]), 1011)
        for result in (const, override):
            self.assertEqual(
                result,
                {
                    "error": "unsupported_construct: integer key in selected_key "
                    "is not exactly representable in binary64"
                },
            )

    def test_join_side_diagnostics(self):
        sources = ROOT / "tests/invalid/faq/build_time"
        cases = {
            "self_join_index_set_key_ambiguous": "join_side_ambiguous",
            "self_join_three_ranges_ambiguous": "join_side_ambiguous",
            "self_join_syms_unknown_symbol": "join_syms_unknown_symbol",
            "join_key_kind_derived_index_set": "join_key_kind",
            "join_key_kind_ragged_symbol": "join_key_kind",
        }
        documents = []
        for fixture in cases:
            document = json.loads((sources / f"{fixture}.esm").read_text())
            [model] = document["models"].values()
            document["models"] = {"Probe": model}
            # Use a static assertion to request the same RHS as the corpus
            # fixture, reduced to a scalar. Its join scope and expected
            # structural fault are intact.
            model["variables"].setdefault("count", {"type": "unknown", "units": "1"})
            model["equations"][-1]["lhs"] = "count"
            model["equations"][-1]["rhs"]["output_idx"] = []
            model["tests"] = [
                {"id": "probe", "assertions": [{"variable": "count", "time": 0, "expected": 0}]}
            ]
            documents.append(document)
        results = self.request_static("Probe", documents)
        for (fixture, code), result in zip(cases.items(), results, strict=True):
            with self.subTest(fixture=fixture):
                self.assertEqual(result["error"].split(":", 1)[0], code)

    def test_join_replays(self):
        manifest = CONFORMANCE / "static_array_semantics" / "manifest.json"
        for name in (
            "join_both_outputs",
            "join_explicit_symbols",
            "join_extra_range_fold_order",
            "join_fold_order",
        ):
            with self.subTest(fixture=name):
                self.check_passes(
                    manifest,
                    {"id": name, "path": str(SHAPED_REPLAYS / f"{name}.esm"), "model": "Probe"},
                )

    def test_static_faq(self):
        fixture = {
            "id": "min_reduction_static_shaped_document",
            "path": "valid/faq/min_reduction_static_shaped_document.esm",
            "model": "FirstLevelAbove",
        }
        self.check_passes(CONFORMANCE / "simulate_faq" / "manifest.json", fixture)

    def test_shape_operators_and_parameter_overrides(self):
        def node(op, *args, **fields):
            return {"op": op, "args": list(args), **fields}

        expressions = {
            "linear": node("const", value=[1, 2, 3, 4, 5, 6]),
            "matrix": node("reshape", "linear", shape=[2, 3]),
            "transposed": node("transpose", "matrix"),
            "concatenated": node("concat", "matrix", "matrix", axis=1),
            "made": node("makearray", regions=[[[1, 2]], [[2, 3]], [[5, 5]]], values=[4, 9, 7]),
            "with_empty_region": node(
                "makearray",
                regions=[[[1, 1]], [[101, 100]], [[3, 3]]],
                values=[4, node("index", node("const", value=[0]), 2), 7],
            ),
            "explicit": node("broadcast", "matrix", node("reshape", "p", shape=[2, 1]), fn="+"),
            "unary_broadcast": node("broadcast", "p", fn="-"),
            "implicit": node("+", "matrix", 2),
            "gather": node("index", "implicit", 2, 2),
            "cube": node("reshape", "linear", shape=[2, 1, 3]),
            "trailing_slice": node("index", "cube", 2),
            "literal_slice": node("index", node("const", value=[[[1, 2]], [[3, 4]]]), 2),
            "slice_or_scalar": node(
                "ifelse", 0, node("index", node("reshape", "linear", shape=[2, 1, 3]), 2), 7
            ),
            "index_scalar": node("index", 9),
            "bound": "p",
            "from_default_array": "q",
            "named_broadcast": node("broadcast", "q", "c", fn="+"),
            "named_union": node("*", "q", "c"),
            "gather_named_union": node("index", node("+", "q", "c"), 1, 2),
            "mixed_broadcast": node("+", "q", node("const", value=[[100], [200], [300]])),
            "named_matrix": node("const", value=[[1, 2], [3, 4], [5, 6]]),
            "named_reordered": "named_matrix",
            "unused_fault": node("index", node("const", value=[0]), 2),
            "lazy_dependency": node("ifelse", 0, "unused_fault", 7),
        }
        variables = {name: {"type": "unknown", "units": "1"} for name in expressions}
        variables["p"] = {"type": "parameter", "units": "1", "shape": ["rows"], "default": 2}
        variables["q"] = {"type": "parameter", "units": "1", "shape": ["rows"], "default": [5, 8]}
        variables["c"] = {
            "type": "parameter",
            "units": "1",
            "shape": ["cols"],
            "default": [3, 10, 20],
        }
        variables["bound"]["shape"] = ["rows"]
        variables["from_default_array"]["shape"] = ["rows"]
        variables["named_broadcast"]["shape"] = ["cols", "rows"]
        variables["mixed_broadcast"]["shape"] = ["cols", "rows"]
        variables["named_matrix"]["shape"] = ["cols", "rows"]
        variables["named_reordered"]["shape"] = ["rows", "cols"]
        variables["lhs_shell"] = {"type": "unknown", "units": "1", "shape": ["rows"]}
        lhs_shell = {
            "lhs": node(
                "faq",
                output_idx=["i"],
                ranges={"i": {"from": "rows"}},
                expr=node("index", "lhs_shell", "i"),
            ),
            "rhs": node("*", 2, "i"),
        }

        def assertion(variable, expected, **fields):
            return {"variable": variable, "time": 0, "expected": expected, **fields}

        doc = {
            "esm": "2.3.0",
            "metadata": {
                "name": "StaticArrayShapeOperators",
                "description": "Array observations and shaped parameter overrides.",
                "authors": ["EarthSciML Authors and Contributors"],
            },
            "index_sets": {
                "rows": {"kind": "interval", "size": 2},
                "cols": {"kind": "interval", "size": 3},
            },
            "models": {
                "M": {
                    "variables": variables,
                    "equations": [
                        {"lhs": name, "rhs": expression} for name, expression in expressions.items()
                    ]
                    + [lhs_shell],
                    "tests": [
                        {
                            "id": "shape_operators",
                            "time_span": {"start": 0, "end": 1},
                            "assertions": [
                                assertion("matrix[1,2]", 3),
                                assertion("transposed[2,1]", 3),
                                assertion("concatenated[2,5]", 4),
                                assertion("made[2]", 9),
                                assertion("made[4]", 0),
                                assertion("with_empty_region[2]", 0),
                                assertion("with_empty_region[3]", 7),
                                assertion("explicit[2,3]", 8),
                                assertion("unary_broadcast[2]", -2),
                                assertion("gather", 6),
                                assertion("trailing_slice[1,3]", 6),
                                assertion("literal_slice[1,2]", 4),
                                assertion("slice_or_scalar[1,3]", 7),
                                assertion("index_scalar", 9),
                                assertion("bound[2]", 2),
                                assertion("from_default_array[2]", 8),
                                assertion("named_broadcast[3,2]", 28),
                                assertion("named_union[2,2]", 80),
                                assertion("gather_named_union", 15),
                                assertion("mixed_broadcast[3,2]", 308),
                                assertion("named_reordered[1,2]", 3),
                                assertion("lazy_dependency", 7),
                                assertion("lhs_shell[2]", 4),
                            ],
                        },
                        {
                            "id": "overrides",
                            "time_span": {"start": 0, "end": 1},
                            "parameter_overrides": {"p": [22, 29], "M.q": 12},
                            "assertions": [
                                assertion("bound", 22, coords={"rows": 1.5}),
                                assertion("bound", 29, coords={"rows": 1.75}),
                                assertion("bound", 25.5, reduce="mean"),
                                assertion("from_default_array", 12, reduce="min"),
                            ],
                        },
                    ],
                }
            },
        }
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            path = directory / "arrays.esm"
            path.write_text(json.dumps(doc))
            manifest_path = directory / "manifest.json"
            fixture = {"id": "arrays", "path": path.name, "model": "M"}
            self.check_passes(manifest_path, fixture)
            variables["named_broadcast"]["shape"] = ["rows"]
            path.write_text(json.dumps(doc))
            result = ADAPTER.run_fixture(manifest_path, fixture)
            self.assertEqual(result.get("code"), "array_shape_mismatch", result)
            variables["named_broadcast"]["shape"] = ["cols", "rows"]
            expressions["unary_broadcast"]["fn"] = "reshape"
            path.write_text(json.dumps(doc))
            result = ADAPTER.run_fixture(manifest_path, fixture)
            self.assertEqual(result.get("code"), "invalid_broadcast_fn", result)
            expressions["unary_broadcast"].update(
                fn="+", args=[node("const", value=[1, 2]), node("const", value=[3, 4, 5])]
            )
            path.write_text(json.dumps(doc))
            result = ADAPTER.run_fixture(manifest_path, fixture)
            self.assertEqual(result.get("status"), "refused", result)
            self.assertEqual(result.get("code"), "array_shape_mismatch", result)

    def test_array_conditionals(self):
        def node(op, *args, **fields):
            return {"op": op, "args": list(args), **fields}

        def const(values):
            return node("const", value=values)

        mask = const([1, 0])
        guarded_gather = node(
            "faq",
            output_idx=["i"],
            ranges={"i": [1, 2]},
            expr=node("index", const([0, 9]), node("+", "i", 1)),
        )
        expressions = {
            "explicit": node("broadcast", mask, 11, 22, fn="ifelse"),
            "bare": node("ifelse", mask, node("+", 1, const([3, 4])), const([5, 6])),
            "guarded": node("ifelse", mask, guarded_gather, 7),
            "source": const([1, 2, 3]),
            "replicated": node("+", 2, node("ifelse", 0, "source", 5)),
            "shaped": node("ifelse", 0, node("reshape", const([1, 2]), shape=[2, 1]), 4),
        }
        assertions = {
            "explicit[1]": 11,
            "explicit[2]": 22,
            "bare[1]": 4,
            "bare[2]": 6,
            "guarded[1]": 9,
            "guarded[2]": 7,
            "replicated[3]": 7,
            "shaped[2,1]": 4,
        }
        doc = {
            "models": {
                "M": {
                    "variables": {name: {"type": "unknown"} for name in expressions},
                    "equations": [{"lhs": name, "rhs": rhs} for name, rhs in expressions.items()],
                    "tests": [
                        {
                            "id": "conditionals",
                            "assertions": [
                                {"variable": name, "time": 0, "expected": value}
                                for name, value in assertions.items()
                            ],
                        }
                    ],
                }
            }
        }
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            path = directory / "conditionals.esm"
            path.write_text(json.dumps(doc))
            fixture = {"id": "conditionals", "path": path.name, "model": "M"}
            self.check_passes(directory / "manifest.json", fixture)

    def test_faq_scan_order_and_empty_cells(self):
        def node(op, *args, **fields):
            return {"op": op, "args": list(args), **fields}

        def faq(output, body, **fields):
            return node("faq", output_idx=output, expr=body, **fields)

        axis = {"from": "x"}
        ranges = {"i": axis, "j": axis}
        contribution = node("index", "signal", "j")
        fault = node("index", node("const", value=[0]), 2)
        expressions = {
            "signal": node("const", value=[1e16, 1, -1e16, 1]),
            "mask": node("const", value=[1, 0, 0, 0]),
            "terms": node("const", value=[[1e16, 1], [-1e16, 1]]),
            "two_contracts": faq(
                [], node("index", "terms", "a", "z"), ranges={"z": [1, 2], "a": [1, 2]}
            ),
            "reverse": faq(["i"], contribution, ranges=ranges, filter=node("<=", "i", "j")),
            "nested": faq(
                ["i"],
                faq([], contribution, ranges={"j": axis}, filter=node("<=", "i", "j")),
                ranges={"i": axis},
            ),
            "min_window": faq(
                ["i"], contribution, ranges=ranges, semiring="min_sum", filter=node(">", "j", "i")
            ),
            "max_window": faq(
                ["i"], contribution, ranges=ranges, semiring="max_sum", filter=node(">", "j", "i")
            ),
            "min_identity": node("min", node("index", "min_window", 4), 7),
            "max_identity": node("max", node("index", "max_window", 4), 7),
            "pointwise": faq(
                [1, "i"],
                node("index", "signal", node("+", "i", 2)),
                filter=node("index", "mask", "i"),
            ),
            "strided": faq(["i"], "i", ranges={"i": [1, 2, 5]}),
            "implicit_filtered": faq([], contribution, filter=node("<", "j", 1)),
            "faulting_observed": node("ifelse", 0, fault, 1),
            "implicit_guarded": faq(
                [], node("index", "faulting_observed", "j"), filter=node("<", "j", 1)
            ),
            "fuel_position": faq(["i"], "i", ranges={"i": {"from": "fuels"}}),
        }
        assertions = [
            ("two_contracts", 1),
            ("reverse[1]", 0),
            ("nested[1]", 1),
            ("min_identity", 7),
            ("max_identity", 7),
            ("pointwise[1,1]", -1e16),
            ("pointwise[1,4]", 0),
            ("strided[3]", 5),
            ("implicit_filtered", 0),
            ("implicit_guarded", 0),
            ("fuel_position[3]", 3),
        ]
        doc = {
            "index_sets": {
                "x": {"kind": "interval", "size": 4},
                "fuels": {"kind": "categorical", "members": ["gas", "diesel", "coal"]},
            },
            "models": {
                "M": {
                    "variables": {
                        **{name: {"type": "unknown"} for name in expressions},
                        "faulting_observed": {"type": "unknown", "shape": ["x"]},
                        "fuel_position": {"type": "unknown", "shape": ["fuels"]},
                    },
                    "equations": [{"lhs": name, "rhs": rhs} for name, rhs in expressions.items()],
                    "tests": [
                        {
                            "id": "faq",
                            "assertions": [
                                {"variable": name, "time": 0, "expected": value}
                                for name, value in assertions
                            ],
                        }
                    ],
                }
            },
        }
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            path = directory / "faq.esm"
            path.write_text(json.dumps(doc))
            fixture = {"id": "faq", "path": path.name, "model": "M"}
            self.check_passes(directory / "manifest.json", fixture)

            # A filter skips its own term, but cannot guard a separate definition (§4.3.3).
            equations = doc["models"]["M"]["equations"]
            observed = next(eq for eq in equations if eq["lhs"] == "faulting_observed")
            observed["rhs"] = fault
            path.write_text(json.dumps(doc))
            result = ADAPTER.run_fixture(directory / "manifest.json", fixture)
            self.assertEqual(result.get("status"), "refused", result)
            self.assertEqual(result.get("code"), "E_TREEWALK_CONSTARRAY_OOB", result)

    def test_array_default_without_shape(self):
        doc = {
            "models": {
                "M": {
                    "variables": {
                        "k": {"type": "parameter", "default": [1, 2]},
                        "y": {"type": "unknown"},
                    },
                    "equations": [{"lhs": "y", "rhs": 2}],
                    "tests": [
                        {"id": "t", "assertions": [{"variable": "y", "time": 0, "expected": 2}]}
                    ],
                }
            }
        }
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            path = directory / "unshaped.esm"
            path.write_text(json.dumps(doc))
            result = ADAPTER.run_fixture(
                directory / "manifest.json", {"id": "unshaped", "path": path.name, "model": "M"}
            )
        self.assertEqual(result.get("code"), "array_default_without_shape", result)

    def test_distinct_false_is_absent(self):
        def faq(**fields):
            return {
                "op": "faq",
                "output_idx": ["i"],
                "ranges": {"i": {"from": "x"}},
                "expr": {"op": "*", "args": [2, "i"]},
                "args": [],
                **fields,
            }

        def scalar(**fields):
            return {
                "op": "faq",
                "args": [],
                "output_idx": [],
                "ranges": {"i": [1, 3]},
                "semiring": "bool_and_or",
                "expr": {"op": ">", "args": ["i", 2]},
                **fields,
            }

        doc = {
            "index_sets": {"x": {"kind": "interval", "size": 3}},
            "models": {
                "M": {
                    "variables": {
                        "absent": {"type": "unknown", "shape": ["x"]},
                        "false": {"type": "unknown", "shape": ["x"]},
                        "scalar_absent": {"type": "unknown"},
                        "scalar_false": {"type": "unknown"},
                    },
                    "equations": [
                        {"lhs": "absent", "rhs": faq()},
                        {"lhs": "false", "rhs": faq(distinct=False)},
                        {"lhs": "scalar_absent", "rhs": scalar()},
                        {"lhs": "scalar_false", "rhs": scalar(distinct=False)},
                    ],
                }
            },
        }
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "distinct.esm"
            path.write_text(json.dumps(doc))
            proc = subprocess.run(
                [ADAPTER.BINARY, "templates", path], text=True, capture_output=True, check=True
            )
        results = json.loads(proc.stdout)["results"]
        values = {
            name: [r["bits"] for r in results if r["name"] == name] for name in ("absent", "false")
        }
        self.assertEqual(len(values["absent"]), 3, results)
        self.assertEqual(values["absent"], values["false"])
        scalars = {r["name"]: r for r in results if r["name"].startswith("scalar")}
        self.assertEqual(scalars["scalar_absent"].get("value"), 1, results)
        self.assertEqual(scalars["scalar_false"].get("value"), 1, results)

    def test_nested_distinct_false_is_absent(self):
        query = {
            "op": "faq",
            "args": [],
            "output_idx": [],
            "ranges": {"i": [1, 3]},
            "semiring": "bool_and_or",
            "expr": {"op": ">", "args": ["i", 2]},
            "distinct": False,
        }
        doc = {
            "models": {
                "M": {
                    "variables": {"y": {"type": "unknown"}},
                    "equations": [{"lhs": "y", "rhs": {"op": "+", "args": [1, query]}}],
                    "tests": [
                        {
                            "id": "t",
                            "assertions": [{"variable": "y", "time": 0, "expected": 2}],
                        }
                    ],
                }
            }
        }
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            (directory / "nested.esm").write_text(json.dumps(doc))
            self.check_passes(
                directory / "manifest.json", {"id": "nested", "path": "nested.esm", "model": "M"}
            )

    def test_template_mode_array_default_without_shape(self):
        doc = {
            "models": {
                "M": {
                    "variables": {
                        "k": {"type": "parameter", "default": [1, 2]},
                        "y": {"type": "unknown"},
                    },
                    "equations": [{"lhs": "y", "rhs": 2}],
                }
            }
        }
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "unshaped.esm"
            path.write_text(json.dumps(doc))
            proc = subprocess.run(
                [ADAPTER.BINARY, "templates", path], text=True, capture_output=True
            )
        self.assertNotEqual(proc.returncode, 0, proc.stdout)
        self.assertIn("array_default_without_shape", proc.stderr + proc.stdout)

    def test_empty_literal_fits_zero_first_axis(self):
        doc = {
            "index_sets": {
                "none": {"kind": "interval", "size": 0},
                "cols": {"kind": "interval", "size": 2},
            },
            "models": {
                "M": {
                    "variables": {
                        "p": {"type": "parameter", "shape": ["none", "cols"], "default": []},
                        "y": {"type": "unknown"},
                    },
                    "equations": [{"lhs": "y", "rhs": {"op": "+", "args": [2, 0]}}],
                    "tests": [
                        {
                            "id": "t",
                            "assertions": [{"variable": "y", "time": 0, "expected": 2}],
                        }
                    ],
                }
            },
        }
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            (directory / "empty.esm").write_text(json.dumps(doc))
            self.check_passes(
                directory / "manifest.json", {"id": "empty", "path": "empty.esm", "model": "M"}
            )


if __name__ == "__main__":
    unittest.main()
