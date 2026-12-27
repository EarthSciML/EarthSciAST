"""Shaped parameters that are inputs of the programs of ``compiler="jax"``
(API_SPEC §5.8, "Run-time array parameters")."""

from __future__ import annotations

from typing import Any

import numpy as np
import pytest

import earthsci_ast as esa
from earthsci_ast.errors import SimulationError
from array_program_helpers import faq, index
from public_program_helpers import assert_same_fields
from tile_helpers import reassembled

pytestmark = pytest.mark.usefixtures("jax")

#: The rules are sums, products and quotients of a few terms.
ALGEBRAIC = 1e-13

N = 6
RATE = [0.5, 1.0, 1.5, 2.0, 2.5, 3.0]
OTHER = [3.0, 0.25, 0.75, 1.25, 4.0, 0.125]


def _op(op: str, *args: Any, **fields: Any) -> dict[str, Any]:
    return {"op": op, "args": list(args), **fields}


def _d(name: str) -> dict[str, Any]:
    return _op("D", name, wrt="t")


def _document(
    parameters: dict[str, Any] | None = None,
    unknowns: dict[str, Any] | None = None,
    equations: list[Any] | None = None,
    index_sets: dict[str, Any] | None = None,
    **fields: Any,
) -> dict[str, Any]:
    """A decay with a rate and an area at each cell. ``weight`` is an observed that
    no run changes when the parameters are part of the program."""
    shaped = {"type": "parameter", "shape": ["x"]}
    variables = {
        "rate": {**shaped, "default": RATE},
        "area": {**shaped, "default": 2.0},
        "factor": {"type": "parameter", "default": 0.5},
        "u": {"type": "unknown", "shape": ["x"], "default": 1.0},
        "weight": {"type": "unknown", "shape": ["x"]},
        **(parameters or {}),
        **(unknowns or {}),
    }
    rules = [
        ("weight", _op("/", "rate", "area")),
        (_d("u"), _op("*", _op("-", "factor"), "weight", "u")),
        *(equations or []),
    ]
    return {
        "esm": "2.6.0",
        "metadata": {"name": "ArrayParameters"},
        "index_sets": {"x": {"kind": "interval", "size": N}, **(index_sets or {})},
        "models": {
            "M": {"variables": variables, "equations": [{"lhs": a, "rhs": b} for a, b in rules]}
        },
        **fields,
    }


def _problem(document: Any = None, wanted: Any = True, **options: Any) -> Any:
    return esa.esm_problem(
        _document() if document is None else document,
        (0.0, 1.0),
        compiler="jax",
        runtime_array_parameters=wanted,
        **options,
    )


def _baked(document: Any = None, **options: Any) -> Any:
    return _problem(document, False, **options)


def _derivative(problem: Any, u: Any = None) -> np.ndarray:
    build = problem.build
    return build.rhs_function(0.0, build.y0 if u is None else u)


def _call(program: Any, u: Any, forcing: Any = None) -> np.ndarray:
    held = program.source.default_forcing if forcing is None else forcing
    return program(u, [], esa.parameter_vector(program), 0.0, held)


STATE = np.linspace(0.5, 1.5, N)


# --------------------------------------------------------------------------- #
# The option
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    ("wanted", "slots"),
    [
        (True, ["M.area", "M.rate"]),
        (False, []),
        (["M.rate"], ["M.rate"]),
        ({"M.area", "M.rate"}, ["M.area", "M.rate"]),
        ([], []),
    ],
)
def test_what_the_option_makes_an_input(wanted: Any, slots: list[str]) -> None:
    program = esa.rhs_program(_problem(wanted=wanted))
    assert [(s.name, s.kind, s.shape) for s in program.forcing_slots] == [
        (name, "array_parameter", (N,)) for name in slots
    ]
    held = dict(zip(slots, program.source.default_forcing.buffers))
    values = {"M.rate": RATE, "M.area": [2.0] * N}
    assert {name: buffer.tolist() for name, buffer in held.items()} == {
        name: values[name] for name in slots
    }
    whole = _call(esa.rhs_program(_baked()), STATE)
    assert_same_fields(program, _call(program, STATE), whole, ALGEBRAIC)


@pytest.mark.parametrize("name", ["M.factor", "M.u", "rate", "M.nothing"])
def test_a_name_that_is_no_such_parameter_is_refused(name: str) -> None:
    with pytest.raises(SimulationError, match=f"names '{name}'"):
        _problem(wanted=["M.rate", name])


def test_one_string_is_not_a_collection_of_names() -> None:
    with pytest.raises(TypeError, match="collection of names"):
        _problem(wanted="M.rate")


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_another_compiler_does_not_provide_it(compiler: str) -> None:
    with pytest.raises(esa.CompilerUnavailableError, match="runtime_array_parameters"):
        esa.esm_problem(
            _document(), (0.0, 1.0), compiler=compiler, runtime_array_parameters=["M.rate"]
        )


