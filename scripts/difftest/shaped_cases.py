"""Small, closed shaped ESM documents for differential testing."""

import math
import sys
from itertools import product

from hypothesis import strategies as st

KINDS = ("faq", "gather", "transpose", "reshape", "concat", "broadcast", "makearray")
INDEXED_TRANSFORMS = {"reshape", "concat"}
NUMBERS = st.integers(-8, 8)
EXTENTS = st.integers(1, 4)
# JSON has no NaN, infinity or negative zero, and the canonical number rule
# reads an integral float as an integer. An array holding one of these is the
# `broadcast` quotient of a numerator array and a denominator array.
QUOTIENTS = {"NaN": (0, 0), "+infinity": (1, 0), "-infinity": (-1, 0), "-0": (0, -1)}
FINITE_EDGES = (5e-324, -5e-324, 2.0**-1022, -(2.0**-1022), sys.float_info.max)
CELLS = st.one_of(
    NUMBERS,
    NUMBERS,
    st.sampled_from(FINITE_EDGES),
    st.sampled_from(sorted(QUOTIENTS)),
)
JSON_CELLS = st.one_of(NUMBERS, st.sampled_from(FINITE_EDGES))
REDUCTIONS = ("+", "*", "min", "max")
FILTERS = (">", "<=", "!=")
BROADCASTS = ("+", "-", "*", "min", "max")


def node(op, *args, **fields):
    return {"op": op, "args": list(args), **fields}


def document(model, test_id, kind, axes, definitions, result, output_axes):
    cells = list(product(*(range(1, axes[axis] + 1) for axis in output_axes)))
    if kind in INDEXED_TRANSFORMS:
        assertions = []
        for number, cell in enumerate(cells, 1):
            name = f"cell_{number}"
            definitions[name] = ([], node("index", result, *cell))
            assertions.append({"variable": name, "time": 0, "expected": 0})
    else:
        definitions["result"] = (output_axes, result)
        assertions = [
            {
                "variable": "result",
                "time": 0,
                "expected": 0,
                "coords": dict(zip(output_axes, cell, strict=True)),
            }
            for cell in cells
        ]
    variables = {
        name: {"type": "unknown", "units": "1", "description": name}
        | ({"shape": shape} if shape else {})
        for name, (shape, _) in definitions.items()
    }
    return {
        "esm": "2.4.0",
        "metadata": {
            "name": "ShapedProbe",
            "description": f"Generated {kind} differential fixture",
        },
        "index_sets": {axis: {"kind": "interval", "size": size} for axis, size in axes.items()},
        "models": {
            model: {
                "variables": variables,
                "equations": [{"lhs": name, "rhs": rhs} for name, (_, rhs) in definitions.items()],
                "tests": [
                    {
                        "id": test_id,
                        "time_span": {"start": 0, "end": 1},
                        "assertions": assertions,
                    }
                ],
            }
        },
    }


def define_array(definitions, name, shape, cells):
    """Define `name` as an array whose cells are `cells`, a nested list."""

    def split(cell, part):
        if isinstance(cell, list):
            return [split(item, part) for item in cell]
        if isinstance(cell, str):
            return QUOTIENTS[cell][part]
        return cell if part == 0 else 1

    if not any(isinstance(cell, str) for cell in flatten(cells)):
        definitions[name] = (shape, node("const", value=cells))
        return
    parts = (f"{name}_numerator", f"{name}_denominator")
    for part, part_name in enumerate(parts):
        definitions[part_name] = (shape, node("const", value=split(cells, part)))
    definitions[name] = (shape, node("broadcast", *parts, fn="/"))


def flatten(cells):
    for cell in cells:
        if isinstance(cell, list):
            yield from flatten(cell)
        else:
            yield cell


def input_values(fixture):
    """The value of every array cell a document defines, for edge coverage."""
    equations = next(iter(fixture["models"].values()))["equations"]
    arrays = {
        equation["lhs"]: list(flatten(equation["rhs"]["value"]))
        for equation in equations
        if isinstance(equation["rhs"], dict)
        and equation["rhs"].get("op") == "const"
        and isinstance(equation["rhs"]["value"], list)
    }
    for name, cells in arrays.items():
        if name.endswith("_denominator"):
            continue
        if not name.endswith("_numerator"):
            yield from map(float, cells)
            continue
        for top, bottom in zip(cells, arrays[name.replace("_numerator", "_denominator")]):
            if bottom:
                yield top / bottom
            else:
                yield math.copysign(math.inf, top) if top else math.nan


@st.composite
def fixture(draw, model, test_id, kind):
    extents = st.integers(2, 4) if kind in INDEXED_TRANSFORMS else EXTENTS
    rows = draw(extents)
    columns = draw(extents)
    axes = {"rows": rows, "columns": columns}
    definitions = {}

    def values(count, cells=NUMBERS):
        return draw(st.lists(cells, min_size=count, max_size=count))

    if kind in {"faq", "transpose"}:
        # Julia refuses a bare transpose of a one-cell array defined
        # element-wise ("the result is rank 0 but got 2 subscripts").
        cells = JSON_CELLS if kind == "transpose" and rows == columns == 1 else CELLS
        matrix = [values(columns, cells) for _ in range(rows)]
        define_array(definitions, "source", ["rows", "columns"], matrix)
    if kind in {"concat", "broadcast"}:
        define_array(definitions, "source", ["rows"], values(rows, CELLS))
    if kind == "gather":
        # Julia refuses a computed subscript into an elementwise-defined array
        # ("index reached _compile unresolved"), so the gathered array holds
        # only the edge values a `const` can spell.
        define_array(definitions, "source", ["rows"], values(rows, JSON_CELLS))

    if kind == "faq":
        output_axes = ["rows"]
        term = node("index", "source", "i", "j")
        rhs = node(
            "faq",
            output_idx=["i"],
            ranges={"i": {"from": "rows"}, "j": {"from": "columns"}},
            expr=term,
            filter=node(draw(st.sampled_from(FILTERS)), term, draw(NUMBERS)),
            reduce=draw(st.sampled_from(REDUCTIONS)),
        )
    elif kind == "gather":
        output_axes = ["columns"]
        indices = draw(st.lists(st.integers(1, rows), min_size=columns, max_size=columns))
        definitions["indices"] = (["columns"], node("const", value=indices))
        rhs = node(
            "faq",
            output_idx=["i"],
            ranges={"i": {"from": "columns"}},
            expr=node("index", "source", node("index", "indices", "i")),
        )
    elif kind == "transpose":
        output_axes = ["columns", "rows"]
        rhs = node("transpose", "source")
    elif kind == "reshape":
        output_axes = ["rows", "columns"]
        axes["elements"] = rows * columns
        define_array(definitions, "source", ["elements"], values(rows * columns, CELLS))
        rhs = node("reshape", "source", shape=[rows, columns])
    elif kind == "concat":
        output_axes = ["combined"]
        axes["combined"] = rows + columns
        define_array(definitions, "tail", ["columns"], values(columns, CELLS))
        rhs = node("concat", "source", "tail", axis=0)
    elif kind == "broadcast":
        output_axes = ["rows"]
        rhs = node("broadcast", "source", draw(NUMBERS), fn=draw(st.sampled_from(BROADCASTS)))
    else:
        output_axes = ["rows"]
        cut = draw(st.integers(1, rows))
        rhs = node(
            "makearray",
            regions=[[[1, rows]], [[cut, rows]]],
            values=values(2, JSON_CELLS),
        )

    return document(model, test_id, kind, axes, definitions, rhs, output_axes)
