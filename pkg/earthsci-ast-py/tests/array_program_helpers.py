"""Documents for the array-program tests, and their values under a compiler."""

from __future__ import annotations

import json
import sys
from collections.abc import Mapping

import numpy as np
from conftest import REPO_ROOT

from earthsci_ast import esm_problem, load_string
from earthsci_ast.array_program import ArrayProgram
from earthsci_ast.array_program.nodes import Block
from earthsci_ast.simulation_array import observed_at_state

sys.path.insert(0, str(REPO_ROOT / "scripts"))
from conformance_lib import TOLERANCE_CLASSES  # noqa: E402

# The classes of CONFORMANCE_SPEC §5.38.2, relative to the largest magnitude of the
# field that is compared. A sum, a product or a quotient differs by the rounding of a
# few operations at most, a function by the accuracy of the library it comes from,
# and a fold by the rounding of every one of its terms.
ALGEBRAIC = TOLERANCE_CLASSES["algebraic"]["rtol"]
TRANSCENDENTAL = TOLERANCE_CLASSES["transcendental"]["rtol"]
REDUCTION = TOLERANCE_CLASSES["reduction"]["rtol"]
BINARY32 = TOLERANCE_CLASSES["float32"]["rtol"]


def op(name: str, *args: object, **fields: object) -> dict:
    return {"op": name, "args": list(args), **fields}


def index(array: object, *subscripts: object) -> dict:
    return op("index", array, *subscripts)


def faq(body: object, outputs: list, ranges: dict, **fields: object) -> dict:
    """A ``faq`` whose ranges are bounds, or the name of an index set."""
    given = {s: {"from": r} if isinstance(r, str) else r for s, r in ranges.items()}
    return op("faq", output_idx=outputs, ranges=given, expr=body, **fields)


def document(
    observeds: Mapping[str, object] | None = None,
    *,
    rhs: object = None,
    size: int = 4,
    shapes: Mapping[str, list[str]] | None = None,
    sets: Mapping[str, object] | None = None,
    arrays: Mapping[str, tuple[object, list[str]]] | None = None,
) -> dict:
    """States ``u[x]``, ``w[x, y]`` and ``s``, a parameter ``k``, the ``observeds``
    and constant ``arrays``. The derivative of ``u`` is ``rhs``."""
    shapes = shapes or {}
    variables: dict[str, dict] = {
        "u": {"type": "unknown", "shape": ["x"], "default": 1.0},
        "w": {"type": "unknown", "shape": ["x", "y"], "default": 2.0},
        "s": {"type": "unknown", "default": 0.5},
        "k": {"type": "parameter", "default": -0.3},
    }
    equations = [
        {"lhs": op("D", name, wrt="t"), "rhs": value}
        for name, value in (("u", rhs or op("neg", "u")), ("w", op("neg", "w")), ("s", 1.0))
    ]
    held = {
        name: ({"op": "const", "args": [], "value": value}, shape)
        for name, (value, shape) in (arrays or {}).items()
    }
    for name, value in (observeds or {}).items():
        held[name] = (value, shapes.get(name, []))
    for name, (value, shape) in held.items():
        variables[name] = {"type": "unknown", **({"shape": shape} if shape else {})}
        equations.append({"lhs": name, "rhs": value})
    return {
        "esm": "2.6.0",
        "metadata": {"name": "Arrays"},
        "index_sets": {
            "x": {"kind": "interval", "size": size},
            "y": {"kind": "interval", "size": 3},
            **(sets or {}),
        },
        "models": {"M": {"variables": variables, "equations": equations}},
    }


def problem(given: dict, compiler: str = "jax"):
    return esm_problem(load_string(json.dumps(given)), (0.0, 1.0), compiler=compiler)


def state(given: dict, seed: int = 7) -> np.ndarray:
    size = given["index_sets"]["x"]["size"]
    return np.random.default_rng(seed).uniform(0.1, 2.0, 4 * size + 1)


def observed(built, name: str, y: np.ndarray | None = None, t: float = 0.5) -> np.ndarray:
    """The observed ``name`` of a Problem built with either compiler."""
    build, name = built.build, f"M.{name}"
    y = build.y0 if y is None else y
    if built.compiler == "jax":
        return build.observed_values([name], t, y)[name]
    return np.asarray(observed_at_state(build, built.flat, name, t, y), dtype=float)


def assert_field(found: object, expected: object, tolerance: float, label: str = "") -> None:
    """Equal shapes, equal non-finite entries, and finite entries that differ by at
    most ``tolerance`` times the largest finite magnitude of ``expected``."""
    a, b = np.asarray(found, dtype=float), np.asarray(expected, dtype=float)
    assert a.shape == b.shape, label
    finite = np.isfinite(b)
    np.testing.assert_array_equal(a[~finite], b[~finite], err_msg=label)
    scale = np.max(np.abs(b[finite]), initial=0.0)
    np.testing.assert_allclose(
        a[finite], b[finite], rtol=0.0, atol=tolerance * scale, err_msg=label
    )


def assert_agrees_with_native(given: dict, names: list[str], tolerance: float) -> None:
    """Every named observed, at a state of random values."""
    built = {compiler: problem(given, compiler) for compiler in ("jax", "native")}
    y = state(given)
    for name in names:
        found, expected = (observed(built[c], name, y) for c in ("jax", "native"))
        assert_field(found, expected, tolerance, name)


def node_count(program: ArrayProgram) -> int:
    """The nodes of every block, those of loop bodies and functions among them."""
    return sum(_count(block) for block in (program.body, *program.functions))


def _count(block: Block) -> int:
    inner = (getattr(node, "body", None) for node in block.nodes)
    return len(block.nodes) + sum(_count(body) for body in inner if isinstance(body, Block))