# --------------------------------------------------------------------------- #
# Another value
# --------------------------------------------------------------------------- #


def test_a_remade_problem_compiles_nothing(compilations: list[float]) -> None:
    problem = _problem()
    esa.solve(problem)
    wanted = {rate: _baked(p={"M.rate": list(rate)}) for rate in (tuple(OTHER), tuple(RATE))}
    solutions = {rate: esa.solve(other) for rate, other in wanted.items()}
    compilations.clear()
    # Each is made from the one before it, so that no value is kept too long.
    for rate in (tuple(OTHER), tuple(RATE), tuple(OTHER)):
        problem = esa.remake(problem, p={"M.rate": np.array(rate)})
        found = esa.solve(problem)
        # The same arithmetic and the same steps, so only a few roundings differ.
        np.testing.assert_allclose(found["M.u"], solutions[rate]["M.u"], rtol=1e-12)
        np.testing.assert_allclose(found["M.weight"], solutions[rate]["M.weight"], rtol=ALGEBRAIC)
    assert compilations == []


def test_with_parameters_compiles_nothing(compilations: list[float]) -> None:
    build = _problem().build
    wanted = _baked(p={"M.rate": OTHER, "M.factor": 2.0}).build.rhs_function(0.0, STATE)
    build.rhs_function(0.0, STATE)
    compilations.clear()
    other = build.with_parameters({"M.rate": np.array(OTHER), "M.factor": 2.0})
    np.testing.assert_allclose(other.rhs_function(0.0, STATE), wanted, rtol=ALGEBRAIC)
    again = other.with_parameters({"M.factor": 0.5})
    np.testing.assert_allclose(again.rhs_function(0.0, STATE), wanted / 4, rtol=ALGEBRAIC)
    assert compilations == []


def test_a_new_value_replaces_an_array_given_at_construction() -> None:
    problem = _problem(const_arrays={"M.rate": np.array(OTHER)})
    np.testing.assert_allclose(_derivative(problem), _derivative(_baked(p={"M.rate": OTHER})))
    remade = esa.remake(problem, p={"M.rate": RATE})
    np.testing.assert_allclose(_derivative(remade), _derivative(_baked()), rtol=ALGEBRAIC)
    # Another parameter leaves the array of the construction as it is.
    kept = esa.remake(problem, p={"M.factor": 0.5})
    np.testing.assert_allclose(_derivative(kept), _derivative(problem), rtol=ALGEBRAIC)


def test_the_starting_state_follows_a_new_value() -> None:
    document = _document(equations=[(_op("ic", "u"), _op("*", 2.0, "rate"))])
    problem = _problem(document)
    remade = esa.remake(problem, p={"M.rate": OTHER})
    np.testing.assert_allclose(remade.build.y0, 2 * np.array(OTHER), rtol=ALGEBRAIC)
    np.testing.assert_allclose(problem.build.y0, 2 * np.array(RATE), rtol=ALGEBRAIC)
    np.testing.assert_allclose(
        esa.initial_state(remade), esa.initial_state(_baked(document, p={"M.rate": OTHER}))
    )


def test_a_fragment_in_a_compiled_loop(jax: Any, compilations: list[float]) -> None:
    program = esa.rhs_program(_problem())
    fragment, p = program.fragment, esa.parameter_vector(program)
    traces = []

    @jax.jit
    def euler(u: Any, forcing: Any) -> Any:
        traces.append(1)
        step = lambda _, v: v + 0.01 * fragment(v, np.zeros(0), p, 0.0, forcing).value  # noqa: E731
        return jax.lax.fori_loop(0, 10, step, u)

    def by_hand(rate: list[float]) -> np.ndarray:
        u, twin = STATE, esa.rhs_program(_baked(p={"M.rate": rate}))
        for _ in range(10):
            u = u + 0.01 * _call(twin, u)
        return u

    default = program.source.default_forcing
    other = esa.replace_forcing(default, 1, OTHER)
    wanted = by_hand(RATE), by_hand(OTHER)
    euler(STATE, default.buffers)
    compilations.clear()
    np.testing.assert_allclose(euler(STATE, default.buffers), wanted[0], rtol=1e-12)
    np.testing.assert_allclose(euler(STATE, other.buffers), wanted[1], rtol=1e-12)
    assert (len(traces), compilations) == (1, [])


def test_an_array_that_is_not_an_input_is_refused_by_name() -> None:
    problem = _problem(wanted=["M.area"])
    with pytest.raises(SimulationError, match=r"'M\.rate' shaped the compiled program"):
        esa.remake(problem, p={"M.rate": OTHER})
    with pytest.raises(SimulationError, match=r"'M\.rate' is not a scalar parameter"):
        problem.build.with_parameters({"M.rate": OTHER})
    # The value it has already is no change.
    esa.remake(problem, p={"M.rate": RATE, "M.area": 4.0})


