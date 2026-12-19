"""Regression cases for differential comparison and the adapter deadline."""

import json
import sys
import unittest
from collections import Counter
from contextlib import nullcontext
from types import SimpleNamespace
from unittest.mock import call, patch

from scalar import (
    EXPONENT_INPUTS,
    ROOT,
    AdapterRejection,
    Mismatch,
    adapter,
    ask,
    compare,
    document,
    is_shaped,
    node,
    run,
    within_steps,
)


class AdapterDeadline(unittest.TestCase):
    def test_waits_for_a_complete_line(self):
        child = """
import sys
import time
sys.stdin.readline()
sys.stdout.write('{"values":')
sys.stdout.flush()
time.sleep(0.5)
print('["0"]}')
"""
        with adapter([sys.executable, "-c", child]) as process:
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                ask(process, {}, 0.1)

    def test_includes_writing_the_request(self):
        with adapter([sys.executable, "-c", "import time; time.sleep(0.5)"]) as process:
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                ask(process, {"large": "x" * 1_000_000}, 0.1)

    def test_rejects_replies_with_missing_values(self):
        child = 'input(); print(\'{"values":["0"]}\')'
        with adapter([sys.executable, "-c", child]) as process:
            with self.assertRaisesRegex(ValueError, "wrong number of assertion values"):
                ask(process, {"requests": [{}, {}]}, 1)


class DifferentialFailures(unittest.TestCase):
    args = SimpleNamespace(
        fixture=None,
        observer=False,
        shaped=False,
        seed=20261026,
        cases=5,
        timeout=1,
        shaped_cases=None,
    )

    def test_replays_and_sweeps_share_adapter_processes(self):
        fixture = ROOT / "tests/differential/scalar/negative_zero_min.esm"
        args = SimpleNamespace(**(vars(self.args) | {"fixture": [fixture], "shaped_cases": 7}))
        stages = []
        child = object()
        with (
            patch("scalar.adapter", return_value=nullcontext(child)) as launch,
            patch("scalar.compare", side_effect=lambda *_: stages.append("replay")),
            patch(
                "scalar.run_sweep", side_effect=lambda *_, **kw: stages.append(kw["shaped"])
            ) as sweep,
        ):
            run({"lean": ["esm-lean"]}, args)
        launch.assert_called_once_with(["esm-lean"])
        self.assertEqual(stages, ["replay", False, True])
        self.assertEqual(
            sweep.call_args_list,
            [
                call({"lean": child}, args, shaped=False, count=5),
                call({"lean": child}, args, shaped=True, count=7),
            ],
        )

    def test_scalar_only_participants_skip_shaped_documents(self):
        scalar = ROOT / "tests/differential/scalar/rank_zero.esm"
        shaped = ROOT / "tests/differential/shaped/lazy_cell_gather_parameter_index.esm"
        args = SimpleNamespace(
            **(vars(self.args) | {"fixture": [scalar, shaped], "shaped_cases": 7})
        )
        processes = {"lean": object(), "go": object(), "typescript": object()}
        asked = []
        sweeps = []
        with (
            patch("scalar.adapter", side_effect=lambda cmd: nullcontext(processes[cmd[0]])),
            patch(
                "scalar.compare", side_effect=lambda _, selected, __: asked.append(list(selected))
            ),
            patch(
                "scalar.run_sweep",
                side_effect=lambda selected, *_, **kw: sweeps.append(
                    (list(selected), kw["shaped"])
                ),
            ),
        ):
            run({name: [name] for name in processes}, args, frozenset({"go", "typescript"}))
        scalar_participants = ["lean", "go", "typescript"]
        self.assertEqual(asked, [scalar_participants, ["lean"]])
        self.assertEqual(sweeps, [(scalar_participants, False), (["lean"], True)])

    def test_shaped_documents_are_recognized(self):
        for path in sorted((ROOT / "tests/differential").glob("*/*.esm")):
            with self.subTest(path=path.name):
                document = json.loads(path.read_text(encoding="utf-8"))
                self.assertEqual(is_shaped(document), path.parent.name == "shaped")

    def test_transport_failure_does_not_retry_the_stream(self):
        with patch("scalar.compare", side_effect=RuntimeError("adapter timed out")) as compare:
            with self.assertRaisesRegex(RuntimeError, "adapter timed out"):
                run({}, self.args)
        compare.assert_called_once()

    def test_comparison_disagreement_remains_a_hypothesis_failure(self):
        def disagree(document, *_):
            raise Mismatch(document, {"lean": "0", "python": "1"})

        with patch("scalar.compare", side_effect=disagree) as compare:
            with self.assertRaisesRegex(Mismatch, "lean=0, python=1") as error:
                run({}, self.args)
        self.assertGreater(compare.call_count, 1)
        self.assertEqual(error.exception.sweep_kind, "scalar")

    def test_later_assertion_disagreement_is_reported(self):
        assertions = [{"variable": "first"}, {"variable": "second"}]
        test = {"id": "probe", "assertions": assertions}
        fixture = {"models": {"Probe": {"equations": [], "tests": [test]}}}
        adjacent = (0x3FF0000000000000, 0x3FF0000000000001)
        for lean, binding in ((0, 2**63), adjacent):
            with self.subTest(lean=lean, binding=binding):
                with patch("scalar.ask", side_effect=[(0, lean), (0, binding)]):
                    with self.assertRaisesRegex(Mismatch, "assertion=probe/2"):
                        compare(fixture, {"lean": object(), "python": object()}, 1)


