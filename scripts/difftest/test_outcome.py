"""Tests of how `outcome.py` tells differences between participants apart."""

import json
import sys
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from outcome import KNOWN, Adapter, code_of, differences, record, replay

BITS = {"one": str(0x3FF0000000000000), "two": str(0x4000000000000000)}


def answer(*codes, value="one", saved=1, **fields):
    findings = [{"code": c, "path": "/models/M", "details": {"variable": "v"}} for c in codes]
    values = {"probe/1": {"bits": BITS[value]}}
    return {"findings": findings, "saved": saved, "values": values} | fields


def lean(**fields):
    return {"values": {"probe/1": {"bits": BITS["one"]}}} | fields


class Differences(unittest.TestCase):
    def signatures(self, verdict=None, **answers):
        return set(differences(answers, verdict))

    def test_agreement(self):
        self.assertEqual(self.signatures(lean=lean(), python=answer(), rust=answer()), set())
        refused = lean(flatten_error="undefined_variable: v")
        both = answer("undefined_variable")
        self.assertEqual(self.signatures(lean=refused, python=both, rust=both), set())

    def test_lean_decides_who_is_wrong(self):
        refused = lean(flatten_error="undefined_variable: v")
        found = self.signatures(lean=refused, python=answer(), rust=answer())
        self.assertEqual(
            found, {"accepts:python:undefined_variable", "accepts:rust:undefined_variable"}
        )
        found = self.signatures(lean=lean(), python=answer(value="two"), rust=answer(value="two"))
        self.assertEqual(found, {"values:python", "values:rust"})

    def test_an_unmodelled_document_still_compares_the_bindings(self):
        unmodelled = lean(flatten_error="unsupported_construct: v")
        found = self.signatures(
            lean=unmodelled, go=answer(), python=answer(), rust=answer("undefined_variable")
        )
        self.assertEqual(found, {"unmodelled:lean", "refuses:rust:undefined_variable"})

    def test_a_verdict_catches_participants_that_are_all_wrong(self):
        found = self.signatures((False, "rule"), lean=lean(), python=answer(), rust=answer())
        self.assertEqual(found, {f"accepts-invalid-rule:{n}" for n in ("lean", "python", "rust")})

    def test_a_document_nobody_evaluates(self):
        def failed(message):
            return {"findings": [], "saved": 1, "evaluate_error": message}

        code = "array_shape_mismatch"
        self.assertEqual(self.signatures(python=failed(code), rust=failed(code)), set())
        found = self.signatures(python=failed(code), rust=failed("not two axes"))
        self.assertEqual(found, {f"unevaluated:python:{code}", "unevaluated:rust:uncoded"})

    def test_reports_saved_forms_repeats_and_time(self):
        found = self.signatures(go=answer(), python=answer(), rust=answer(saved=2))
        self.assertEqual(found, {"saved:rust"})
        twice = answer("undefined_variable", "undefined_variable")
        once = answer("undefined_variable")
        self.assertEqual(
            self.signatures(python=twice, rust=once), {"repeats:python:undefined_variable"}
        )
        found = self.signatures(go={"slow": True}, python=answer(), rust=answer())
        self.assertEqual(found, {"slow:go"})

    def test_codes_come_from_the_shared_registry(self):
        self.assertEqual(code_of("output_idx: undefined_variable: v"), "undefined_variable")
        self.assertEqual(
            code_of("at row 3: E_TREEWALK_CONSTARRAY_OOB"), "E_TREEWALK_CONSTARRAY_OOB"
        )
        self.assertEqual(code_of("does not contain a model"), "uncoded")


class Restart(unittest.TestCase):
    def test_a_participant_that_hangs_answers_the_next_request(self):
        child = (
            "import json, sys, time\n"
            "for line in sys.stdin:\n"
            "    time.sleep(json.loads(line)['sleep'])\n"
            "    print('{\"findings\": []}', flush=True)\n"
        )
        adapter = Adapter([sys.executable, "-c", child], 2, {"sleep": 0})
        self.addCleanup(adapter.close)
        self.assertEqual(adapter.ask({"sleep": 600}), {"slow": True})
        self.assertEqual(adapter.ask({"sleep": 0}), {"findings": []})


class KnownDisagreements(unittest.TestCase):
    def test_each_has_a_summary_and_a_document(self):
        entries = json.loads(KNOWN.read_text("utf-8"))
        signatures = [s for entry in entries for s in entry["signatures"]]
        self.assertEqual(len(signatures), len(set(signatures)))
        for entry in entries:
            with self.subTest(entry["signatures"]):
                self.assertTrue(entry["signatures"] and entry["summary"])
                self.assertIn("main.esm", entry["files"])

    def test_record_covers_differences_with_few_documents(self):
        both, one = {"main.esm": 1}, {"main.esm": 2}
        found = {1: {"values:rust": "", "saved:go": ""}, 2: {"saved:go": ""}}
        participants = SimpleNamespace(ask=lambda files: files["main.esm"])
        new = {
            "f/values:rust": {"detail": "x", "files": both, "verdict": None},
            "f/saved:go": {"detail": "y", "files": one, "verdict": None},
        }
        with patch("outcome.differences", side_effect=lambda answers, _: found[answers]):
            (entry,) = record(participants, [], new)
            self.assertEqual(entry["signatures"], sorted(new))
            self.assertEqual(replay(participants, [entry]), [])
            stale = entry | {"files": one}
            self.assertEqual(replay(participants, [stale]), [(stale, ["f/values:rust"])])


if __name__ == "__main__":
    unittest.main()
