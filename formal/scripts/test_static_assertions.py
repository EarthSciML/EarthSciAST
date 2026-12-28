#!/usr/bin/env python3
"""Regression cases for the Lean scalar and expression adapters."""

import json
import math
import struct
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

BINARY = Path(__file__).resolve().parents[1] / ".lake" / "build" / "bin" / "esm-lean"
ROOT = Path(__file__).resolve().parents[2]


class StaticAssertions(unittest.TestCase):
    def test_inline_parameter_spellings(self):
        fixture = ROOT / "tests/conformance/expression_templates/captured_argument/legal_arguments.esm"
        doc = json.loads(fixture.read_text())
        model = doc["models"]["M"]
        test = model["tests"][0]
        index = next(i for i, a in enumerate(test["assertions"], 1) if a["variable"] == "dotted")
        requests = [{"test_id": test["id"], "assertion_idx": index}]
        rhs = next(eq["rhs"] for eq in model["equations"] if eq["lhs"] == "dotted")

        def evaluate(reference):
            rhs["args"] = [reference]
            proc = subprocess.run(
                [BINARY, "static-assertions-jsonl", "M"],
                input=json.dumps({"document": doc, "requests": requests}) + "\n",
                capture_output=True,
                text=True,
                check=True,
            )
            return json.loads(proc.stdout)

        expected = {"values": [str(0x4045000000000000)]}  # 42.0
        self.assertEqual(evaluate("S.k"), expected)
        self.assertEqual(evaluate("M.S.k"), expected)
        model["subsystems"]["M"] = {"variables": {}, "equations": []}
        self.assertEqual(evaluate("S.k"), expected)
        self.assertIn("error", evaluate("M.S.k"))

    def test_complete_array_gathers_scale_linearly(self):
        def gather(size):
            assertions = [{"variable": f"x[{i}]", "time": 0} for i in range(1, size + 1)]
            model = {
                "variables": {"x": {"type": "parameter", "shape": ["cells"], "default": 2}},
                "equations": [],
                "tests": [{"id": "probe", "assertions": assertions}],
            }
            doc = {
                "index_sets": {"cells": {"kind": "interval", "size": size}},
                "models": {"M": model},
            }
            requests = [{"test_id": "probe", "assertion_idx": i} for i in range(1, size + 1)]
            payload = json.dumps({"document": doc, "requests": requests}) + "\n"
            start = time.monotonic()
            proc = subprocess.run(
                [BINARY, "static-assertions-jsonl", "M"],
                input=payload,
                capture_output=True,
                text=True,
                check=True,
            )
            elapsed = time.monotonic() - start
            self.assertEqual(json.loads(proc.stdout), {"values": [str(2**62)] * size})
            return elapsed

        # Eight times as many cells takes 64 times the list traversal work.
        small = gather(4096)
        self.assertLess(gather(32768), 32 * small)

    def test_only_carries_transitive_helpers_and_checks_conflicts(self):
        def apply(name, arg):
            return {"op": "apply_operator", "args": [], "name": name, "bindings": {"x": arg}}

        identity = {"params": ["x"], "body": "x"}
        second = {
            "f": {"params": ["x"], "body": {"op": "-", "args": ["x"]}},
            "g": {"params": ["x"], "body": apply("helper", "x")},
            "helper": identity,
        }
        model = {
            "operator_imports": [{"ref": "a.esm", "only": ["f"]}, {"ref": "b.esm", "only": ["g"]}],
            "variables": {"result": {"type": "unknown"}},
            "equations": [{"lhs": "result", "rhs": apply("g", apply("f", 2))}],
            "tests": [{"id": "probe", "assertions": [{"variable": "result", "time": 0}]}],
        }
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "model.esm"
            path.write_text(json.dumps({"models": {"M": model}}))
            (Path(d) / "a.esm").write_text(json.dumps({"operators": {"f": identity}}))

            def evaluate():
                (Path(d) / "b.esm").write_text(json.dumps({"operators": second}))
                return subprocess.run(
                    [BINARY, "static-assertions", path, "M"],
                    input=json.dumps([{"test_id": "probe", "assertion_idx": 1}]),
                    capture_output=True,
                    text=True,
                )

            self.assertEqual(json.loads(evaluate().stdout), [str(2**62)])
            second["helper"] = {"params": ["x"], "body": apply("f", "x")}
            self.assertIn("operator_import_name_conflict: f", evaluate().stderr)
            second["f"] = identity
            self.assertEqual(json.loads(evaluate().stdout), [str(2**62)])

            second["g"]["body"] = {"op": "helper", "args": ["x"]}
            self.assertEqual(json.loads(evaluate().stdout), [str(2**62)])

            second["g"]["body"] = apply("helper", "x")
            model["equations"][0]["rhs"] = {"op": "helper", "args": [2]}
            path.write_text(json.dumps({"models": {"M": model}}))
            self.assertIn("operator helper is not defined or imported", evaluate().stderr)

            model["operators"] = {"helper": second["helper"]}
            second["g"]["body"] = {"op": "helper", "args": ["x"]}
            model["equations"][0]["rhs"] = apply("g", 2)
            path.write_text(json.dumps({"models": {"M": model}}))
            self.assertEqual(json.loads(evaluate().stdout), [str(2**62)])

    def test_operator_calls_by_name(self):
        """`{op: N, args}` binds the operands to the parameters of `N` in order (esm-spec §9.6.1)."""

        def call(name, *args):
            return {"op": name, "args": list(args)}

        library = {
            "minus": {"params": ["a", "b"], "body": call("-", "a", "b")},
            "swapped": {"params": ["a", "b"], "body": call("minus", "b", "a")},
        }
        model = {
            "operator_imports": [{"ref": "lib.esm", "only": ["swapped"]}],
            "operators": {"nested": {"params": ["x"], "body": call("swapped", "x", 5)}},
            "variables": {"result": {"type": "unknown"}},
            "equations": [{"lhs": "result"}],
            "tests": [{"id": "probe", "assertions": [{"variable": "result", "time": 0}]}],
        }
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "model.esm"
            (Path(d) / "lib.esm").write_text(json.dumps({"operators": library}))

            def evaluate(rhs):
                model["equations"][0]["rhs"] = rhs
                path.write_text(json.dumps({"models": {"M": model}}))
                return subprocess.run(
                    [BINARY, "static-assertions", path, "M"],
                    input=json.dumps([{"test_id": "probe", "assertion_idx": 1}]),
                    capture_output=True,
                    text=True,
                )

            two = [str(0x4000000000000000)]  # 5 - 3
            self.assertEqual(json.loads(evaluate(call("swapped", 3, 5)).stdout), two)
            self.assertEqual(json.loads(evaluate(call("nested", 3)).stdout), two)
            self.assertIn("minus is not defined or imported", evaluate(call("minus", 5, 3)).stderr)
            self.assertIn("unsupported", evaluate(call("swapped", 3)).stderr)

            model["operators"]["nested"]["body"] = call("minus", "x", 5)
            self.assertIn("minus is not defined or imported", evaluate(call("nested", 3)).stderr)

            model["operator_imports"][0]["only"].append("minus")
            model["operators"]["swapped"] = library["swapped"]
            self.assertEqual(json.loads(evaluate(call("swapped", 3, 5)).stdout), two)

    def test_operator_resolution_scaling(self):
        def evaluate(size):
            model = {
                "operators": {
                    f"f{i}": {"params": ["x"], "body": {"op": "+", "args": ["x", 1]}}
                    for i in range(size)
                },
                "variables": {"result": {"type": "unknown"}},
                "equations": [{"lhs": "result", "rhs": {"op": f"f{size - 1}", "args": [1]}}],
                "tests": [{"id": "probe", "assertions": [{"variable": "result", "time": 0}]}],
            }
            requests = [{"test_id": "probe", "assertion_idx": 1}]
            doc = {"models": {"M": model}}
            payload = json.dumps({"document": doc, "requests": requests}) + "\n"
            start = time.monotonic()
            proc = subprocess.run(
                [BINARY, "static-assertions-jsonl", "M"],
                input=payload,
                capture_output=True,
                text=True,
                check=True,
            )
            elapsed = time.monotonic() - start
            self.assertEqual(json.loads(proc.stdout), {"values": [str(2**62)]})
            return elapsed

        small = evaluate(2048)
        self.assertLess(evaluate(16384), 32 * small)

    def test_override_resolution_and_unsupported_scalar_features(self):
        parameter = {"type": "parameter", "default": 90}
        test = {
            "id": "probe",
            "parameter_overrides": {"M.theta": 2},
            "assertions": [{"variable": "result", "time": 0}],
        }
        equation = {"lhs": "result", "rhs": "theta"}
        model = {
            "variables": {"theta": parameter, "result": {"type": "unknown"}},
            "equations": [equation],
            "tests": [test],
        }
        doc = {"models": {"M": model}}
        requests = [{"test_id": "probe", "assertion_idx": 1}]

        def evaluate():
            result = subprocess.run(
                [BINARY, "static-assertions-jsonl", "M"],
                input=json.dumps({"document": doc, "requests": requests}) + "\n",
                capture_output=True,
                text=True,
                check=True,
            )
            return json.loads(result.stdout)

        self.assertEqual(evaluate(), {"values": [str(0x4000000000000000)]})
        # §6.6.2 (Q-70): the exact hit M.theta wins over the bare alias.
        test["parameter_overrides"]["theta"] = 3
        self.assertEqual(evaluate(), {"values": [str(0x4000000000000000)]})
        test["parameter_overrides"] = {"Other.theta": 2}
        self.assertIn("unknown parameter override Other.theta", evaluate()["error"])
        test["parameter_overrides"] = {"theta": 2}
        doc["domain"] = {"element_type": "Float32"}
        self.assertIn("float32_unsupported: domain.element_type", evaluate()["error"])
        del doc["domain"]
        parameter["element_type"] = "Float32"
        self.assertIn("float32_unsupported: variable theta", evaluate()["error"])
        del parameter["element_type"]
        equation["rhs"] = {"op": "sin", "args": ["theta"]}
        parameter["units"] = "rad"
        self.assertIn("values", evaluate())
        parameter["units"] = "degree"
        self.assertIn("unsupported_construct: angle units degree", evaluate()["error"])
        del parameter["units"]
        equation["rhs"]["args"] = [{"op": "const", "args": [], "value": 90, "units": "deg"}]
        self.assertIn("unsupported_construct: angle units deg", evaluate()["error"])

        # An inline parameter is distinct from the parent's overridden theta.
        child = {"type": "parameter", "default": 7}
        model["subsystems"] = {"S": {"variables": {"theta": child}, "equations": []}}
        equation["rhs"] = "S.theta"
        self.assertEqual(evaluate(), {"values": [str(0x401C000000000000)]})
        child["element_type"] = "Float32"
        self.assertIn("float32_unsupported: variable S.theta", evaluate()["error"])

    def test_scalar_boolean_faqs_in_template_mode(self):
        fixture = ROOT / "tests/conformance/bool_and_or_reductions/fixtures/scalar_bool_and_or.esm"
        doc = json.loads(fixture.read_text())
        model = doc["models"]["scalar_bool_and_or"]
        model["equations"].insert(
            0,
            {
                "lhs": "dependent",
                "rhs": {
                    "op": "faq",
                    "args": [],
                    "output_idx": [],
                    "ranges": {},
                    "semiring": "bool_and_or",
                    "expr": "any_hot",
                },
            },
        )
        initial = model["variables"]["u"]["default"]
        with tempfile.TemporaryDirectory() as d:
            fixture_path = Path(d) / "scalar.esm"
            fixture_path.write_text(json.dumps(doc))
            case_path = Path(d) / "case.json"
            case_path.write_text(json.dumps({"const_arrays": {"u": initial}}))
            result = subprocess.run(
                [BINARY, "templates", fixture_path, "scalar_bool_and_or", case_path],
                capture_output=True,
                text=True,
                check=True,
            )
        rows = {row["name"]: row for row in json.loads(result.stdout)["results"]}
        for name, expected in {"any_hot": 1, "spread": 1, "never": 0, "dependent": 1}.items():
            self.assertEqual(rows[name].get("value"), expected, rows[name])

    def test_semiring_domain_and_shaped_boolean_refusal(self):
        def faq(ranges, expr, output_idx=(), **reduction):
            return {
                "op": "faq",
                "args": [],
                "output_idx": list(output_idx),
                **reduction,
                "ranges": ranges,
                "expr": expr,
            }

        empty = faq({"i": [1, 0]}, "i", semiring="max_product")
        zero_product = {"op": "*", "args": [0, empty]}
        expressions = {
            "signed": faq({"i": [1, 3]}, {"op": "*", "args": ["i", -1]}, semiring="max_product"),
            "zero_times_empty": zero_product,
            "positive_times_empty": {
                "op": "max",
                "args": [{"op": "*", "args": [empty, 2]}, -7],
            },
            "negative_times_empty": {
                "op": "min",
                "args": [{"op": "*", "args": [empty, -2]}, 7],
            },
            "nan_term_is_true": faq({"j": [1, 2]}, zero_product, semiring="bool_and_or"),
            "dense_product": faq({"k": [1, 1]}, empty, reduce="*"),
            "stepped_product": faq({"k": [1, 1, 1]}, empty, reduce="*"),
            "named_product": faq({"k": {"from": "one"}}, empty, reduce="*"),
            "shaped_boolean": {
                "op": "index",
                "args": [faq({"i": [1, 2], "j": [1, 2]}, 1, ("i",), semiring="bool_and_or"), 1],
            },
        }
        model = {
            "variables": {name: {"type": "unknown"} for name in expressions},
            "equations": [{"lhs": name, "rhs": rhs} for name, rhs in expressions.items()],
            "tests": [
                {
                    "id": "semiring",
                    "assertions": [{"variable": name, "time": 0} for name in expressions],
                }
            ],
        }
        doc = {
            "models": {"M": model},
            "index_sets": {"one": {"kind": "interval", "size": 1}},
        }
        requests = [
            {
                "document": doc,
                "requests": [{"test_id": "semiring", "assertion_idx": idx} for idx in indices],
            }
            for indices in (range(1, len(expressions)), [len(expressions)])
        ]
        result = subprocess.run(
            [BINARY, "static-assertions-jsonl", "M"],
            input="".join(json.dumps(request) + "\n" for request in requests),
            capture_output=True,
            text=True,
            check=True,
        )
        values, refusal = map(json.loads, result.stdout.splitlines())
        signed, zero_value, positive_product, negative_product, nan_term, *folds = [
            struct.unpack(">d", int(bits).to_bytes(8, "big"))[0] for bits in values["values"]
        ]
        self.assertEqual(signed, -1)
        self.assertTrue(math.isnan(zero_value))
        self.assertEqual(positive_product, -7)
        self.assertEqual(negative_product, 7)
        self.assertEqual(nan_term, 1)
        self.assertEqual(folds, [-math.inf] * 3)
        self.assertEqual(
            refusal["error"], "unsupported_construct: array-valued bool_and_or reduction"
        )

    def test_expression_reader_rejects_overflow_in_expression_and_metadata(self):
        with tempfile.TemporaryDirectory() as d:
            paths = [Path(d) / name for name in ("finite.json", "literal.json", "metadata.json")]
            paths[0].write_text("1.7976931348623157e308")
            paths[1].write_text("1e309")
            paths[2].write_text('{"op":"const","args":[],"attrs":{"limit":1e309}}')
            result = subprocess.run(
                [BINARY, "expressions", *paths],
                capture_output=True,
                text=True,
                check=True,
            )
        rows = json.loads(result.stdout)
        self.assertTrue(rows["finite.json"]["ok"])
        for name in ("literal.json", "metadata.json"):
            self.assertFalse(rows[name]["ok"])
            self.assertIn("outside the finite binary64 range", rows[name]["error"])

    def test_rounding_and_lazy_scalar_evaluation(self):
        midpoint = "1.00000000000000011102230246251565404236316680908203125"
        above_midpoint = midpoint + "1"
        nan = {"op": "sqrt", "args": [-1]}
        negative_zero = {"op": "-", "args": ["zero"]}
        expressions = {
            "tie": "MIDPOINT",
            "above": "p",
            "subnormal": "SUBNORMAL",
            "fold": {"op": "+", "args": [1e16, -1e16, 1]},
            "lazy": {
                "op": "ifelse",
                "args": [
                    1,
                    42,
                    {"op": "index", "args": [{"op": "const", "args": [], "value": [7]}, 2]},
                ],
            },
            "min_nan": {"op": "min", "args": [3, nan, 4]},
            "max_nan": {"op": "max", "args": [nan, 3, 4]},
            "min_positive_first": {"op": "min", "args": ["zero", negative_zero]},
            "min_negative_first": {"op": "min", "args": [negative_zero, "zero"]},
            "max_positive_first": {"op": "max", "args": ["zero", negative_zero]},
            "max_negative_first": {"op": "max", "args": [negative_zero, "zero"]},
            "zeros_equal": {"op": "==", "args": [negative_zero, "zero"]},
            "zeros_less": {"op": "<", "args": [negative_zero, "zero"]},
        }
        names = list(expressions)
        expected_values = [1, 1.0000000000000002, 5e-324, 1, 42, 0, 0, -0.0, -0.0, 0.0, 0.0, 1, 0]
        doc = {
            "esm": "2.4.0",
            "metadata": {"name": "Static edges"},
            "models": {
                "M": {
                    "variables": {
                        "p": {"type": "parameter", "default": 1},
                        "zero": {"type": "parameter", "default": 0},
                        **{name: {"type": "unknown"} for name in names},
                    },
                    "equations": [{"lhs": name, "rhs": expressions[name]} for name in names],
                    "tests": [
                        {
                            "id": "edges",
                            "parameter_overrides": {"p": "ABOVE_MIDPOINT"},
                            "time_span": {"start": 0, "end": 1},
                            "assertions": [
                                {"variable": name, "time": 0, "expected": expected}
                                for name, expected in zip(names, expected_values)
                            ],
                        }
                    ],
                }
            },
        }
        source = (
            json.dumps(doc)
            .replace('"MIDPOINT"', midpoint)
            .replace('"ABOVE_MIDPOINT"', above_midpoint)
            .replace('"SUBNORMAL"', "5e-324")
        )
        keys = [{"test_id": "edges", "assertion_idx": idx} for idx in range(1, len(names) + 1)]
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "static.esm"
            path.write_text(source, encoding="utf-8")
            result = subprocess.run(
                [BINARY, "static-assertions", path, "M"],
                input=json.dumps(keys),
                text=True,
                capture_output=True,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        bits = list(map(int, json.loads(result.stdout)))
        self.assertEqual(
            bits[:5],
            [0x3FF0000000000000, 0x3FF0000000000001, 1, 0x3FF0000000000000, 0x4045000000000000],
        )
        self.assertEqual(len(bits), len(names))
        for value in bits[5:7]:
            self.assertGreater(value & 0x7FFFFFFFFFFFFFFF, 0x7FF0000000000000)
        self.assertEqual(bits[7:], [1 << 63, 1 << 63, 0, 0, 0x3FF0000000000000, 0])


if __name__ == "__main__":
    unittest.main()
