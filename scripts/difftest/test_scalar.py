"""Regression cases for differential comparison and the adapter deadline."""

import json
import sys
import unittest
from contextlib import nullcontext
from types import SimpleNamespace
from unittest.mock import call, patch

from scalar import ROOT, Mismatch, adapter, ask, compare, is_shaped, run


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
        def disagree(document, _participants, _timeout):
            raise Mismatch(document, {"lean": "0", "python": "1"})

        with patch("scalar.compare", side_effect=disagree) as compare:
            with self.assertRaisesRegex(Mismatch, "lean=0, python=1") as error:
                run({}, self.args)
        self.assertGreater(compare.call_count, 1)
        self.assertEqual(error.exception.sweep_kind, "scalar")

    def test_later_assertion_disagreement_is_reported(self):
        fixture = {"models": {"Probe": {"tests": [{"id": "probe", "assertions": [{}, {}]}]}}}
        adjacent = (0x3FF0000000000000, 0x3FF0000000000001)
        for lean, binding in ((0, 2**63), adjacent):
            with self.subTest(lean=lean, binding=binding):
                with patch("scalar.ask", side_effect=[(0, lean), (0, binding)]):
                    with self.assertRaisesRegex(Mismatch, "assertion=probe/2"):
                        compare(fixture, {"lean": object(), "python": object()}, 1)


if __name__ == "__main__":
    unittest.main()
