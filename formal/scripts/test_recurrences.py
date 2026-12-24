#!/usr/bin/env python3
"""Check Lean on the recurrence tier beyond its inline assertions.

The shared runner scores Lean on the values. It holds a participant to an
`expected_fault` only when the fixture's `required` map names it, and no map
names Lean, so the faults are checked here, with the rejections, the pinned
build inspection and the cycles that stay an `observed_cycle`.
"""

import copy
import importlib.util
import json
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TIER = ROOT / "tests" / "conformance" / "recurrence"
MANIFEST = TIER / "manifest.json"
SPEC = importlib.util.spec_from_file_location(
    "lean_inline_tests", ROOT / "scripts" / "run-lean-inline-tests.py"
)
ADAPTER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ADAPTER)

# Documents under tests/invalid whose cycle no recurrence candidate owns.
CYCLES = (
    "observed_cycle_array_elementwise",
    "observed_cycle_op_named_variable",
    "recurrence_group_not_candidate_bare_only",
    "recurrence_group_not_candidate_scalar_member",
)


def analyse(documents):
    proc = subprocess.run(
        [ADAPTER.BINARY, "recurrences"],
        input=json.dumps(documents),
        capture_output=True,
        text=True,
        check=True,
    )
    return json.loads(proc.stdout)


def index(name, *subscripts):
    return {"op": "index", "args": [name, *subscripts]}


def node(op, *args):
    return {"op": op, "args": list(args)}


def sweep(body, **ranges):
    return {
        "op": "faq",
        "args": [],
        "output_idx": ["k"],
        "ranges": {"k": {"from": "steps"}, **ranges},
        "expr": body,
    }


def document(equations, shapes=None, sizes=None, parameters=None):
    """A one-model document. A variable without an entry in `shapes` is scalar."""
    shapes = shapes or {}
    variables = {name: {"type": "unknown"} for name, _ in equations}
    for name, shape in shapes.items():
        variables[name]["shape"] = shape
    for name, value in (parameters or {}).items():
        variables[name] = {"type": "parameter", "default": value}
    return {
        "esm": "2.4.0",
        "metadata": {"name": "R"},
        "index_sets": {
            name: {"kind": "interval", "size": size}
            for name, size in (sizes or {"steps": 4}).items()
        },
        "models": {
            "R": {
                "variables": variables,
                "equations": [{"lhs": name, "rhs": rhs} for name, rhs in equations],
            }
        },
    }


