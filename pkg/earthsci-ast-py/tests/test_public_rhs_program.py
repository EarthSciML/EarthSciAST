"""The public right-hand side in Python (CONFORMANCE_SPEC §5.51).

Under ``native`` Python has no program: ``rhs_program``, ``forcing_set`` and
``default_forcing_set`` (API_SPEC §5.8, "The public right-hand side") raise
``compiler_unavailable``, naming the call. The suite's manifest says so in its
``scope_excluded`` entry; the first tests are what keeps that entry honest.

Under ``jax`` every case runs. The
reference is the ``native`` Problem that holds the same data, and two calls of
one program are compared bit for bit.
"""

from __future__ import annotations

import json
from concurrent.futures import ThreadPoolExecutor

import numpy as np
import pytest
from array_program_helpers import ALGEBRAIC, document, faq, index, op
from public_program_helpers import GRIDDED, NativeReference, assert_same_fields
from public_program_helpers import PUBLIC_SUITE as SUITE

import earthsci_ast as esa
from earthsci_ast.error_handling import COMPILER_UNAVAILABLE
from earthsci_ast.errors import SimulationError


MANIFEST = json.loads((SUITE / "manifest.json").read_text())


def _first_case() -> dict:
    assert "python" in MANIFEST["scope_excluded"]
    return MANIFEST["cases"][0]


@pytest.fixture(scope="module")
def prob():
    case = _first_case()
    return esa.esm_problem(str(SUITE / case["document"]), (0.0, 1.0))


@pytest.mark.parametrize(
    ("name", "call"),
    [
        ("rhs_program", lambda p: esa.rhs_program(p)),
        ("forcing_set", lambda p: esa.forcing_set(p, [])),
        ("default_forcing_set", lambda p: esa.default_forcing_set(p)),
    ],
)
def test_entry_point_raises_compiler_unavailable(prob, name, call):
    with pytest.raises(esa.CompilerUnavailableError) as info:
        call(prob)
    assert info.value.code == COMPILER_UNAVAILABLE
    assert f"`{name}`" in str(info.value)


# --------------------------------------------------------------------------- #
# Every case under `jax`
# --------------------------------------------------------------------------- #


def _hash01(key: str, k: int) -> float:
    """The manifest's generator."""
    x = 0x811C9DC5
    for byte in key.encode():
        x = (x ^ byte) * 0x01000193 % 2**32
    x = (x + 0x9E3779B1 * k) % 2**32
    x = (x ^ x >> 16) * 0x85EBCA6B % 2**32
    x = (x ^ x >> 13) * 0xC2B2AE35 % 2**32
    return (x ^ x >> 16) / 2**32


def _drawn(key: str, size: int) -> np.ndarray:
    return np.array([0.5 + _hash01(key, k) for k in range(1, size + 1)])


class _Case:
    """A program, the sets ``D``, ``A`` and ``B``, and the arguments of each draw."""

    def __init__(self, case: dict) -> None:
        self.case = case
        path = SUITE / case["document"]
        self.program = program = esa.rhs_program(
            esa.esm_problem(str(path), (0.0, 1.0), compiler="jax", **case.get("options", {}))
        )
        self.reference = NativeReference(path, program)
        self.names = [slot.name for slot in program.forcing_slots]
        self.sets = {"D": esa.default_forcing_set(program)}
        if "replace_slot" in case:
            buffers = [_drawn(f"fA/{s.name}", int(np.prod(s.shape))) for s in program.forcing_slots]
            self.sets["A"] = esa.forcing_set(program, buffers)
            self.replaced = self.names.index(case["replace_slot"])
            other = _drawn(f"fB/{case['replace_slot']}", buffers[self.replaced].size)
            self.sets["B"] = esa.replace_forcing(self.sets["A"], self.replaced, other)
        draws = range(MANIFEST["draws"]["count"])
        self.overrides = [
            {s.name: 0.5 + _hash01(f"p{d}/{s.name}", 1) for s in program.parameters} if d else {}
            for d in draws
        ]
        self.arguments = [
            (
                np.concatenate(
                    [
                        _drawn(f"u{d}/{block.name}", int(np.prod(block.shape)))
                        for block in program.state_layout
                    ]
                ),
                [],
                esa.parameter_vector(program, self.overrides[d]),
                10 * _hash01(f"t{d}", 1) if d else 0.0,
            )
            for d in draws
        ]
        self.tasks = [(d, name) for d in draws for name in self.sets]

    def run(self, task: tuple[int, str]) -> np.ndarray:
        draw, name = task
        return self.program(*self.arguments[draw], self.sets[name])

    def state(self, values: dict[str, float]) -> np.ndarray:
        return np.array([values[block.name] for block in self.program.state_layout])

    def native(self, task: tuple[int, str]) -> np.ndarray:
        """The derivative under ``native``, of a Problem that holds the set's data."""
        draw, name = task
        given = self.sets[name] if name != "D" else None
        problem = self.reference.problem(given, self.overrides[draw])
        u, _, _, t = self.arguments[draw]
        return self.reference.derivative(problem, u, t)


