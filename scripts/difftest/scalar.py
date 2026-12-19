#!/usr/bin/env python3
"""Seeded differential tests for static ESM expressions."""

from __future__ import annotations

import argparse
import json
import math
import os
import selectors
import shlex
import struct
import subprocess
import sys
import time
from collections import Counter
from collections.abc import Iterable, Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Any

from hypothesis import given, seed, settings, strategies as st
from shaped_cases import KINDS, fixture as shaped_fixture, input_values as array_inputs

ROOT = Path(__file__).resolve().parents[2]
MODEL = "Probe"
PARAMETERS = ("a", "b", "c")
REQUEST = {"test_id": "probe", "assertion_idx": 1}
EDGES = (
    0.0,
    1.0,
    -1.0,
    5e-324,
    -5e-324,
    2.0**-1022,
    2.0**31 - 1,
    -(2.0**31),
    2.0**53,
    sys.float_info.max,
    -sys.float_info.max,
)
VALUES = st.one_of(
    st.sampled_from(EDGES),
    st.integers(-32, 32).map(float),
    # Arguments for which the elementary functions are finite and inexact.
    st.floats(-40.0, 40.0).map(lambda value: 0.0 if value == 0.0 else value),
    st.floats(allow_nan=False, allow_infinity=False, width=64).map(
        lambda value: 0.0 if value == 0.0 else value
    ),
)
COMPARISONS = ("<", "<=", ">", ">=", "==", "!=")
# esm-spec §4.2 "Accuracy" (formal/QUESTIONS.md Q-119): the elementary
# functions other than `sqrt` and `^` are within one binary64 step of the
# correctly rounded result, so the spec allows two between two bindings. As
# for `^`, this bound covers the participants as measured instead: every
# difference seen between them and glibc has been one step.
LIBM_STEPS = 1
# `^` is within 10 steps of the correctly rounded result, so the spec allows 20
# between two bindings. This bound covers the participants as measured instead
# (formal/QUESTIONS.md Q-119): the Rust XLA lane's spelled-out powers reach 8
# steps and glibc's `pow` 1, about 9 apart, with margin.
POW_STEPS = 12
# Participants exempt from the bounds of some functions, and those functions
# (CONFORMANCE_SPEC.md §5.5.8, formal/QUESTIONS.md Q-123: Go's `math.Pow`,
# `math.Sin`, `math.Cos` and `math.Tan`). A document using any of them is not
# sent to the participant.
EXEMPT = {"go": frozenset({"^", "pow", "sin", "cos", "tan"})}
# The elementary functions the Lean model evaluates through the platform math
# library (`Elem Float` in formal/Esm/Expr/Core.lean), with the number of
# binary64 steps by which two bindings' results may differ. `sqrt` is
# correctly rounded. Each application gets its own variable (`hoist`).
LIBM_UNARY = ("exp", "log", "log10", "sin", "cos", "tan")
FUNCTIONS = (
    {"sqrt": 0}
    | dict.fromkeys((*LIBM_UNARY, "atan2"), LIBM_STEPS)
    | dict.fromkeys(("^", "pow"), POW_STEPS)
)
# Use parameters to exercise pow itself in every participant. Native builds
# rewrite small literal exponents, which have separate conformance fixtures.
EXPONENT_INPUTS = {
    f"exponent_{i}": value for i, value in enumerate((-3, -2, -1, 0.5, 2, 3, 4), 1)
}
EXPONENTS = st.sampled_from(tuple(EXPONENT_INPUTS))
ARRAY_OPS = {"broadcast", "concat", "faq", "index", "makearray", "reshape", "transpose"}


def node(op: str, *args: Any) -> dict:
    return {"op": op, "args": list(args)}


