#!/usr/bin/env python3
"""Test how the corpus driver reports independent format failures."""

import importlib.util
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "doc_corpus", Path(__file__).with_name("doc-corpus.py")
)
corpus = importlib.util.module_from_spec(spec)
spec.loader.exec_module(corpus)


class DocumentCorpus(unittest.TestCase):
    def test_markdown_failure_still_compiles_a_successful_typst_round_trip(self):
        source = corpus.ROOT / "tests" / "example.esm"
        out = Path("out")
        compile_failure = subprocess.CompletedProcess([], 1, "", "invalid Typst")
        for typst_ok in (True, False):
            with self.subTest(typst_ok=typst_ok):
                stdout = b"typst-round-trip-ok\n" if typst_ok else b""
                stderr = "parse-md: failed"
                if not typst_ok:
                    stderr += "\nparse-typ: failed"
                with (
                    patch.object(corpus, "run", return_value=(1, stdout, stderr)),
                    patch.object(corpus.subprocess, "run", return_value=compile_failure) as compile_typst,
                ):
                    failures = corpus.check_one("esm-lean", source, out, "typst")
                expected = [("round trip", f"{source}: {stderr}")]
                if typst_ok:
                    compile_typst.assert_called_once()
                    self.assertIn(str(out / "example.typ"), compile_typst.call_args.args[0])
                    expected.append(("typst compile", f"{source}: invalid Typst"))
                else:
                    compile_typst.assert_not_called()
                self.assertEqual(failures, expected)


if __name__ == "__main__":
    unittest.main()
