"""The elements that a right-hand side reads, against what its value depends on."""

from __future__ import annotations

import json

import numpy as np
import pytest
from array_program_helpers import document, faq, index, op, problem
from element_read_helpers import assert_reads_cover, listed, of_output
from test_array_program_reductions import CASES as REDUCTIONS
from test_array_program_reductions import RUNNING, XX, XY, X, u

import earthsci_ast as esa

pytestmark = pytest.mark.usefixtures("jax")

SIZE = 7


def _program(rhs: object, observeds: dict | None = None, *, size: int = SIZE, **fields: object):
    """The right-hand side whose derivative of ``u`` is ``rhs``, with an array
    parameter ``c`` along ``x``."""
    given = document(observeds, rhs=rhs, size=size, **fields)
    given["models"]["M"]["variables"]["c"] = {
        "type": "parameter",
        "shape": ["x"],
        "default": [0.5 + 0.1 * i for i in range(size)],
    }
    return esa.rhs_program(problem(given))


def _map(body: object) -> dict:
    return faq(body, ["i"], X)


def _next(name: str, distance: int) -> dict:
    return index(name, op("+", "i", distance))


#: Which cells each cell is next to, with one that has the same neighbour twice.
TABLE = {"nbr": ([[3, 7], [1, 5], [7, 7], [2, 6], [1, 4], [3, 4], [2, 5]], ["x", "two"])}
TWO = {"two": {"kind": "interval", "size": 2}}
OVER_TABLE = faq(u(index("nbr", "i", "k")), [], {"k": "two"}, reduce="+")

#: The derivative of ``u``, the observeds it reads, and other parts of the document.
DOCUMENTS = {
    "stencil": (_map(op("-", op("+", _next("u", -1), _next("u", 1)), u("i"))), {}, {}),
    "stencil of a stencil": (
        _map(op("-", _next("flux", 1), index("flux", "i"))),
        {"flux": _map(op("-", _next("u", 1), _next("u", -1)))},
        {"shapes": {"flux": ["x"]}},
    ),
    "clamped stencil": (_map(u(op("min", op("+", "i", 2), SIZE))), {}, {}),
    "parameter in the other order": (
        _map(op("*", u("i"), index("c", op("-", SIZE + 1, "i")))),
        {},
        {},
    ),
    "stencil in two dimensions": (
        _map(op("+", index("w", op("-", "i", 1), 2), index("w", "i", 3))),
        {},
        {},
    ),
    "table of neighbours": (_map(OVER_TABLE), {}, {"arrays": TABLE, "sets": TWO}),
    "gather at a parameter": (
        _map(op("+", u(op("floor", op("*", 5, index("c", "i")))), "s")),
        {},
        {},
    ),
    "gather at a state": (_map(u(op("floor", index("w", "i", 1)))), {}, {}),
    "regions": (
        {
            "op": "makearray",
            "args": [],
            "regions": [[[1, SIZE]], [[3, 5]]],
            "values": [_map(u("i")), faq(_next("u", 1), ["i"], {"i": [3, 5]})],
        },
        {},
        {},
    ),
    "recurrence": (
        _map(op("*", index("run", "i"), index("w", "i", 1))),
        {
            "run": _map(
                op(
                    "ifelse",
                    op("<=", "i", 1),
                    u("i"),
                    op("+", op("*", 0.5, index("run", op("-", "i", 1))), u("i")),
                )
            )
        },
        {"shapes": {"run": ["x"]}},
    ),
}


@pytest.mark.parametrize("name", DOCUMENTS)
def test_reads_are_what_the_value_depends_on(name):
    rhs, observeds, fields = DOCUMENTS[name]
    assert_reads_cover(_program(rhs, observeds, **fields), exact_elements_matter=True)


@pytest.mark.parametrize("name", [*REDUCTIONS, *RUNNING])
def test_reads_of_a_reduction_are_what_it_depends_on(name):
    if name in REDUCTIONS:
        shape, body = REDUCTIONS[name]
    else:
        shape, body = ["x"], faq(u("j"), ["i"], XX, filter=RUNNING[name])
    if shape == ["x"]:
        value = index("o", "i")
    elif shape:
        value = index("o", op("min", "i", 3))
    else:
        value = "o"
    program = _program(_map(op("+", value, u("i"))), {"o": body}, size=4, shapes={"o": shape})
    assert_reads_cover(program, exact_elements_matter=True)


# --------------------------------------------------------------------------- #
# The report itself
# --------------------------------------------------------------------------- #


def _read(program, variable: str, output: str = "M.u") -> esa.ElementRead:
    (found,) = (
        read
        for read in esa.element_reads(program).reads
        if (read.output, read.variable) == (output, variable)
    )
    return found


def test_a_stencil_is_reported_as_runs():
    rhs, *_ = DOCUMENTS["stencil"]
    found = _read(_program(rhs), "M.u")
    assert (found.kind, found.cells, found.exact) == ("state", (((1, SIZE),),), True)
    (axis,) = found.axes
    assert (axis.kind, axis.axis) == ("runs", 0)
    assert {(run.low, run.high, run.kind, run.at) for run in axis.runs} == {
        (1, SIZE - 1, "offset", 1),
        (1, SIZE, "offset", 0),
        (2, SIZE, "offset", -1),
    }


def test_a_reduction_reads_fixed_ranges_and_an_unknown_subscript_every_element():
    program = _program(_map(op("*", index("w", "i", 2), faq(u("j"), [], {"j": [2, 4]}))))
    row, column = _read(program, "M.w").axes
    assert row.kind == "runs"
    assert (column.kind, column.ranges) == ("fixed", ((2, 2),))
    found = _read(program, "M.u")
    assert (found.axes[0].ranges, found.exact) == (((2, 4),), True)
    rhs, *_ = DOCUMENTS["gather at a state"]
    program = _program(rhs)
    found = _read(program, "M.u")
    assert (found.axes[0].kind, found.exact) == ("every", False)
    assert _read(program, "M.w").exact


