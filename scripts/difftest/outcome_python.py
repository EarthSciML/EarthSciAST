"""JSON Lines adapter: what the Python binding makes of a document (`outcome.py`)."""

import json
import struct
import sys

import numpy as np
from earthsci_ast import flatten, load_path, validate
from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.serialize import to_json_compact


def outcome(request: dict) -> dict:
    answer: dict = {}

    def stage(name, run):
        try:
            return run()
        except Exception as exc:  # noqa: BLE001 - any refusal is an answer
            code = getattr(exc, "code", None) or type(exc).__name__
            answer[f"{name}_error"] = f"{code}: {exc}"
            if getattr(exc, "records", None):
                answer["findings"] = [
                    {
                        "code": r["code"],
                        "path": r.get("path", ""),
                        "details": r.get("details") or {},
                    }
                    for r in exc.records
                ]
            return None

    def values():
        with np.errstate(all="ignore"):
            results = run_inline_tests(file, model_name=request["model"], compiler="native")
        return {
            f"{r.test_id}/{r.assertion_idx}": {"error": r.message}
            if r.actual is None
            else {"bits": str(int.from_bytes(struct.pack(">d", r.actual), "big"))}
            for r in results
        }

    file = stage("load", lambda: load_path(request["path"]))
    if file is None:
        return answer
    result = stage("validate", lambda: validate(file))
    if result is not None:
        answer["findings"] = [
            {"code": e.code, "path": e.path, "details": e.details or {}}
            for e in result.structural_errors
        ]
    stage("flatten", lambda: flatten(file))
    saved = stage("save", lambda: to_json_compact(file))
    answer["saved"] = None if saved is None else json.loads(saved)
    if request["evaluate"]:
        answer["values"] = stage("evaluate", values)
    return answer


for line in sys.stdin:
    print(json.dumps(outcome(json.loads(line)), default=str), flush=True)