KINDS = ("forcing", "fault", "array_parameters")


def _runnable(*kinds: str) -> list:
    assert {case["kind"] for case in MANIFEST["cases"]} <= set(KINDS)
    return [pytest.param(c, id=c["id"]) for c in MANIFEST["cases"] if c["kind"] in kinds]


@pytest.fixture(scope="module")
def cases() -> dict[str, _Case]:
    return {}


@pytest.fixture
def held(request, jax, cases: dict[str, _Case]) -> _Case:
    """The case of the test, built once for all its tests."""
    case = request.param
    if case["id"] not in cases:
        cases[case["id"]] = _Case(case)
    return cases[case["id"]]


every_case = pytest.mark.parametrize("held", _runnable(*KINDS), indirect=True)
forcing_case = pytest.mark.parametrize(
    "held", _runnable("forcing", "array_parameters"), indirect=True
)
array_case = pytest.mark.parametrize("held", _runnable("array_parameters"), indirect=True)
fault_case = pytest.mark.parametrize("held", _runnable("fault"), indirect=True)


def test_the_generator_gives_the_values_of_the_manifest() -> None:
    for check in MANIFEST["generator"]["checks"]:
        assert _hash01(check["key"], check["k"]) == check["h"]


@every_case
def test_the_surface(held: _Case) -> None:
    program, case = held.program, held.case
    assert program.n_states == case["n_states"]
    assert [
        {"name": b.name, "offset": b.offset, "shape": list(b.shape)} for b in program.state_layout
    ] == case["state_layout"]
    assert [{"name": s.name, "default": s.default} for s in program.parameters] == case[
        "parameters"
    ]
    assert [
        {"name": s.name, "shape": list(s.shape), "kind": s.kind} for s in program.forcing_slots
    ] == case["forcing_slots"]


@every_case
def test_the_default_forcing(held: _Case) -> None:
    default = held.sets["D"]
    # The declared defaults, moved but not computed, so they are the same bits.
    assert {n: b.tolist() for n, b in zip(held.names, default.buffers)} == held.case[
        "default_forcing"
    ]
    assert esa.forcing_epoch(esa.default_forcing_set(held.program)) == esa.forcing_epoch(default)


@every_case
def test_no_two_sets_share_an_epoch(held: _Case) -> None:
    again = esa.forcing_set(held.program, held.sets["D"].buffers)
    epochs = [esa.forcing_epoch(s) for s in (*held.sets.values(), again)]
    assert len(set(epochs)) == len(epochs)


@every_case
def test_the_parameter_vector(held: _Case) -> None:
    defaults = [slot["default"] for slot in held.case["parameters"]]
    assert esa.parameter_vector(held.program, {}).tolist() == defaults
    with pytest.raises(SimulationError, match=r"NoSuchModel\.nothing"):
        esa.parameter_vector(held.program, {"NoSuchModel.nothing": 1.0})


@every_case
def test_each_task_agrees_with_native(held: _Case) -> None:
    for task in held.tasks:
        # The rules are sums, products and quotients of a few terms.
        assert_same_fields(held.program, held.run(task), held.native(task), ALGEBRAIC)


@every_case
def test_a_result_does_not_depend_on_what_ran_before(held: _Case) -> None:
    first = held.run(held.tasks[0])
    order = sorted(range(len(held.tasks)), key=lambda i: _hash01("order", i + 1))
    for i in order:
        held.run(held.tasks[i])
    # One compiled function with the same inputs, so the bits are the same.
    np.testing.assert_array_equal(held.run(held.tasks[0]), first)


