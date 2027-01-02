#!/usr/bin/env python3
"""Test how the corpus driver reports independent format failures."""

import importlib.util
import subprocess
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "doc_corpus", Path(__file__).with_name("doc-corpus.py")
)
corpus = importlib.util.module_from_spec(spec)
spec.loader.exec_module(corpus)


class DocumentCorpus(unittest.TestCase):
    def test_failed_first_round_trip_delays_parallel_compilation(self):
        files = [corpus.ROOT / "tests" / f"{i}.esm" for i in range(3)]
        compile_threads = []

        def compile_typst(*args, **kwargs):
            compile_threads.append(threading.current_thread())
            return subprocess.CompletedProcess([], 0)

        with (
            patch("sys.argv", ["doc-corpus.py", "--typst", "typst", "--jobs", "2"]),
            patch.object(corpus, "corpus", return_value=(files, 0)),
            patch.object(corpus, "run", side_effect=[
                (1, b"", "parse-typ: failed"), (0, b"", ""), (0, b"", "")
            ]),
            patch.object(corpus.subprocess, "run", side_effect=compile_typst),
            patch("builtins.print"),
        ):
            self.assertEqual(corpus.main(), 1)
        self.assertEqual(len(compile_threads), 2)
        self.assertIs(compile_threads[0], threading.current_thread())
        self.assertIsNot(compile_threads[1], threading.current_thread())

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
                    failures, _ = corpus.check_one("esm-lean", source, out, "typst")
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
