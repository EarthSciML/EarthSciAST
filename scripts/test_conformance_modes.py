"""Test the modes of test-conformance.sh without running any binding.

python3 scripts/test_conformance_modes.py

Each test sources the script, replaces every stage that would launch a binding
with one that writes that binding's outputs from the corpus's own declared
answers, and runs `main`. The comparator, the property-corpus comparison and
the report generator are the real ones.
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
BINDINGS = ("julia", "typescript", "python", "rust", "go")

# Stands in for every producer. `fake_binding.py <binding> <output dir>` writes
# results that agree with every pin.
FAKE_BINDING = """
import json, sys
from pathlib import Path

root, binding, out = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
manifest = json.loads((out / "corpus_manifest.json").read_text())
pins = json.loads((root / "tests/invalid/expected_errors.json").read_text())
validation = {}
for entry in manifest["validation_files"]:
    pin = pins.get(entry["basename"], {}) if entry["category"] == "invalid" else {}
    validation[entry["id"]] = {
        "outcome": entry["expect"],
        "structural_errors": [
            {**e, "message": " ".join(e.get("names") or [])}
            for e in pin.get("structural_errors") or []
        ],
        "schema_errors": pin.get("schema_errors") or [],
    }
cases = {c["id"]: {"result": c["expected"]} for c in manifest["substitution_cases"]}
(out / binding).mkdir(parents=True, exist_ok=True)
(out / binding / "results.json").write_text(
    json.dumps({"validation_results": validation, "substitution_results": cases})
)
"""

FAKE_PROPERTY = """
import json, sys
from pathlib import Path

root, binding, out = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
corpus = root / "tests/property_corpus"
value = {}
for path in (corpus / "expressions").glob("expr_*.json"):
    expected = corpus / "expected" / path.name
    source = expected if expected.is_file() else path
    value[path.name] = {"ok": True, "value": json.loads(source.read_text())}
(out / binding).mkdir(parents=True, exist_ok=True)
(out / binding / "property_corpus.json").write_text(json.dumps(value))
"""

# Every function that would launch a binding, replaced. `ran` records the call.
STUBS = r"""
source "$SCRIPTS/test-conformance.sh"
OUTPUT_DIR="$WORK/out"
CORPUS_MANIFEST="$OUTPUT_DIR/corpus_manifest.json"
JULIA_OUTPUT="$OUTPUT_DIR/julia"
TYPESCRIPT_OUTPUT="$OUTPUT_DIR/typescript"
PYTHON_OUTPUT="$OUTPUT_DIR/python"
RUST_OUTPUT="$OUTPUT_DIR/rust"
GO_OUTPUT="$OUTPUT_DIR/go"
ran() { echo "$*" >> "$WORK/ran"; echo "log of $*"; }
for b in "${ALL_BINDINGS[@]}"; do
    eval "run_${b}_tests() { ran corpus $b; python3 '$WORK/fake_binding.py' '$ROOT' $b '$OUTPUT_DIR'; }"
done
run_property_corpus_producer() { ran property "$1"; python3 "$WORK/fake_property.py" "$ROOT" "$1" "$OUTPUT_DIR"; }
for fn in $(compgen -A function | grep -E \
    '^run_(determinism|cadence|pde_simulation|pde_pipeline|compiled_rhs|inline_tests|compiler_agreement)_.*_(julia|python|rust)$'); do
    eval "$fn() { ran $fn; }"
