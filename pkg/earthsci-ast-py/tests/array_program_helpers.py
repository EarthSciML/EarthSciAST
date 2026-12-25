"""Documents and comparisons shared by the tests of array program lowering."""

from __future__ import annotations

import json
from collections.abc import Mapping, Sequence
from typing import Any

import numpy as np
from conftest import CONFORMANCE_DIR, FIXTURES_ROOT

from earthsci_ast import esm_problem, load_path, load_string
from earthsci_ast.array_program import ArrayProgram, LoweringOptions
from earthsci_ast.simulation_array import observed_at_state


def op(name: str, *args: object, **fields: object) -> dict:
    return {"op": name, "args": list(args), **fields}


def index(name: object, *subscripts: object) -> dict:
    return op("index", name, *subscripts)


def faq(expr: object, output: str, ranges: Mapping[str, object], **fields: object) -> dict:
    """``output`` lists the output symbols, separated by spaces."""
    return op("faq", output_idx=output.split(), ranges=dict(ranges), expr=expr, **fields)


def document(
    sets: Mapping[str, Any], variables: Mapping[str, Any], definitions: Mapping[str, object]
) -> dict:
    """A model ``M`` of observeds, and of one state ``u`` that decays. A size
    stands for an interval, and a list of index sets for a variable over them."""
    index_sets = {
        name: {"kind": "interval", "size": of} if isinstance(of, int) else of
        for name, of in sets.items()
    }
    declared = {
        name: {"type": "unknown", "shape": of} if isinstance(of, list) else of
        for name, of in variables.items()
    }
    return {
        "esm": "2.4.0",
        "metadata": {"name": "M"},
        "index_sets": index_sets,
        "models": {
            "M": {
                "variables": {"u": {"type": "unknown", "default": 2.0}, **declared},
                "equations": [
                    {"lhs": op("D", "u", wrt="t"), "rhs": op("-", "u")},
                    *({"lhs": name, "rhs": rhs} for name, rhs in definitions.items()),
                ],
            }
        },
    }


def const(value: object) -> dict:
    return op("const", value=np.asarray(value).tolist())


def build_of(source: dict, compiler: str = "jax", **options: Any) -> Any:
    problem = esm_problem(load_string(json.dumps(source)), (0.0, 1.0), compiler=compiler, **options)
    return problem.build


def program_of(build: Any, names: Sequence[str]) -> ArrayProgram:
    """The program that computes observeds alone."""
    return build._lower(LoweringOptions(derivatives=False, observeds=tuple(names)))


def observed_at(build: Any, names: Sequence[str], y: Any = None) -> dict[str, np.ndarray]:
    """The values of observeds by flattened name, at the initial state unless
    ``y`` is given. Raises the first check that fails."""
    import jax

    from earthsci_ast.jax_compiler.emit import emit
    from earthsci_ast.jax_compiler.faults import first_fault

    if not names:
        return {}
    program = program_of(build, names)
    state = np.asarray(build.y0 if y is None else y, dtype=float)
    output = jax.jit(emit(program))(state, build._p, np.float64(0.0), build.forcing.buffers)
    fault = first_fault(program, output.checks)
    if fault is not None:
        raise fault
    return {name: np.asarray(output.value[name]) for name in names}


def observed(source: dict, name: str, y: Any = None) -> np.ndarray:
    """The value of the observed ``M.<name>``."""
    return observed_at(build_of(source), [f"M.{name}"], y)[f"M.{name}"]


def assert_field(found: Any, expected: Any, tolerance: float) -> None:
    """Agreement to ``tolerance`` of the largest magnitude in the field."""
    found, expected = np.asarray(found), np.asarray(expected)
    assert found.shape == expected.shape
    scale = np.max(np.abs(expected), initial=0.0)
    np.testing.assert_allclose(found, expected, rtol=0.0, atol=tolerance * scale)


def fixtures_of(tier: str) -> dict[str, dict]:
    manifest = json.loads((CONFORMANCE_DIR / tier / "manifest.json").read_text())
    return {fixture["id"]: fixture for fixture in manifest["fixtures"]}


def fixture_path(tier: str, fixture: Mapping[str, Any]) -> str:
    beside = CONFORMANCE_DIR / tier / fixture["path"]
    return str(beside if beside.exists() else FIXTURES_ROOT / fixture["path"])


def assert_fixture_agrees(path: str, tolerance: float) -> None:
    """Every observed and the derivative of a document, at its initial state,
    against the interpreter, which shares no code with array programs."""
    loaded = load_path(path)
    found = esm_problem(loaded, (0.0, 1.0), compiler="jax").build
    reference = esm_problem(loaded, (0.0, 1.0), compiler="interpreter")
    y0 = found.y0
    names = [name for name, _ in found.ordered_observed if name not in found.static_skip_reasons]
    values = observed_at(found, names)
    compared = 0
    for name in names:
        expected = observed_at_state(reference.build, reference.flat, name, 0.0, y0)
        if expected is not None:
            assert_field(values[name], expected, tolerance)
            compared += 1
    if y0.size:
        assert_field(found.rhs_function(0.0, y0), reference.build.rhs_function(0.0, y0), tolerance)
        compared += 1
    assert compared