def extend(terms: st.SearchStrategy) -> st.SearchStrategy:
    conditions = st.builds(node, st.sampled_from(COMPARISONS), terms, terms)
    return st.one_of(
        st.builds(node, st.sampled_from(("-", "abs", "floor", "ceil", "sign")), terms),
        st.builds(node, st.sampled_from(("sqrt", *LIBM_UNARY)), terms),
        st.builds(node, st.sampled_from(("sqrt", *LIBM_UNARY)), terms),
        st.builds(node, st.sampled_from(("atan2", "^")), terms, terms),
        st.builds(node, st.just("^"), terms, EXPONENTS),
        st.builds(node, st.sampled_from(("-", "/")), terms, terms),
        st.tuples(
            st.sampled_from(("+", "*", "min", "max")), st.lists(terms, min_size=2, max_size=5)
        ).map(lambda pair: node(pair[0], *pair[1])),
        conditions,
        st.builds(node, st.just("not"), conditions),
        st.builds(node, st.sampled_from(("and", "or")), conditions, conditions),
        st.builds(node, st.just("ifelse"), conditions, terms, terms),
    )


def hoist(expr: Any, definitions: list[tuple[str, dict]]) -> Any:
    """Give each application of `FUNCTIONS` its own variable."""
    if not isinstance(expr, dict):
        return expr
    expr = expr | {"args": [hoist(arg, definitions) for arg in expr["args"]]}
    if expr["op"] not in FUNCTIONS:
        return expr
    name = f"lib_{len(definitions) + 1}"
    definitions.append((name, expr))
    return name


def document(expr: Any, values: tuple[float, ...]) -> dict:
    definitions: list[tuple[str, Any]] = []
    definitions.append(("result", hoist(expr, definitions)))
    referenced = {term for _, rhs in definitions for term in walk(rhs) if isinstance(term, str)}
    return {
        "esm": "2.4.0",
        "metadata": {"name": "ScalarProbe", "description": "Generated scalar differential fixture"},
        "models": {
            MODEL: {
                "variables": {
                    **{
                        name: {
                            "type": "parameter",
                            "units": "1",
                            "description": name,
                            "default": value,
                        }
                        for name, value in input_values(values)
                        if name in referenced
                    },
                    **{
                        name: {"type": "unknown", "units": "1", "description": name}
                        for name, _ in definitions
                    },
                },
                "equations": [{"lhs": name, "rhs": rhs} for name, rhs in definitions],
                "tests": [
                    {
                        "id": REQUEST["test_id"],
                        "time_span": {"start": 0, "end": 1},
                        "assertions": [
                            {"variable": name, "time": 0, "expected": 0} for name, _ in definitions
                        ],
                    }
                ],
            }
        },
    }


def input_values(values: tuple[float, ...]) -> Iterator[tuple[str, float]]:
    # §5.5.3.1 permits numeric narrowing at parse time. Construct negative
    # zero in the AST from an integer zero rather than depending on spelling.
    yield from zip((*PARAMETERS, "zero"), (*values, 0), strict=True)
    yield from EXPONENT_INPUTS.items()


def dumps(value: Any, **kwargs: Any) -> str:
    return json.dumps(value, allow_nan=False, **kwargs)


def parse_bits(bits: str) -> int:
    if not isinstance(bits, str) or not bits.isascii() or not bits.isdecimal():
        raise ValueError(f"invalid binary64 bit string {bits!r}")
    encoding = int(bits)
    if not 0 <= encoding < 2**64:
        raise ValueError(f"binary64 encoding out of range: {bits}")
    return encoding


def bits_to_float(bits: int) -> float:
    return struct.unpack(">d", bits.to_bytes(8, "big"))[0]


class AdapterRejection(Exception):
    """An adapter returned a document error through the wire protocol."""


@contextmanager
def adapter(command: list[str]):
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        assert proc.stdin is not None and proc.stdout is not None
        os.set_blocking(proc.stdin.fileno(), False)
        os.set_blocking(proc.stdout.fileno(), False)
        try:
            yield proc
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def exemptions(fixture: dict, names: Iterable[str]) -> dict[str, str]:
    """Map each participant exempt from a function the document uses to a label."""
    used = {
        equation["rhs"].get("op")
        for equation in fixture["models"][MODEL]["equations"]
        if isinstance(equation["rhs"], dict)
    }
    return {
        name: f"{name} exempt ({', '.join(sorted(used & EXEMPT[name]))})"
        for name in names
        if used & EXEMPT.get(name, frozenset())
    }