done
launch_inline_tests_julia() { ran "launch $*"; }
grade_inline_tests_julia() { ran grade; }
prepare_julia_adapter_envs() { ran prepare; }
"""


class Modes(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.out = self.work / "out"
        (self.work / "fake_binding.py").write_text(FAKE_BINDING)
        (self.work / "fake_property.py").write_text(FAKE_PROPERTY)

    def run_script(self, *args, before=""):
        """Run `main` with `args`; `before` is shell run after the stubs."""
        (self.work / "ran").write_text("")
        script = f'{STUBS}\n{before}\nmain "$@"\n'
        done = subprocess.run(
            ["bash", "-c", script, "test-conformance", *args],
            env={
                "PATH": f"{Path(sys.executable).parent}:/usr/local/bin:/usr/bin:/bin",
                "HOME": str(self.work),
                "SCRIPTS": str(SCRIPTS),
                "ROOT": str(ROOT),
                "WORK": str(self.work),
            },
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        self.log = done.stdout
        self.ran = (self.work / "ran").read_text().splitlines()
        return done.returncode

    def analysis(self):
        return json.loads((self.out / "comparison" / "analysis.json").read_text())

    def break_verdict(self, binding):
        """Flip one validation verdict in a binding's saved results."""
        path = self.out / binding / "results.json"
        results = json.loads(path.read_text())
        first = next(iter(results["validation_results"].values()))
        first["outcome"] = "invalid" if first["outcome"] == "valid" else "valid"
        path.write_text(json.dumps(results))

    def break_round_trip(self, binding):
        path = self.out / binding / "property_corpus.json"
        output = json.loads(path.read_text())
        next(iter(output.values()))["value"] = {"op": "changed", "args": []}
        path.write_text(json.dumps(output))

    def produce(self, *bindings):
        for binding in bindings:
            self.assertEqual(self.run_script("--binding-only", binding), 0, self.log)

    def test_default_run_is_every_binding_then_the_comparison(self):
        self.assertEqual(self.run_script(), 0, self.log)
        self.assertEqual(
            [r for r in self.ran if r.startswith("corpus")],
            [f"corpus {b}" for b in BINDINGS],
        )
        self.assertEqual(self.analysis()["languages_tested"], list(BINDINGS))
        self.assertNotIn("not_run", self.analysis())
        self.assertIn("determinism self-test", self.log)
        self.assertEqual(len(list((self.out / "reports").glob("*.html"))), 1)

    def test_default_run_fails_on_a_wrong_output(self):
        for output in ("results.json", "property_corpus.json"):
            with self.subTest(output=output):
                stage = "run_go_tests"
                if output == "property_corpus.json":
                    stage = "run_property_corpus_producer"
                before = f'{stage}() {{ mkdir -p "$OUTPUT_DIR/go"; echo "{{}}" > "$OUTPUT_DIR/go/{output}"; }}'
                self.assertEqual(self.run_script(before=before), 1, self.log)

    def test_binding_only_runs_and_grades_that_binding(self):
        self.assertEqual(self.run_script("--binding-only", "rust"), 0, self.log)
        self.assertTrue(self.ran)
        self.assertTrue(all("rust" in r for r in self.ran), self.ran)
        self.assertEqual(self.analysis()["languages_tested"], ["rust"])
        self.assertNotIn("self-test", self.log)

    def test_every_stage_of_the_default_run_is_in_some_bindings_run(self):
        self.assertEqual(self.run_script(), 0, self.log)
        whole = sorted(self.ran)
        parts = []
        for binding in BINDINGS:
            self.assertEqual(self.run_script("--binding-only", binding), 0, self.log)
            parts += self.ran
        self.assertEqual(sorted(parts), whole)

    def test_binding_only_fails_on_a_wrong_output(self):
        for breakage in ("results.json", "property_corpus.json"):
            with self.subTest(breakage=breakage):
                stage = (
                    "run_go_tests" if breakage == "results.json" else "run_property_corpus_producer"
                )
                before = f'{stage}() {{ mkdir -p "$OUTPUT_DIR/go"; echo "{{}}" > "$OUTPUT_DIR/go/{breakage}"; }}'
                self.assertEqual(
                    self.run_script("--binding-only", "go", before=before), 1, self.log
                )

    def test_binding_only_ignores_conflicting_lean_results(self):
        self.produce("go")
        (self.out / "go").rename(self.out / "lean")
        self.break_verdict("lean")
        self.produce("go")
        self.assertEqual(self.analysis()["languages_tested"], ["go"])
        self.assertTrue((self.out / "lean" / "results.json").exists())

    def test_property_driver_save_and_replay(self):
        corpus = self.work / "expressions"
        corpus.mkdir()
        (corpus / "expr_0.json").write_text("42")
        driver = self.work / "julia"
        driver.write_text(
            "#!/bin/sh\n"
            'case "$2" in */expr_0.json) ;; *) exit 1 ;; esac\n'
            """echo '{"expr_0.json":{"ok":true,"value":42}}'\n"""
        )
        driver.chmod(0o755)
        command = [
            sys.executable,
            str(SCRIPTS / "run-property-corpus-conformance.py"),
            "--corpus",
            str(corpus),
        ]
        env = {"PATH": str(self.work)}
        subprocess.run(
            command + ["--bindings", "julia", "--save-outputs", str(self.out)], env=env, check=True
        )
        saved = self.out / "julia" / "property_corpus.json"
        self.assertEqual(json.loads(saved.read_text()), {"expr_0.json": {"ok": True, "value": 42}})
        replay = command + [
            "--saved-outputs",
            str(self.out),
            "--required-bindings",
            "julia",
            "--fail-on-source-mismatch",
            "--fail-on-divergence",
            "--output",
            str(self.work / "report.json"),
        ]
        env["EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN"] = "/bin/false"
        subprocess.run(replay, env=env, check=True)
        del env["EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN"]
        (self.out / "lean").mkdir()
        (self.out / "lean" / saved.name).write_text(saved.read_text())
        self.break_round_trip("lean")
        self.assertEqual(subprocess.run(replay, env=env).returncode, 1)
        report = json.loads((self.work / "report.json").read_text())
        self.assertIn("lean", report["summary"]["bindings"])
        self.assertEqual(report["summary"]["diverged_count"], 1)

    def test_binding_only_does_not_grade_an_earlier_output(self):
        self.produce("go")
        before = "run_go_tests() { return 1; }"
        self.assertEqual(self.run_script("--binding-only", "go", before=before), 1, self.log)
        self.assertFalse((self.out / "go" / "results.json").exists())

    def test_compare_only_over_collected_outputs(self):
        self.produce(*BINDINGS)
        self.assertEqual(self.run_script("--compare-only", ",".join(BINDINGS)), 0, self.log)
        self.assertEqual(self.ran, [])
        self.assertEqual(self.analysis()["languages_tested"], list(BINDINGS))
        self.assertIn("inline-test self-test", self.log)

    def test_compare_only_names_a_binding_that_did_not_run(self):
        self.produce("julia", "rust")
        self.assertEqual(self.run_script("--compare-only", "julia,rust"), 0, self.log)
        self.assertEqual(self.analysis()["not_run"], ["typescript", "python", "go"])
        self.assertIn("python: not run", self.log)
        report = next((self.out / "reports").glob("*.html")).read_text()
        self.assertIn("Not run: typescript, python, go", report)

    def test_compare_only_with_one_binding_checks_its_pins(self):
        self.produce("go")
        self.assertEqual(self.run_script("--compare-only", "go"), 0, self.log)
        self.break_verdict("go")
        self.assertEqual(self.run_script("--compare-only", "go"), 1, self.log)

    def test_compare_only_fails_when_a_required_output_is_missing(self):
        self.produce("julia", "go")
        self.assertEqual(self.run_script("--compare-only", "julia,go,rust"), 1, self.log)
        self.assertIn("No results for rust", self.log)
        self.assertIn("rust: required, but", self.log)

        (self.out / "go" / "property_corpus.json").unlink()
        self.assertEqual(self.run_script("--compare-only", "julia,go"), 1, self.log)

    def test_compare_only_fails_on_a_wrong_output(self):
        for breakage in (self.break_verdict, self.break_round_trip):
            with self.subTest(breakage=breakage.__name__):
                self.produce("julia", "go")
                breakage("go")
                self.assertEqual(self.run_script("--compare-only", "julia,go"), 1, self.log)

    def test_compare_only_with_no_outputs_is_not_a_pass(self):
        self.assertEqual(self.run_script("--compare-only", "go"), 1, self.log)

    def test_jobs_print_whole_logs_in_order_and_keep_the_verdicts(self):
        # The first stage queued ends last, and one stage in the middle fails.
        before = """
        launch_inline_tests_julia() {
            echo "begin $1"; [ "$1" = native ] || sleep 1; echo "end $1"; ran "launch $1"; }
        run_cadence_conformance_julia() { echo "cadence is wrong"; return 1; }
        """
        self.assertEqual(
            self.run_script("--binding-only", "julia", "--jobs", "4", before=before),
            1,
            self.log,
        )
        lines = self.log.splitlines()
        begin = lines.index("begin interpreter")
        self.assertEqual(lines[begin + 1], "end interpreter")
        self.assertLess(begin, lines.index("begin native"))
        self.assertIn("· cadence producer (julia)", self.log)
        self.assertIn("FAILED — 1 stage(s)", self.log)
        self.assertRegex(self.log, r"\d+s  determinism producer \(julia\)")
        self.assertEqual(self.ran[0], "prepare")
        self.assertEqual(self.ran[-1], "grade")

    def test_jobs_run_the_same_stages(self):
        self.assertEqual(self.run_script("--binding-only", "python"), 0, self.log)
        sequential = sorted(self.ran)
        self.assertEqual(self.run_script("--binding-only", "python", "--jobs", "3"), 0, self.log)
        self.assertEqual(sorted(self.ran), sequential)
        self.assertEqual(self.ran[-1], "run_inline_tests_native_python")

    def test_jobs_are_bounded(self):
        before = """
        STAGE_LOG_DIR="$WORK"; STAGE_JOBS=2
        for i in 1 2 3 4; do queue_stage "s$i" sleep 0.5; done
        finish_queued_stages
        exit ${#FAILED_STAGES[@]}
        """
        start = time.monotonic()
        self.assertEqual(self.run_script(before=before), 0, self.log)
        self.assertGreaterEqual(time.monotonic() - start, 1.0)

    def test_a_queued_stage_that_dies_is_a_failure(self):
        before = """
        STAGE_LOG_DIR="$WORK"; STAGE_JOBS=2
        die() { kill -9 "$BASHPID"; }
        queue_stage "dies" die; queue_stage "lives" true
        finish_queued_stages; finish_run "this run"
        """
        self.assertEqual(self.run_script(before=before), 1, self.log)
        self.assertIn("dies ended without a verdict", self.log)

    def test_write_lowering_removes_the_snapshot_of_a_scope_excluded_tier(self):
        source = ROOT / "tests" / "conformance" / "broadcast_alignment"
        tests = self.work / "tests"
        tier = tests / "conformance" / "tier"
        (tier / "lowering").mkdir(parents=True)
        before = f"""
        TESTS_DIR='{tests}'
        check_language_availability() {{ true; }}
        _launch_inline_tests_adapter() {{ ran "launch $1"; }}
        """
        for binding in ("julia", "rust"):
            with self.subTest(binding=binding):
                manifest = json.loads((source / "manifest.json").read_text())
                manifest["bindings_required"].remove(binding)
                for fixture in manifest["fixtures"]:
                    del fixture["required"][binding]
                manifest["scope_excluded"][binding] = "synthetic"
                (tier / "manifest.json").write_text(json.dumps(manifest))
                snapshot = tier / "lowering" / f"{binding}.json"
                snapshot.write_bytes((source / "lowering" / snapshot.name).read_bytes())
                self.assertEqual(
                    self.run_script("--write-lowering", binding, before=before), 0, self.log
                )
                self.assertFalse(snapshot.exists(), self.log)
                self.assertEqual(self.ran, [])

    def test_bad_invocations(self):
        for args in (
            ["--binding-only"],
            ["--binding-only", "fortran"],
            ["--binding-only", "julia typescript"],
            ["--compare-only"],
            ["--compare-only", ""],
            ["--compare-only", "julia,fortran"],
            ["--binding-only", "go", "--compare-only", "go"],
            ["--compare-only", "go", "--compiler-agreement-only", "xla"],
            ["--jax-only", "--write-lowering", "rust"],
            ["--binding-only", "python", "--jax-only"],
            ["--jobs", "0"],
            ["--jobs"],
        ):
            with self.subTest(args=args):
                self.assertEqual(self.run_script(*args), 2, self.log)
                self.assertEqual(self.ran, [])


if __name__ == "__main__":
    unittest.main()