def test_a_parameter_read_outside_its_extents_is_read_everywhere():
    """What such a read gives is for the parameter to say, and a state gives zero."""
    program = _program(_map(op("*", _next("u", -1), _next("c", -1))))
    assert _read(program, "M.c").axes[0].kind == "every"
    assert not _read(program, "M.c").exact
    (run,) = _read(program, "M.u").axes[0].runs
    assert (run.low, run.high, run.at) == (2, SIZE, -1)


def test_a_filter_is_not_exact():
    body = faq(u("j"), [], {"j": "x"}, filter=op("<", u("j"), index("c", "i")))
    program = _program(_map(body))
    assert not _read(program, "M.u").exact


def test_a_parameter_that_shapes_the_program_is_read_everywhere():
    """The terms of a join are found when the program is built."""
    rhs = faq(
        op("*", u("j"), 1.0),
        ["i"],
        XX,
        reduce="+",
        filter=op("==", op("floor", op("*", 2, index("c", "j"))), op("floor", "i")),
    )
    program = _program(rhs)
    reads = esa.element_reads(program)
    found = listed(of_output(reads, "M.u"), ["x"], [1])
    assert found["M.c"].at is None
    assert not found["M.c"].exact


def test_the_work_and_the_report_follow_the_lengths_of_the_axes():
    rhs, *_ = DOCUMENTS["clamped stencil"]
    small, large = (esa.element_reads(_program(rhs, size=size)) for size in (SIZE, 10 * SIZE))
    assert large.evaluations <= 10 * small.evaluations
    count = [sum(len(axis.runs) for read in r.reads for axis in read.axes) for r in (small, large)]
    assert count[0] == count[1]


# --------------------------------------------------------------------------- #
# Lists of cells
# --------------------------------------------------------------------------- #


def _positions(elements: esa.CellElements, size: int) -> set[int]:
    return set(range(size)) if elements.at is None else {int(at) for at in elements.at}


@pytest.fixture
def two_axes(jax):
    """Reads of ``w[x, y]`` and ``u[x]`` by an output over both axes and by others."""
    given = document(size=SIZE)
    for equation in given["models"]["M"]["equations"]:
        if equation["lhs"]["args"] == ["w"]:
            diagonal = index("w", op("+", "j", 1), "j")
            equation["rhs"] = faq(
                op("+", op("*", index("w", op("-", "i", 1), "j"), diagonal), u("i")), ["i", "j"], XY
            )
    return esa.element_reads(esa.rhs_program(problem(json.loads(json.dumps(given)))))


@pytest.mark.parametrize("sets", [["x", "y"], ["y", "x"], ["x"], ["y"], []])
def test_a_list_of_cells_reads_what_its_cells_read(two_axes, sets):
    extents = {"x": SIZE, "y": two_axes.shapes["M.w"][1]}
    rng = np.random.default_rng(5)
    cells = np.array([rng.integers(1, extents[s] + 1, 3) for s in sets], dtype=int)
    cells = cells.reshape(len(sets), 3)
    found = esa.reads_at_cells(two_axes, sets, cells)
    expected: dict[str, set[int]] = {}
    for cell in cells.T:
        fixed = dict(zip(sets, cell))
        # Every output cell that lies on this one, one at a time.
        for x in [fixed["x"]] if "x" in fixed else range(1, extents["x"] + 1):
            for y in [fixed["y"]] if "y" in fixed else range(1, extents["y"] + 1):
                for name, elements in listed(two_axes, ["x", "y"], [x, y]).items():
                    size = int(np.prod(two_axes.shapes[name]))
                    expected.setdefault(name, set()).update(_positions(elements, size))
    sizes = {name: int(np.prod(two_axes.shapes[name])) for name in found}
    assert {name: _positions(found[name], sizes[name]) for name in found} == expected


def test_two_axes_that_follow_one_index_stay_together(two_axes):
    """``w[j + 1, j]`` at an ``x`` alone is the diagonal and not a box."""
    own = of_output(two_axes, "M.w")
    found = listed(own, ["x"], [1])["M.w"]
    # The row above the first is outside the domain, and the diagonal is left.
    rows, columns = np.unravel_index(found.at, two_axes.shapes["M.w"], order="F")
    np.testing.assert_array_equal(rows, columns + 1)


def test_no_cells_read_nothing_and_a_list_of_another_shape_is_refused(two_axes):
    assert esa.reads_at_cells(two_axes, ["x"], np.zeros((1, 0), dtype=int)) == {}
    with pytest.raises(esa.SimulationError, match="one row for each"):
        esa.reads_at_cells(two_axes, ["x", "y"], [[1]])


@pytest.mark.parametrize("size", [512, 4096])
def test_fragmented_cell_ranges(size) -> None:
    import tracemalloc

    from earthsci_ast.jax_compiler.element_reads import AxisRead, ElementRead, ReadRun, _elements

    ranges = tuple((i, i) for i in range(1, size, 2))
    axis = AxisRead("runs", 0, (ReadRun(1, size, "offset", 0),))
    read = ElementRead("v", (ranges,), "u", "state", (axis,), True)
    cells = np.arange(1, size + 1)
    tracemalloc.start()
    try:
        found = _elements(read, (size,), {0: cells}, size)
        _, peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    np.testing.assert_array_equal(found, cells[::2] - 1)
    assert peak < 1024 * size