ONE = 0x3FF0000000000000


class ElementaryFunctions(unittest.TestCase):
    fixture = document(node("-", node("exp", "a"), "b"), (1.0, 2.0, 3.0))
    participants = {"lean": object(), "python": object()}

    def test_small_exponents_are_parameters(self):
        for name, value in EXPONENT_INPUTS.items():
            with self.subTest(exponent=value):
                fixture = document(node("^", "a", name), (1.0, 2.0, 3.0))
                model = fixture["models"]["Probe"]
                self.assertEqual(model["variables"][name]["type"], "parameter")
                self.assertEqual(model["variables"][name]["default"], value)
                self.assertEqual(model["equations"][0]["rhs"], node("^", "a", name))

    def test_each_application_defines_a_variable(self):
        equations = self.fixture["models"]["Probe"]["equations"]
        self.assertEqual(
            equations,
            [
                {"lhs": "lib_1", "rhs": node("exp", "a")},
                {"lhs": "result", "rhs": node("-", "lib_1", "b")},
            ],
        )

    def test_steps_in_binary64_order(self):
        largest = 0x7FEFFFFFFFFFFFFF
        self.assertTrue(within_steps(ONE, ONE - 1, 1))
        self.assertFalse(within_steps(ONE, ONE + 2, 1))
        self.assertTrue(within_steps(1, 2**63 | 1, 2))
        infinity = 0x7FF0000000000000
        self.assertTrue(within_steps(infinity, infinity, 1))
        self.assertFalse(within_steps(infinity, largest, 1))
        self.assertFalse(within_steps(2**63 | largest, 2**63 | infinity, 1))
        self.assertFalse(within_steps(0, 2**63, 1))
        self.assertFalse(within_steps(0, 2**63, 0))
        self.assertFalse(within_steps(0x7FF8000000000000, ONE, 1))

    def test_exact_operations_use_the_participant_function_results(self):
        # Lean re-evaluates `result` from Python's `exp` value. The pinned
        # reference is exact, so a further step in `result` is a disagreement.
        lean, python, pinned = (ONE, 7), (ONE + 1, 9), (ONE, 9)
        with patch("scalar.ask", side_effect=[lean, python, pinned]) as ask:
            compare(self.fixture, self.participants, 1)
        request = ask.call_args.args[1]
        rhs = request["document"]["models"]["Probe"]["equations"][1]["rhs"]
        self.assertEqual(rhs, node("-", 1.0000000000000002, "b"))
        with patch("scalar.ask", side_effect=[lean, (ONE + 1, 10), pinned]):
            with self.assertRaisesRegex(Mismatch, "assertion=probe/2"):
                compare(self.fixture, self.participants, 1)

    def test_function_results_beyond_the_bound_disagree(self):
        lean = (ONE, 7)
        with patch("scalar.ask", side_effect=[lean, (ONE + 2, 7), lean]):
            with self.assertRaisesRegex(Mismatch, "assertion=probe/1"):
                compare(self.fixture, self.participants, 1)

    def test_replay_pins_are_local_to_the_test_and_sample_time(self):
        fixture = document(node("-", node("exp", "a"), "b"), (1.0, 2.0, 3.0))
        model = fixture["models"]["Probe"]
        test = model["tests"][0]
        at_zero = test["assertions"]
        at_one = [assertion | {"time": 1} for assertion in at_zero]
        model["tests"] = [
            test | {"assertions": [at_zero[0], at_one[0], at_zero[1], at_one[1]]},
            test | {"id": "other", "parameter_overrides": {"a": 2.0}},
        ]
        two = 0x4000000000000000
        four = 0x4010000000000000
        lean = (ONE, two, 7, 8, four, 9)
        python = (ONE + 1, two + 1, 10, 11, four + 1, 12)
        replies = [lean, python, (ONE, 10), (two, 11), (four, 12)]
        with patch("scalar.ask", side_effect=replies) as ask:
            compare(fixture, self.participants, 1)
        requests = [c.args[1] for c in ask.call_args_list]
        for replay, indices, value in zip(
            requests[2:],
            ([0, 2], [1, 3], [4, 5]),
            (1.0000000000000002, 2.0000000000000004, 4.000000000000001),
            strict=True,
        ):
            self.assertEqual(replay["requests"], [requests[0]["requests"][i] for i in indices])
            rhs = replay["document"]["models"]["Probe"]["equations"][1]["rhs"]
            self.assertEqual(rhs, node("-", value, "b"))

    def test_errors_are_disagreements_even_beside_a_nonfinite_result(self):
        infinity = 0x7FF0000000000000
        refusal = AdapterRejection("0.0 cannot be raised to a negative power")
        with patch("scalar.ask", side_effect=[(infinity, infinity), refusal]):
            with self.assertRaisesRegex(Mismatch, "python=error"):
                compare(self.fixture, self.participants, 1)

    def test_power_has_its_own_bound_and_skips_exempt_participants(self):
        fixture = document(node("^", "a", -2), (1.0, 2.0, 3.0))
        participants = {"lean": object(), "python": object(), "go": object()}
        lean = (ONE, ONE)
        stats = Counter()
        with patch("scalar.ask", side_effect=[lean, (ONE + 12, ONE + 12), (ONE, ONE + 12)]) as ask:
            compare(fixture, participants, 1, stats)
        self.assertNotIn(participants["go"], [c.args[0] for c in ask.call_args_list])
        self.assertEqual(stats["go exempt (^)"], 1)
        with patch("scalar.ask", side_effect=[lean, (ONE + 13, ONE + 13), (ONE, ONE + 13)]):
            with self.assertRaisesRegex(Mismatch, "assertion=probe/1"):
                compare(fixture, participants, 1)

    def test_circular_functions_skip_exempt_participants(self):
        fixture = document(node("tan", "a"), (1.0, 2.0, 3.0))
        participants = {"lean": object(), "python": object(), "go": object()}
        stats = Counter()
        with patch("scalar.ask", side_effect=[(ONE, ONE), (ONE, ONE)]) as ask:
            compare(fixture, participants, 1, stats)
        self.assertNotIn(participants["go"], [c.args[0] for c in ask.call_args_list])
        self.assertEqual(stats["go exempt (tan)"], 1)

    def test_unhoisted_functions_are_refused(self):
        fixture = document("a", (1.0, 2.0, 3.0))
        fixture["models"]["Probe"]["equations"][0]["rhs"] = node("+", node("sin", "a"), 1)
        with self.assertRaisesRegex(ValueError, "own variable"):
            compare(fixture, self.participants, 1)


if __name__ == "__main__":
    unittest.main()