@every_case
def test_threads_share_a_program(held: _Case) -> None:
    calls = MANIFEST["concurrency"]["calls_per_thread"]
    serial = [held.run(task) for task in held.tasks]
    fault = held.case["kind"] == "fault"

    def thread(q: int) -> None:
        for j in range(1, calls + 1):
            if fault and q == 1:
                with pytest.raises(SimulationError, match=held.case["expect_error"]["code"]):
                    _run_state(held, "fault_state")
                continue
            i = int(_hash01(f"c{q}", j) * len(serial))
            # The same compiled function with the same inputs: the same bits.
            assert np.array_equal(held.run(held.tasks[i]), serial[i])

    threads = MANIFEST["concurrency"]["threads"]
    with ThreadPoolExecutor(threads) as pool:
        for done in [pool.submit(thread, q) for q in range(1, threads + 1)]:
            done.result()


@forcing_case
def test_replacing_a_buffer_changes_the_result_and_compiles_nothing(
    held: _Case, compilations: list[float]
) -> None:
    before = [np.asarray(buffer) for buffer in held.sets["A"].buffers]
    results = {}
    held.run((0, "D"))
    compilations.clear()
    for task in held.tasks:
        results[task] = held.run(task)
    assert compilations == []
    assert not np.array_equal(results[0, "A"], results[0, "B"])
    # The set that was replaced from is as it was.
    for buffer, old in zip(held.sets["A"].buffers, before):
        np.testing.assert_array_equal(buffer, old)


@array_case
def test_the_program_with_its_arrays_built_in_agrees(held: _Case) -> None:
    twin = held.case["baked_twin"]
    path = SUITE / held.case["document"]
    baked = esa.rhs_program(
        esa.esm_problem(str(path), (0.0, 1.0), compiler="jax", **twin["options"])
    )
    assert [slot.name for slot in baked.parameters] == twin["parameters"]
    assert [slot.name for slot in baked.forcing_slots] == twin["forcing_slots"]
    default = esa.default_forcing_set(baked)
    for arguments in held.arguments:
        found = held.program(*arguments, held.sets["D"])
        # The rules are sums, products and quotients of a few terms.
        assert_same_fields(held.program, found, baked(*arguments, default), ALGEBRAIC)


def _run_state(held: _Case, which: str) -> np.ndarray:
    p = esa.parameter_vector(held.program)
    return held.program(held.state(held.case[which]), [], p, 0.0, held.sets["D"])


@fault_case
def test_a_failed_check_is_raised_with_its_code(held: _Case) -> None:
    good = _run_state(held, "ok_state")
    with pytest.raises(SimulationError) as info:
        _run_state(held, "fault_state")
    assert info.value.code == held.case["expect_error"]["code"]
    # The failure leaves nothing behind: the same function gives the same bits.
    np.testing.assert_array_equal(_run_state(held, "ok_state"), good)


# --------------------------------------------------------------------------- #
# Wrong arguments, which no document pins
# --------------------------------------------------------------------------- #


@pytest.fixture
def gridded(jax):
    return esa.rhs_program(esa.esm_problem(str(GRIDDED), (0.0, 1.0), compiler="jax"))


@pytest.mark.parametrize(
    ("position", "name"), [(0, "`u`"), (1, "`aux`"), (2, "`p`")], ids=["u", "aux", "p"]
)
def test_a_vector_of_the_wrong_length_is_named(gridded, position: int, name: str) -> None:
    arguments = [np.zeros(gridded.n_states), np.zeros(0), esa.parameter_vector(gridded)]
    arguments[position] = np.zeros(arguments[position].size + 1)
    with pytest.raises(SimulationError, match=name):
        gridded(*arguments, 0.0, esa.default_forcing_set(gridded))


def test_a_forcing_set_that_does_not_fit_is_refused(gridded) -> None:
    emis, wind = (np.asarray(b) for b in esa.default_forcing_set(gridded).buffers)
    with pytest.raises(SimulationError, match="has 2 buffers"):
        esa.forcing_set(gridded, [emis])
    with pytest.raises(SimulationError, match=r"'Grid2D\.wind' is flat with 5"):
        esa.forcing_set(gridded, [emis, wind[:-1]])
    held = esa.forcing_set(gridded, [emis, wind])
    for slot in (2, -1):
        with pytest.raises(SimulationError, match=f"no forcing slot {slot}"):
            esa.replace_forcing(held, slot, wind)
    other = esa.rhs_program(
        esa.esm_problem(str(SUITE / _first_case()["document"]), (0.0, 1.0), compiler="jax")
    )
    with pytest.raises(SimulationError, match="made for other slots"):
        gridded(
            np.zeros(gridded.n_states),
            [],
            esa.parameter_vector(gridded),
            0.0,
            esa.default_forcing_set(other),
        )