class Recurrences(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixtures = json.loads(MANIFEST.read_text())["fixtures"]

    def test_expected_faults(self):
        faulting = [f for f in self.fixtures if "expected_fault" in f]
        self.assertTrue(faulting)
        for fixture in faulting:
            with self.subTest(fixture=fixture["id"]):
                result = ADAPTER.run_fixture(MANIFEST, fixture)
                self.assertNotIn("assertions", result, result)
                self.assertEqual(result.get("status"), "refused", result)
                self.assertEqual(result.get("code"), fixture["expected_fault"]["code"], result)

    def test_rejections(self):
        cases = json.loads((TIER / "rejections.json").read_text())["cases"]
        self.assertTrue(cases)
        results = analyse([case["document"] for case in cases])
        for case, result in zip(cases, results, strict=True):
            with self.subTest(case=case["id"]):
                self.assertEqual(
                    (result.get("code"), result.get("path")),
                    (case["expected_code"], case["expected_path"]),
                    result,
                )

    def test_accepted_neighbours(self):
        cases = json.loads((TIER / "rejections.json").read_text())["accepted"]
        self.assertTrue(cases)
        results = analyse([case["document"] for case in cases])
        for case, result in zip(cases, results, strict=True):
            with self.subTest(case=case["id"]):
                self.assertNotIn("code", result, result)
                self.assertTrue(result.get("recurrences"), result)

    def test_inspection(self):
        pinned = [f for f in self.fixtures if "inspection" in f]
        self.assertTrue(pinned)
        documents = [
            json.loads(ADAPTER.INLINE.fixture_path(MANIFEST, f).read_text()) for f in pinned
        ]
        for fixture, result in zip(pinned, analyse(documents), strict=True):
            with self.subTest(fixture=fixture["id"]):
                self.assertEqual(result.get("recurrences"), fixture["inspection"], result)

    def test_canonical_index_spellings(self):
        fixture = {
            "id": "recurrence_index_canonical_forms",
            "path": "valid/recurrence_index_canonical_forms.esm",
            "model": "RecurrenceIndexCanonicalForms",
        }
        result = ADAPTER.run_fixture(MANIFEST, fixture)
        self.assertTrue(result.get("assertions"), result)
        for assertion in result["assertions"]:
            self.assertTrue(assertion["passed"], assertion)

    def test_cycles_no_candidate_owns(self):
        documents = [
            json.loads((ROOT / "tests" / "invalid" / f"{name}.esm").read_text()) for name in CYCLES
        ]
        expected = json.loads((ROOT / "tests" / "invalid" / "expected_errors.json").read_text())
        for name, result in zip(CYCLES, analyse(documents), strict=True):
            with self.subTest(document=name):
                [error] = expected[f"{name}.esm"]["structural_errors"]
                self.assertEqual(
                    (result.get("code"), result.get("path")), (error["code"], error["path"]), result
                )

    def test_exemption_is_gated_on_candidacy(self):
        self_read = index("s", node("-", "k", 1))
        documents = {
            "scalar x ~ x + 1": document([("x", node("+", "x", 1))]),
            "bare s ~ s + 1": document([("s", node("+", "s", 1))], {"s": ["steps"]}),
            "x and y": document([("x", node("+", "y", 1)), ("y", node("*", "x", 2))]),
        }
        for name, result in zip(documents, analyse(list(documents.values())), strict=True):
            with self.subTest(document=name):
                self.assertEqual(result.get("code"), "observed_cycle", result)
                self.assertEqual(result.get("path"), "/models/R", result)
        # A bound symbol is not the variable it is spelled like.
        shadowed = document(
            [("k", sweep(node("+", "k", 1))), ("s", sweep(self_read))],
            {"k": ["steps"], "s": ["steps"]},
        )
        [result] = analyse([shadowed])
        self.assertEqual([r["var"] for r in result.get("recurrences", [])], ["s"], result)

    def test_admission_table(self):
        lag = {"a": [0, 2]}
        huge = 2**62
        rows = {
            "earlier": (node("-", "k", 1), {}, (1, True)),
            "straddling": (node("-", "k", "a"), lag, (2, False)),
            "parameter": (node("-", "k", "p"), {}, (0, False)),
            "earlier symbol": (node("-", "k", node("+", "a", 1)), lag, (3, True)),
            "pinned factor": (node("-", "k", node("*", 2, "one")), {"one": [1, 1]}, (2, True)),
            "float literal": (node("-", "k", 1.0), {}, (1, True)),
            "annihilated": (node("+", "k", node("*", 0, "p"), -1), {}, (1, True)),
            "largest lag": (node("+", "k", -huge, -huge + 1), {}, (2 * huge - 1, True)),
            "same or later": (node("+", "k", "a"), lag, None),
            "other axis's symbol": ("a", lag, None),
            "half": (node("-", "k", 0.5), {}, None),
            "two free factors": (node("+", "k", node("*", "p", "a")), lag, None),
            "scaled by a range": (node("*", "k", "a"), lag, None),
            "other operator": (node("floor", "k"), {}, None),
            "outside 64 bits": (node("+", "k", -huge, -huge, -1), {}, None),
            "partial sum outside": (node("+", "k", -huge, -huge, -1, huge, huge), {}, None),
            "partial product outside": (
                node("-", "k", node("*", 4, huge, "zero"), 1),
                {"zero": [0, 0]},
                None,
            ),
            # The negated operand is no partial result: 2^63 is outside, -1 + 2^63 is not.
            "subtraction of -2^63": (
                node("-", node("-", "k", 1), -2 * huge, huge, huge),
                {},
                (1, True),
            ),
            # The canonical form orders the two products by their JSON, `[-3,…` before
            # `[2,…`, so the running sum passes below -2^63 whichever is written first.
            "order of non-leaf operands": (
                node("+", node("*", 2, "big"), node("*", -3, "big"), "k", node("*", 1, "big"), -1),
                {"big": [huge, huge]},
                None,
            ),
        }
        documents = [
            document(
                [("s", sweep(index("s", argument), **ranges))],
                {"s": ["steps"]},
                parameters={"p": 1},
            )
            for argument, ranges, _ in rows.values()
        ]
        for (name, (_, _, expected)), result in zip(rows.items(), analyse(documents), strict=True):
            with self.subTest(row=name):
                if expected is None:
                    self.assertEqual(result.get("code"), "recurrence_not_wellfounded", result)
                else:
                    [report] = result.get("recurrences", [None])
                    self.assertEqual((report["max_lag"], report["lag_proven"]), expected, result)

    def test_rows_without_a_shared_case(self):
        ill, form = "recurrence_not_wellfounded", "recurrence_unsupported_form"
        earlier = index("s", node("-", "k", 1))

        def ranged(bounds):
            return {**sweep(earlier), "ranges": {"k": bounds}}

        def plane(*reads):
            return {
                "op": "faq",
                "args": [],
                "output_idx": ["k", "j"],
                "ranges": {"k": {"from": "steps"}, "j": {"from": "steps"}},
                "expr": node("+", *reads),
            }

        one, two = ["steps"], ["steps", "steps"]
        back_k = index("s", node("-", "k", 1), "j")
        back_j = index("s", "k", node("-", "j", 1))
        rows = {
            "start other than 1 on the second axis": (
                {**plane(back_j), "ranges": {"k": [2, 4], "j": [0, 3]}},
                two,
                ill,
            ),
            "omitted off-axis range": ({**plane(back_k), "ranges": {"k": [1, 4]}}, two, ill),
            "unresolved range": (ranged([1, "p"]), one, form),
            "reads disagree on the axis": (plane(back_k, back_j), two, ill),
            "shifted off the axis": (
                plane(index("s", node("-", "k", 1), node("+", "j", 1))),
                two,
                ill,
            ),
            "too few subscripts": (plane(index("s", node("-", "k", 1))), two, ill),
            "not a faq": (node("+", earlier, 1), one, form),
            "faq over another frame": (sweep(back_k), two, form),
        }
        documents = [
            document([("s", rhs)], {"s": shape}, parameters={"p": 4})
            for rhs, shape, _ in rows.values()
        ]
        for (name, (_, _, code)), result in zip(rows.items(), analyse(documents), strict=True):
            with self.subTest(row=name):
                self.assertEqual(
                    (result.get("code"), result.get("path")),
                    (code, "/models/R/equations/0/rhs"),
                    result,
                )

    def test_unmodelled_off_axis_range_is_not_a_rejection(self):
        # The format allows it; the model does not evaluate it.
        read = index("s", node("-", "k", 1), "j")
        rhs = {
            **sweep(read),
            "output_idx": ["k", "j"],
            "ranges": {"k": [1, 4], "j": [2, 3]},
        }
        [result] = analyse([document([("s", rhs)], {"s": ["steps", "steps"]})])
        self.assertNotIn("recurrences", result, result)
        self.assertFalse(str(result.get("code")).startswith("recurrence_"), result)

    def test_whole_array_carrier(self):
        read = index("s", node("-", "k", 1))
        for op in ("transpose", "concat"):
            with self.subTest(op=op):
                carrier = {**node(op, read), **({"axis": 0} if op == "concat" else {})}
                [result] = analyse([document([("s", sweep(index(carrier, 1)))], {"s": ["steps"]})])
                self.assertEqual(result.get("code"), "recurrence_unsupported_form", result)

    def test_unpublished_and_out_of_axis_reads_fault(self):
        # A lag of a parameter: 0 reads the cell being written, 5 falls off the
        # axis, -1 reads a later cell. `max` would launder a zero or a NaN.
        body = node(
            "ifelse", node("<=", "k", 1), 1, node("max", index("s", node("-", "k", "p")), 0)
        )
        doc = document([("s", sweep(body))], {"s": ["steps"]}, parameters={"p": 1})
        doc["models"]["R"]["tests"] = [
            {"id": "t", "assertions": [{"variable": "s", "time": 0, "coords": {"steps": 4}}]}
        ]
        lines = []
        for value in (1, 0, 5, -1):
            case = copy.deepcopy(doc)
            case["models"]["R"]["tests"][0]["parameter_overrides"] = {"p": value}
            lines.append(
                json.dumps({"document": case, "requests": [{"test_id": "t", "assertion_idx": 1}]})
            )
        proc = subprocess.run(
            [ADAPTER.BINARY, "static-assertions-jsonl", "R"],
            input="\n".join(lines) + "\n",
            capture_output=True,
            text=True,
            check=True,
        )
        good, *bad = map(json.loads, proc.stdout.splitlines())
        self.assertEqual([ADAPTER.decode_float_bits(v) for v in good["values"]], [1.0])
        self.assertEqual(bad, [{"error": "E_TREEWALK_RECUR_UNAVAILABLE"}] * 3)

    def test_float32_outside_a_closed_recurrence_is_refused(self):
        fixture = ROOT / "tests" / "fixtures" / "recurrence" / "06_recurrence_float32_state.esm"
        doc = json.loads(fixture.read_text())
        model = doc["models"]["RecurrenceFloat32State"]
        model["variables"]["total"] = {"type": "unknown"}
        model["equations"].append({"lhs": "total", "rhs": index("s", 10)})
        [result] = analyse([doc])
        self.assertEqual(result.get("code"), "float32_unsupported", result)


if __name__ == "__main__":
    unittest.main()