def ask(proc: subprocess.Popen, request: dict, timeout: float) -> tuple[int, ...]:
    assert proc.stdin is not None and proc.stdout is not None
    pending = memoryview((dumps(request) + "\n").encode("utf-8"))
    deadline = time.monotonic() + timeout
    line = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdin, selectors.EVENT_WRITE)
        while True:
            ready = selector.select(max(0, deadline - time.monotonic()))
            if not ready or time.monotonic() >= deadline:
                raise RuntimeError(f"{proc.args[0]} timed out waiting for a result")
            try:
                if pending:
                    pending = pending[os.write(proc.stdin.fileno(), pending) :]
                    if not pending:
                        selector.unregister(proc.stdin)
                        selector.register(proc.stdout, selectors.EVENT_READ)
                else:
                    chunk = os.read(proc.stdout.fileno(), 65536)
                    if not chunk:
                        raise RuntimeError(
                            f"{proc.args[0]} exited before returning a complete result"
                        )
                    line.extend(chunk)
                    if b"\n" in chunk:
                        break
            except BlockingIOError:
                continue
    try:
        response = json.loads(line)
    except json.JSONDecodeError as exc:
        raise ValueError(f"{proc.args[0]} returned an invalid JSON reply") from exc
    if "error" in response:
        raise AdapterRejection(response["error"])
    values = response["values"]
    if not isinstance(values, list) or len(values) != len(request["requests"]):
        raise ValueError(f"{proc.args[0]} returned the wrong number of assertion values")
    return tuple(map(parse_bits, values))


def agree(reference: int, result: int) -> bool:
    # The operations have fixed binary64 order. The NaN rule concerns
    # propagation, for which the payload and sign are immaterial.
    return reference == result or (
        math.isnan(bits_to_float(reference)) and math.isnan(bits_to_float(result))
    )


def ordinal(bits: int) -> int:
    """Position in the binary64 order, with both zeros at 0."""
    return bits if bits < 2**63 else -(bits - 2**63)


def within_steps(reference: int, result: int, steps: int) -> bool:
    # Equal bits and two NaNs agree. The ULP tolerance applies to finite values.
    if agree(reference, result):
        return True
    x, y = bits_to_float(reference), bits_to_float(result)
    if not (math.isfinite(x) and math.isfinite(y)):
        return False
    if x == 0.0 and y == 0.0:
        # The sign of a zero result is fixed (esm-spec §4.2, C99 Annex F).
        return False
    return abs(ordinal(reference) - ordinal(result)) <= steps


def literal(bits: int) -> Any:
    """An expression whose value is exactly these binary64 bits."""
    value = bits_to_float(bits)
    if math.isnan(value):
        return node("/", 0, 0)
    if math.isinf(value):
        return node("/", 1 if value > 0 else -1, 0)
    if value == 0.0:
        return node("-", 0) if math.copysign(1.0, value) < 0 else 0
    return value


def substitute(expr: Any, values: dict[str, Any]) -> Any:
    if isinstance(expr, str):
        return values.get(expr, expr)
    if isinstance(expr, dict):
        return {key: substitute(arg, values) for key, arg in expr.items()}
    if isinstance(expr, list):
        return [substitute(arg, values) for arg in expr]
    return expr


def function_variables(fixture: dict) -> dict[str, int]:
    """Variables defined by one of `FUNCTIONS`, with the steps they may differ by.

    The comparison is sound only when each application has its own variable
    and its operands are computed exactly, so any other placement is refused.
    """
    steps = {}
    for equation in fixture["models"][MODEL]["equations"]:
        rhs = equation["rhs"]
        top = rhs.get("op") if isinstance(rhs, dict) else None
        if top in FUNCTIONS:
            steps[equation["lhs"]] = FUNCTIONS[top]
        for term in walk(rhs["args"] if top in FUNCTIONS else rhs):
            if isinstance(term, dict) and FUNCTIONS.keys() & {term.get("op"), term.get("fn")}:
                raise ValueError(
                    f"{equation['lhs']}: an elementary function must define its own variable"
                )
    return steps