def test_an_array_of_another_shape_is_refused() -> None:
    with pytest.raises(SimulationError, match=r"M\.rate"):
        esa.remake(_problem(), p={"M.rate": [1.0, 2.0]})


# --------------------------------------------------------------------------- #
# Values that shape the program all the same
# --------------------------------------------------------------------------- #


def _joined() -> dict[str, Any]:
    """The total of ``u`` over the cells of each group, by a join on two arrays."""
    key = {"type": "parameter", "shape": ["x"], "default": [1, 2, 1, 2, 1, 2]}
    group = {"type": "parameter", "shape": ["g"], "default": [1, 2]}
    total = _op(
        "faq",
        output_idx=["k"],
        expr=_op("*", _op("index", "u", "i"), _op("index", "rate", "i")),
        ranges={"k": {"from": "g"}, "i": {"from": "x"}},
        join=[{"on": [["key", "group"]]}],
    )
    return _document(
        parameters={"key": key, "group": group},
        unknowns={"total": {"type": "unknown", "shape": ["g"]}},
        equations=[("total", total)],
        index_sets={"g": {"kind": "interval", "size": 2}},
    )


def test_a_join_key_stays_part_of_the_program() -> None:
    problem = _problem(_joined())
    program = esa.rhs_program(problem)
    names = [slot.name for slot in program.forcing_slots]
    assert names == ["M.area", "M.group", "M.key", "M.rate"]
    with pytest.raises(SimulationError, match=r"'M\.key' shaped the compiled program"):
        esa.remake(problem, p={"M.key": [2, 1, 1, 2, 1, 2]})
    remade = esa.remake(problem, p={"M.rate": OTHER})
    twin = _baked(_joined(), p={"M.rate": OTHER})
    np.testing.assert_allclose(esa.solve(remade)["M.total"], esa.solve(twin)["M.total"], rtol=1e-12)


def _with_join_in_the_derivative() -> dict[str, Any]:
    document = _joined()
    document["models"]["M"]["variables"]["v"] = {"type": "unknown", "shape": ["g"], "default": 1.0}
    document["models"]["M"]["equations"].append({"lhs": _d("v"), "rhs": "total"})
    return document


def test_a_forcing_set_cannot_change_a_join_key() -> None:
    program = esa.rhs_program(_problem(_with_join_in_the_derivative()))
    assert program.baked_forcing == {"M.group", "M.key"}
    names = [slot.name for slot in program.forcing_slots]
    changed = esa.replace_forcing(
        program.source.default_forcing, names.index("M.key"), [2, 1, 1, 2, 1, 2]
    )
    with pytest.raises(SimulationError, match=r"the data of 'M\.key' shaped"):
        _call(program, np.ones(program.n_states), changed)
    part = esa.select(program, terms=[esa.TermOrigin(component="M")])
    assert part.baked_forcing == program.baked_forcing


def _binned_problem():
    """One member per distinct bin of f."""
    bins = _op("floor", _op("/", index("f", "i"), "width"))
    distinct = faq(bins, [], {"i": "x"}, distinct=True, key=bins, id="mem")
    shaped = {"type": "parameter", "shape": ["x"], "default": [1, 2, 2, 4, 4, 4]}
    unknowns = {"mem": {"type": "unknown", "shape": ["ms"]}, "count": {"type": "unknown"}}
    count = faq(1.0, [], {"m": "ms"})
    document = _document(
        parameters={
            "f": shaped,
            "width": {"type": "parameter", "default": 1.0},
            "k": {"type": "parameter", "default": 0.5, "element_type": "Float32"},
        },
        unknowns={
            **unknowns,
            "v": {"type": "unknown", "default": 0.0},
            "w": {"type": "unknown", "default": 0.0, "element_type": "Float32"},
        },
        equations=[("mem", distinct), ("count", count), (_d("v"), "count"), (_d("w"), "k")],
        index_sets={"ms": {"kind": "derived", "from_faq": "mem"}},
    )
    return _problem(document)


def test_an_array_that_decides_a_derived_set_is_refused_by_name() -> None:
    problem = _binned_problem()
    assert esa.rhs_program(problem).baked_forcing == {"M.f"}
    with pytest.raises(SimulationError, match=r"'M\.f', which decides the members of a derived"):
        esa.remake(problem, p={"M.f": [1, 2, 3, 4, 4, 4]})


def test_scalar_bin_width_is_baked() -> None:
    program = esa.rhs_program(_binned_problem())
    assert program.baked_parameters["M.width"] == 1.0
    with pytest.raises(SimulationError, match=r"M.width.*build a new Problem"):
        program.checked_arguments(
            esa.parameter_vector(program, {"M.width": 4.0}), program.source.default_forcing
        )