def test_a_call_without_64_bit_mode_is_refused(jax, gridded) -> None:
    arguments = np.ones(gridded.n_states), [], esa.parameter_vector(gridded), 0.0
    forcing = esa.default_forcing_set(gridded)
    jax.config.update("jax_enable_x64", False)
    with pytest.raises(esa.CompilerUnavailableError, match="64-bit mode"):
        gridded(*arguments, forcing)


def test_a_parameter_that_shaped_the_program_cannot_change(jax) -> None:
    # Which terms the sum has depends on `k`, and the program holds their list.
    joined = faq(index("u", "i"), [], {"i": "x", "j": "x"}, join=[{"on": [["keys", "j"]]}])
    keys = faq(op("ceil", op("*", "k", "i")), ["i"], {"i": "x"})
    shaped = document(
        {"keys": keys, "part": joined},
        shapes={"keys": ["x"]},
        rhs=faq(op("*", index("u", "i"), "part"), ["i"], {"i": "x"}),
    )
    program = esa.rhs_program(esa.esm_problem(shaped, (0.0, 1.0), p={"M.k": 0.5}, compiler="jax"))
    assert program.baked_parameters == {"M.k": 0.5}
    u, forcing = np.ones(program.n_states), esa.default_forcing_set(program)
    program(u, [], esa.parameter_vector(program, {"M.k": 0.5}), 0.0, forcing)
    # The declared default is not the value the Problem was built with.
    with pytest.raises(SimulationError, match=r"'M\.k' shaped .* built with 0\.5"):
        program(u, [], esa.parameter_vector(program), 0.0, forcing)


def test_data_that_shaped_the_program_cannot_change(jax) -> None:
    # `ms` has a member for each distinct value of `f`.
    distinct = faq(index("f", "i"), [], {"i": "x"}, distinct=True, key=index("f", "i"), id="mem")
    count = faq(1.0, [], {"m": "ms"})
    shaped = document(
        {"mem": distinct},
        shapes={"mem": ["ms"]},
        sets={"ms": {"kind": "derived", "from_faq": "mem"}},
        rhs=faq(op("*", index("g", "i"), count), ["i"], {"i": "x"}),
    )
    shaped["data_sources"] = {
        "src": {"kind": "static", "source": {"url_template": "unused.parquet"}}
    }
    for name in ("f", "g"):
        update = {"kind": "data", "source": "src", "from": {"file_variable": name}}
        shaped["models"]["M"]["variables"][name] = {
            "type": "parameter",
            "shape": ["x"],
            "update": update,
        }
    data = {"M.f": np.array([1.0, 2.0, 2.0, 4.0]), "M.g": np.ones(4)}
    program = esa.rhs_program(
        esa.esm_problem(shaped, (0.0, 1.0), const_arrays=data, compiler="jax")
    )
    assert program.baked_forcing == {"M.f"}
    u, p = np.ones(program.n_states), esa.parameter_vector(program)
    default = esa.default_forcing_set(program)
    at = next(b.offset for b in program.state_layout if b.name == "M.u")
    # Small whole numbers, so exact. An equal copy of `f` and a new `g` are allowed.
    same = esa.replace_forcing(default, 0, data["M.f"])
    assert program(u, [], p, 0.0, same)[at] == 3.0
    assert program(u, [], p, 0.0, esa.replace_forcing(default, 1, np.full(4, 2.0)))[at] == 6.0
    with pytest.raises(SimulationError, match=r"'M\.f' shaped"):
        program(u, [], p, 0.0, esa.replace_forcing(default, 0, np.arange(4.0)))


def test_a_program_is_asked_for_where_a_problem_is_given(jax) -> None:
    problem = esa.esm_problem(str(SUITE / _first_case()["document"]), (0.0, 1.0), compiler="jax")
    with pytest.raises(TypeError, match="`select` takes what `rhs_program` returns"):
        esa.select(problem)