def pinned(fixture: dict, values: dict[str, int]) -> dict:
    """The fixture with each elementary-function variable read as `values`.

    Each such variable keeps its own equation, so Lean evaluates the function
    at the participant's operands.
    """
    literals = {name: literal(bits) for name, bits in values.items()}
    model = fixture["models"][MODEL]
    equations = [
        equation | {"rhs": substitute(equation["rhs"], literals)} for equation in model["equations"]
    ]
    return fixture | {"models": {MODEL: model | {"equations": equations}}}


def walk(expr: Any) -> Iterator[Any]:
    yield expr
    if isinstance(expr, dict):
        for arg in expr.values():
            yield from walk(arg)
    elif isinstance(expr, list):
        for arg in expr:
            yield from walk(arg)


def edge(value: float) -> str | None:
    if math.isnan(value):
        return "NaN"
    if math.isinf(value):
        return "infinity"
    if value == 0.0:
        return "-0" if math.copysign(1.0, value) < 0 else "+0"
    if abs(value) < sys.float_info.min:
        return "subnormal"
    if value in EDGES:
        return "boundary"
    return None


def has_shaped_variables(model: dict) -> bool:
    return any(variable.get("shape") for variable in model.get("variables", {}).values()) or any(
        has_shaped_variables(subsystem) for subsystem in model.get("subsystems", {}).values()
    )


def is_shaped(fixture: dict) -> bool:
    """Whether a document needs array evaluation, which scalar-only participants skip."""
    if "index_sets" in fixture:
        return True
    models = fixture["models"]
    return any(has_shaped_variables(model) for model in models.values()) or any(
        isinstance(term, dict)
        and (
            "coords" in term
            or term.get("op") in ARRAY_OPS
            or (term.get("op") == "const" and isinstance(term.get("value"), list))
        )
        for term in walk(models)
    )


class Mismatch(Exception):
    def __init__(self, fixture: dict, outcomes: dict[str, str]):
        super().__init__(", ".join(f"{name}={value}" for name, value in outcomes.items()))
        self.fixture = fixture
        self.sweep_kind: str | None = None


def compare(
    fixture: dict,
    participants: dict[str, subprocess.Popen],
    timeout: float,
    stats: Counter[str] | None = None,
) -> tuple[float, ...]:
    """Compare every participant with Lean and return Lean's values.

    Exact operations agree bit for bit. Where a participant's result of an
    elementary function differs from Lean's, Lean re-evaluates the document
    with that participant's function results as inputs for the same test and
    sample time. Each function result must then lie within its `FUNCTIONS`
    steps of Lean's value at the participant's operands, and every other
    value must agree bit for bit. `stats` counts those re-evaluations and the
    documents an exempt participant was not sent.
    """
    stats = Counter() if stats is None else stats
    functions = function_variables(fixture)
    assertions = [
        (test["id"], index, assertion["variable"], assertion.get("time"))
        for test in fixture["models"][MODEL]["tests"]
        for index, assertion in enumerate(test["assertions"], 1)
    ]
    if not assertions:
        raise ValueError("differential fixture requires at least one inline assertion")
    requests = [{"test_id": test_id, "assertion_idx": index} for test_id, index, _, _ in assertions]
    request = {"document": fixture, "requests": requests}
    responses = {}
    errors = {}
    exempt = exemptions(fixture, participants)
    for label in exempt.values():
        stats[label] += 1
    participants = {name: proc for name, proc in participants.items() if name not in exempt}
    for name, proc in participants.items():
        try:
            responses[name] = ask(proc, request, timeout)
        except AdapterRejection as exc:
            errors[name] = f"error: {exc}"
    lean = () if "lean" in errors else responses["lean"]
    steps = [functions.get(variable) for _, _, variable, _ in assertions]
    groups: dict[tuple[str, float | None], list[int]] = {}
    for i, (test_id, _, _, sample_time) in enumerate(assertions):
        groups.setdefault((test_id, sample_time), []).append(i)

    def matches(name: str, index: int) -> bool:
        reference, value = references.get(name, lean)[index], responses[name][index]
        if steps[index] is None:
            return agree(reference, value)
        return within_steps(reference, value, steps[index])

    references = {}
    for name, values in responses.items() if lean else ():
        for indices in groups.values():
            if all(steps[i] is None or agree(lean[i], values[i]) for i in indices):
                continue
            inputs = {assertions[i][2]: values[i] for i in indices if steps[i] is not None}
            try:
                replay = ask(
                    participants["lean"],
                    {
                        "document": pinned(fixture, inputs),
                        "requests": [requests[i] for i in indices],
                    },
                    timeout,
                )
                if name not in references:
                    references[name] = list(lean)
                reference = references[name]
                for i, value in zip(indices, replay, strict=True):
                    reference[i] = value
            except AdapterRejection as exc:
                errors[f"lean with {name} inputs"] = f"error: {exc}"
            stats[f"{name} re-evaluated"] += 1
    difference = next(
        (index for index in range(len(lean)) for name in responses if not matches(name, index)),
        None,
    )
    if errors or difference is not None:
        index = difference if difference is not None else 0

        def show(bits: int) -> str:
            return f"{bits_to_float(bits)!r} (0x{bits:016x})"

        outcomes = {name: show(values[index]) for name, values in responses.items()}
        outcomes |= {
            f"lean with {name} inputs": show(reference[index])
            for name, reference in references.items()
            if reference[index] != lean[index]
        }
        test_id, assertion_idx, _, _ = assertions[index]
        raise Mismatch(fixture, {"assertion": f"{test_id}/{assertion_idx}"} | outcomes | errors)
    return tuple(map(bits_to_float, lean))