def test_unbaked_float32_rate_can_change() -> None:
    program = esa.rhs_program(_binned_problem())
    assert program.baked_parameters
    p = esa.parameter_vector(program, {"M.k": 0.1})
    assert p.dtype == np.float64
    program.checked_arguments(p, program.source.default_forcing)


# --------------------------------------------------------------------------- #
# Programs derived from the right-hand side
# --------------------------------------------------------------------------- #


def _pair(document: Any) -> tuple[Any, Any, Any]:
    """A program, a set with another rate, and the program that is built with it."""
    program = esa.rhs_program(_problem(document))
    slot = [s.name for s in program.forcing_slots].index("M.rate")
    forcing = esa.replace_forcing(program.source.default_forcing, slot, OTHER)
    return program, forcing, esa.rhs_program(_baked(document, p={"M.rate": OTHER}))


def test_a_selection_carries_the_inputs() -> None:
    program, forcing, twin = _pair(_with_join_in_the_derivative())
    part, wanted = (esa.select(p, terms=[esa.TermOrigin(component="M")]) for p in (program, twin))
    assert part.forcing_slots == program.forcing_slots
    u = np.linspace(0.5, 1.5, part.n_states)
    assert_same_fields(part, _call(part, u, forcing), _call(wanted, u), ALGEBRAIC)


def test_tiles_carry_the_inputs() -> None:
    program, forcing, twin = _pair(None)
    decomposition = esa.Decomposition({"x": None})
    tiles = [
        esa.restrict(program, decomposition, owned={"x": box}, storage={"x": box})
        for box in ((1, 2), (3, 6))
    ]
    fields = {"M.u": STATE}
    found = reassembled(program, tiles, fields, decomposition, forcing)
    assert_same_fields(program, found, _call(twin, STATE), ALGEBRAIC)


def test_lanes_and_cells_carry_the_inputs() -> None:
    program, forcing, twin = _pair(None)
    whole, p = _call(twin, STATE), esa.parameter_vector(program)
    cells = np.array([[2, 5, 6]])
    at = cells[0] - 1
    lanes = esa.lanes(program, "cells", ["x"], capacity=3)
    assert lanes.forcing_slots == program.forcing_slots
    found = lanes(STATE[at], [], p, 0.0, forcing, cells)
    np.testing.assert_allclose(found, whole[at], rtol=ALGEBRAIC)
    replaced = esa.cell_program(program, ["x"], capacity=2)(STATE, [], p, 0.0, forcing, cells)
    np.testing.assert_allclose(replaced[at], whole[at], rtol=ALGEBRAIC)


def test_kernels_carry_the_inputs() -> None:
    specs = [{"name": "w", "outputs": [{"observed": "M.weight"}]}]
    kernels = esa.compile_kernels(_problem(), specs)
    assert [slot.name for slot in kernels.forcing_slots] == ["M.area", "M.rate"]
    forcing = esa.replace_forcing(kernels.source.default_forcing, 1, OTHER)
    p = esa.parameter_vector(kernels)
    found = kernels["w"](STATE, [], p, 0.0, 0.1, forcing)
    np.testing.assert_allclose(found, np.array(OTHER) / 2, rtol=ALGEBRAIC)


def test_element_reads_are_those_of_the_baked_program() -> None:
    document = _with_join_in_the_derivative()
    live, baked = (
        esa.element_reads(esa.rhs_program(_problem(document, wanted))) for wanted in (True, False)
    )
    key = lambda read: (read.output, read.variable, repr(read))  # noqa: E731
    assert sorted(live.reads, key=key) == sorted(baked.reads, key=key)
    shaping = [read for read in live.reads if read.variable in ("M.key", "M.group")]
    assert shaping and all(not read.exact for read in shaping)
    assert {axis.kind for read in shaping for axis in read.axes} == {"every"}


# --------------------------------------------------------------------------- #
# With binary32
# --------------------------------------------------------------------------- #


def test_a_binary32_array_is_rounded_where_it_enters() -> None:
    document = _document(domain={"element_type": "Float32"})
    program = esa.rhs_program(_problem(document))
    assert {slot.element_type for slot in program.forcing_slots} == {"float32"}
    tenths = np.full(N, 0.1)
    slot = [s.name for s in program.forcing_slots].index("M.rate")
    forcing = esa.replace_forcing(program.source.default_forcing, slot, tenths)
    assert forcing.buffers[slot].dtype == np.float32
    twin = esa.rhs_program(_baked(document, p={"M.rate": tenths.tolist()}))
    found = _call(program, STATE, forcing)
    assert found.dtype == np.float32
    # Three operations in binary32 in either program.
    np.testing.assert_allclose(found, _call(twin, STATE), rtol=1e-6)
