#!/usr/bin/env python3
"""Gate the program surface of the Python binding's ``jax`` compiler.

The suites below have no adapter: each binding's own tests read the shared
manifest. This runner is what makes the Python tests a conformance leg. It runs
their files once and then goes through the manifests, so that a case that the
tests skip, lose or never ran fails here as one that they fail does.

    python3 scripts/run-program-surface-conformance.py --output report.json
    python3 scripts/run-program-surface-conformance.py --self-test

``--self-test`` shows that the gate can fail: it judges made-up test reports, runs
the tests of the comparisons themselves, and runs one case of every suite against
a copy of its expectations with one value changed, each of which must fail.

Exit codes: 0 every case passed, 1 a case did not, 2 the run could not start.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance_lib import REPO_ROOT, write_report  # noqa: E402

PACKAGE = REPO_ROOT / "pkg" / "earthsci-ast-py"
CONFORMANCE = REPO_ROOT / "tests" / "conformance"
#: Where the tests read the suites from (``tests/conftest.py``).
DIRECTORY_VARIABLE = "EARTHSCI_CONFORMANCE_DIR"


@dataclass(frozen=True)
class Check:
    """A test that runs once for every case of a part of a suite."""

    test: str
    cases: Callable[[dict], Iterable[str]]
    #: The part of the test's name in brackets, for a case.
    parameters: str = "{}"

    def names(self, expectations: dict) -> dict[str, str]:
        """The name of the test of each case."""
        return {c: f"{self.test}[{self.parameters.format(c)}]" for c in self.cases(expectations)}


@dataclass(frozen=True)
class Suite:
    """A directory of ``tests/conformance`` and the tests that cover it."""

    file: str
    expectations: str
    checks: tuple[Check, ...]
    #: Changes one expected value, and names the test that then has to fail.
    spoil: Callable[[dict], str]


def _ids(section: str, *kinds: str) -> Callable[[dict], list[str]]:
    def cases(manifest: dict) -> list[str]:
        return [c["id"] for c in manifest[section] if not kinds or c["kind"] in kinds]

    return cases


def _keys(section: str) -> Callable[[dict], list[str]]:
    return lambda expected: sorted(expected[section])


def _spoil_forcing(manifest: dict) -> str:
    case = manifest["cases"][0]
    next(iter(case["default_forcing"].values()))[0] += 2.0**-40
    return f"test_the_default_forcing[{case['id']}]"


def _spoil_halo(manifest: dict) -> str:
    case = next(c for c in manifest["cases"] if c["kind"] == "tile_partition")
    case["halo"][0]["lo"] += 1
    return f"test_case_under_jax[{case['id']}]"


def _spoil_initial_state(manifest: dict) -> str:
    case = manifest["cases"][0]
    name = next(name for name, value in case["expected"].items() if value)
    case["expected"][name] *= 1 + 1e-12
    return f"test_state_is_that_of_the_manifest[{case['id']}]"


def _spoil_kernel(manifest: dict) -> str:
    for case in manifest["kernels"]:
        for probe in case["probes"]:
            for values in probe["expected"].values():
                for i, value in enumerate(values if isinstance(values, list) else ()):
                    if isinstance(value, float) and value:
                        values[i] *= 1 + 1e-12
                        return f"test_a_kernel_gives_the_analytic_values[{case['id']}]"
    raise ValueError("no kernel has an expected value that is not zero")


def _spoil_provided(manifest: dict) -> str:
    case = manifest["cases"][0]
    case["du_default"][0] += 1e-9
    return f"test_a_program_holds_the_data_of_the_providers[{case['id']}]"


def _spoil_mounted(expected: dict) -> str:
    fixture = sorted(expected["values"])[0]
    values = expected["values"][fixture]
    values[next(iter(values))] += 2.0**-24
    return f"test_a_mounted_component_is_evaluated_in_its_precision[{fixture}]"


def _spoil_rounding(expected: dict) -> str:
    fixture = sorted(expected["derivatives"])[0]
    values = expected["derivatives"][fixture]["Float32"]
    values[0] += 2.0**-24
    return f"test_jax_evaluates_in_the_requested_precision[{fixture}-Float32]"


def _spoil_start(document: dict) -> str:
    document["models"]["M"]["variables"]["x"]["default"] = 1.5
    return "test_an_increment_below_the_precision_of_the_state_vanishes[RK45]"


def _requests(section: str) -> Callable[[dict], list[str]]:
    def cases(expected: dict) -> list[str]:
        return [f"{f}-{kind}" for f, kinds in sorted(expected[section].items()) for kind in kinds]

    return cases


_METHODS = ("RK23", "RK45", "DOP853", "Radau", "BDF", "LSODA")

SUITES = {
    "public_rhs_program": Suite(
        "test_public_rhs_program.py",
        "manifest.json",
        (
            Check("test_the_surface", _ids("cases")),
            Check("test_the_default_forcing", _ids("cases")),
            Check("test_no_two_sets_share_an_epoch", _ids("cases")),
            Check("test_the_parameter_vector", _ids("cases")),
            Check("test_each_task_agrees_with_native", _ids("cases")),
            Check("test_a_result_does_not_depend_on_what_ran_before", _ids("cases")),
            Check("test_threads_share_a_program", _ids("cases")),
            Check(
                "test_replacing_a_buffer_changes_the_result_and_compiles_nothing",
                _ids("cases", "forcing", "array_parameters"),
            ),
            Check(
                "test_the_program_with_its_arrays_built_in_agrees",
                _ids("cases", "array_parameters"),
            ),
            Check("test_a_failed_check_is_raised_with_its_code", _ids("cases", "fault")),
        ),
        _spoil_forcing,
    ),
    "range_restricted_rhs": Suite(
        "test_range_restricted_rhs.py",
        "manifest.json",
        (Check("test_case_under_jax", _ids("cases")),),
        _spoil_halo,
    ),
    "strip_and_expose": Suite(
        "test_strip_and_expose_conformance.py",
        "manifest.json",
        (
            Check("test_per_class_strip", _ids("per_class"), "jax-{}"),
            Check("test_stripped_object_matches_the_golden", _ids("stripped_goldens"), "jax-{}"),
            Check("test_a_stripped_problem_is_not_solvable", _ids("not_solvable"), "jax-{}"),
            Check("test_a_kernel_gives_the_analytic_values", _ids("kernels")),
            Check("test_what_remains_is_the_document_without_its_events", _ids("remaining_rhs")),
            Check("test_a_spec_that_does_not_resolve_is_refused", _ids("refusals")),
        ),
        _spoil_kernel,
    ),
    "initial_state": Suite(
        "test_initial_state_conformance.py",
        "manifest.json",
        (
            Check("test_state_is_that_of_the_manifest", _ids("cases")),
            Check("test_state_is_where_a_run_starts", _ids("cases")),
        ),
        _spoil_initial_state,
    ),
    "provider_forcing": Suite(
        "test_provider_forcing_program.py",
        "manifest.json",
        (Check("test_a_program_holds_the_data_of_the_providers", _ids("cases")),),
        _spoil_provided,
    ),
    "mount_element_type": Suite(
        "test_mount_element_type.py",
        "expected.json",
        (
            Check("test_a_mounted_component_is_evaluated_in_its_precision", _keys("values")),
            Check("test_a_mount_that_mixes_precisions_is_refused", _keys("build_errors")),
        ),
        _spoil_mounted,
    ),
    "precision_source": Suite(
        "test_precision_source.py",
        "expected.json",
        (
            Check("test_jax_evaluates_in_the_requested_precision", _requests("derivatives")),
            Check("test_jax_refuses_the_requested_precision", _requests("build_errors")),
        ),
        _spoil_rounding,
    ),
    "precision_integration": Suite(
        "test_float32_integration.py",
        # The document itself: its state stays exactly where it starts.
        "vanishing_increment.esm",
        (
            Check(
                "test_an_increment_below_the_precision_of_the_state_vanishes",
                lambda document: _METHODS,
            ),
        ),
        _spoil_start,
    ),
}


def _expectations(suite: str) -> dict:
    return json.loads((CONFORMANCE / suite / SUITES[suite].expectations).read_text())


def _pytest(arguments: list[str], results: Path, **environment: str) -> int:
    command = [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider"]
    command += ["--durations=10", f"--junitxml={results}", *arguments]
    done = subprocess.run(command, cwd=PACKAGE, env={**os.environ, **environment}, check=False)
    return done.returncode


def outcomes(results: Path) -> dict[tuple[str, str], str]:
    """The outcome of every test of a JUnit report, by its file and its name."""
    found = {}
    for case in ET.parse(results).getroot().iter("testcase"):
        file = case.get("classname", "").rpartition(".")[2] + ".py"
        worst = [kind for kind in ("error", "failure", "skipped") if case.find(kind) is not None]
        found[file, case.get("name", "")] = worst[0] if worst else "passed"
    return found


def judge(suite: str, expectations: dict, found: dict[tuple[str, str], str]) -> dict[str, dict]:
    """What each check of ``suite`` came to: its number of cases, and the cases that
    did not pass with what happened to them."""
    report = {}
    for check in SUITES[suite].checks:
        names = check.names(expectations)
        results = {case: found.get((SUITES[suite].file, n), "missing") for case, n in names.items()}
        report[check.test] = {
            "cases": len(names),
            "not_passed": {case: how for case, how in results.items() if how != "passed"},
        }
    return report


def passed(report: dict[str, dict]) -> bool:
    return all(check["cases"] and not check["not_passed"] for check in report.values())


def run(output: Path) -> int:
    with tempfile.TemporaryDirectory() as directory:
        results = Path(directory) / "results.xml"
        code = _pytest([f"tests/{suite.file}" for suite in SUITES.values()], results)
        if not results.exists():
            print(f"the tests did not run (exit code {code})", file=sys.stderr)
            return 2
        found = outcomes(results)
    suites = {name: judge(name, _expectations(name), found) for name in SUITES}
    # A test that belongs to no case must pass as well.
    status = "ok" if code == 0 and all(map(passed, suites.values())) else "fail"
    write_report(
        {"binding": "python", "compiler": "jax", "status": status, "suites": suites}, output
    )
    for name, checks in suites.items():
        for test, check in checks.items():
            lost = check["not_passed"]
            print(f"{name:>22}  {check['cases'] - len(lost):>3}/{check['cases']:<3} {test}")
            for case, how in lost.items():
                print(f"{'':>22}  {how.upper()} {case}")
    print(f"status: {status.upper()}")
    return int(status != "ok")


# --------------------------------------------------------------------------- #
# That the gate can fail
# --------------------------------------------------------------------------- #


def _judges_reports() -> list[str]:
    """A report with one test failed, skipped or absent must not pass."""
    problems = []
    for name, suite in SUITES.items():
        expectations = _expectations(name)
        names = [n for check in suite.checks for n in check.names(expectations).values()]
        good = {(suite.file, n): "passed" for n in names}
        if not passed(judge(name, expectations, good)):
            problems.append(f"{name}: a report in which every case passed is refused")
        for how in ("failure", "error", "skipped", None):
            bad = {**good, (suite.file, names[-1]): how}
            if how is None:
                del bad[suite.file, names[-1]]
            if passed(judge(name, expectations, bad)):
                problems.append(f"{name}: a report with a case '{how or 'missing'}' passes")
    return problems


def _spoiled_copy(directory: Path) -> dict[str, tuple[str, str]]:
    """Fill ``directory`` with the conformance suites, one expected value changed in
    each of :data:`SUITES`. Returns the test that must see it, by suite."""
    wanted = {}
    for entry in CONFORMANCE.iterdir():
        if entry.name not in SUITES:
            (directory / entry.name).symlink_to(entry)
            continue
        suite = SUITES[entry.name]
        copy = directory / entry.name
        copy.mkdir()
        for child in entry.iterdir():
            if child.name != suite.expectations:
                (copy / child.name).symlink_to(child)
        expectations = _expectations(entry.name)
        wanted[entry.name] = suite.file, suite.spoil(expectations)
        (copy / suite.expectations).write_text(json.dumps(expectations))
    return wanted


def self_test() -> int:
    problems = _judges_reports()
    with tempfile.TemporaryDirectory() as directory:
        results = Path(directory) / "results.xml"
        if _pytest(["tests/test_field_comparison.py"], results):
            problems.append("the tests of the comparisons fail")
        spoiled = Path(directory) / "conformance"
        spoiled.mkdir()
        wanted = _spoiled_copy(spoiled)
        nodes = [f"tests/{file}::{name}" for file, name in wanted.values()]
        print("Each of the next tests must fail: an expected value was changed.", flush=True)
        _pytest([*nodes, "--tb=no"], results, **{DIRECTORY_VARIABLE: str(spoiled)})
        found = outcomes(results)
        for suite, test in wanted.items():
            how = found.get(test, "missing")
            if how != "failure":
                problems.append(f"{suite}: with a wrong expectation, {test[1]} is '{how}'")
    for problem in problems:
        print(f"self-test: {problem}", file=sys.stderr)
    print(f"self-test: {'FAIL' if problems else 'OK'}")
    return int(bool(problems))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--output", type=Path, help="where to write the report")
    parser.add_argument("--self-test", action="store_true", help="show that the gate can fail")
    arguments = parser.parse_args()
    if arguments.self_test:
        return self_test()
    if arguments.output is None:
        parser.error("--output is required")
    return run(arguments.output)


if __name__ == "__main__":
    sys.exit(main())