def run_sweep(
    participants: dict[str, subprocess.Popen], args: argparse.Namespace, *, shaped: bool, count: int
) -> None:
    op_counts: Counter[str] = Counter()
    edge_counts: Counter[str] = Counter()
    function_stats: Counter[str] = Counter()
    cases = 0
    disagreements = 0
    shrinking = not args.observer
    runner_error: Exception | None = None
    if shaped:
        families = [shaped_fixture(MODEL, REQUEST["test_id"], kind) for kind in KINDS]
    else:
        expr = st.recursive(
            st.one_of(st.sampled_from(PARAMETERS), st.just(node("-", "zero"))),
            extend,
            max_leaves=12,
        )
        families = [st.builds(document, expr, st.tuples(VALUES, VALUES, VALUES))]

    def check(fixture: dict) -> None:
        nonlocal cases, disagreements, runner_error
        if runner_error is not None:
            return
        try:
            result = compare(fixture, participants, args.timeout, function_stats)
        except Mismatch:
            if shrinking:
                raise
            disagreements += 1
            result = ()
        except (OSError, ValueError, RuntimeError, KeyError, TypeError) as exc:
            # A broken stream can leave a late reply in flight. Do not
            # reuse it to shrink an adapter startup or protocol failure.
            runner_error = exc
            return
        if shrinking and args.observer:
            return
        cases += 1
        model = fixture["models"][MODEL]
        op_counts.update(
            {
                term["op"]
                for term in walk(model["equations"])
                if isinstance(term, dict) and "op" in term
            }
        )
        observed = [var["default"] for var in model["variables"].values() if "default" in var]
        observed.extend(array_inputs(fixture))
        observed.extend(result)
        edge_counts.update({kind for value in observed if (kind := edge(value)) is not None})

    def sweep() -> None:
        cases_per_family, remainder = divmod(count, len(families))
        try:
            for index, family in enumerate(families):
                family_count = cases_per_family + (index < remainder)
                if family_count == 0:
                    break
                test = settings(
                    max_examples=family_count,
                    deadline=None,
                    database=None,
                    report_multiple_bugs=False,
                )(given(family)(check))
                seed(args.seed)(test)()
                if runner_error is not None:
                    break
        finally:
            if runner_error is not None:
                raise runner_error

    kind = "shaped" if shaped else "scalar"
    try:
        sweep()
        print(
            f"{cases} {kind} cases for {', '.join(participants)} "
            f"(seed {args.seed}, {disagreements} disagreements)",
            flush=True,
        )
        print("Operators", dict(sorted(op_counts.items())), flush=True)
        print("Edges", dict(sorted(edge_counts.items())), flush=True)
        if function_stats:
            print("Elementary functions", dict(sorted(function_stats.items())), flush=True)
        if disagreements:
            # Replay the same seed with failures enabled so Hypothesis can
            # shrink one discrepancy after coverage for the sweep is reported.
            shrinking = True
            sweep()
    except Mismatch as exc:
        exc.sweep_kind = kind
        raise


def run(
    commands: dict[str, list[str]],
    args: argparse.Namespace,
    scalar_only: frozenset[str] = frozenset(),
) -> None:
    with ExitStack() as stack:
        participants = {name: stack.enter_context(adapter(cmd)) for name, cmd in commands.items()}
        # Scalar-only participants are not asked about shaped documents at all,
        # so an error from one can never pass for agreement.
        array_participants = {
            name: proc for name, proc in participants.items() if name not in scalar_only
        }
        if args.fixture is not None:
            for path in args.fixture:
                fixture = json.loads(path.read_text(encoding="utf-8"))
                selected = array_participants if is_shaped(fixture) else participants
                try:
                    compare(fixture, selected, args.timeout)
                except Mismatch:
                    print(f"Disagreement on {path}", file=sys.stderr)
                    raise
                exempt = exemptions(fixture, selected)
                compared = ", ".join(name for name in selected if name not in exempt)
                held_out = "".join(f"; {label}" for label in exempt.values())
                print(f"{path} passed for {compared}{held_out}")
            if args.shaped_cases is None:
                return
        first = array_participants if args.shaped else participants
        run_sweep(first, args, shaped=args.shaped, count=args.cases)
        if args.shaped_cases is not None:
            run_sweep(array_participants, args, shaped=True, count=args.shaped_cases)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lean", type=Path, default=ROOT / "formal/.lake/build/bin/esm-lean")
    parser.add_argument("--adapter", action="append", default=[], metavar="NAME=COMMAND")
    parser.add_argument(
        "--scalar-adapter",
        action="append",
        default=[],
        metavar="NAME=COMMAND",
        help="add a participant that is skipped for shaped documents",
    )
    parser.add_argument("--seed", type=int, default=20261026)
    parser.add_argument("--cases", type=int, default=200)
    parser.add_argument("--timeout", type=float, default=30.0)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--shaped", action="store_true", help="generate static array expressions")
    mode.add_argument("--shaped-cases", type=int, help="add a shaped sweep after the scalar sweep")
    parser.add_argument(
        "--fixture",
        type=Path,
        action="append",
        help="replay a fixture before the combined sweeps, or on its own",
    )
    parser.add_argument(
        "--observer", action="store_true", help="report disagreements without failing"
    )
    parser.add_argument("--reproducer", type=Path)
    args = parser.parse_args()
    if args.cases < 1 or not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--cases and --timeout must be positive")
    if args.shaped_cases is not None and args.shaped_cases < 1:
        parser.error("--shaped-cases must be positive")
    commands = {
        "lean": [str(args.lean.resolve()), "static-assertions-jsonl", MODEL],
        "python": [sys.executable, str(Path(__file__).with_name("scalar_python.py"))],
    }
    scalar_only = set()
    specs = [(spec, False) for spec in args.adapter]
    specs += [(spec, True) for spec in args.scalar_adapter]
    for adapter_spec, scalar in specs:
        name, sep, command = adapter_spec.partition("=")
        argv = shlex.split(command)
        if not sep or not name or name in commands or not argv:
            parser.error(f"invalid or duplicate adapter {adapter_spec!r}")
        commands[name] = argv
        if scalar:
            scalar_only.add(name)
    try:
        run(commands, args, frozenset(scalar_only))
    except Mismatch as exc:
        if exc.sweep_kind is not None:
            path = (
                args.reproducer or ROOT / "conformance-results" / f"{exc.sweep_kind}-difftest.esm"
            )
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(dumps(exc.fixture, indent=2) + "\n", encoding="utf-8")
            print(f"Seed {args.seed} shrank a disagreement to {path}", file=sys.stderr)
        print(str(exc), file=sys.stderr)
        return 0 if args.observer else 1
    except (OSError, ValueError, RuntimeError, KeyError, TypeError) as exc:
        print(f"Differential runner failed: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
