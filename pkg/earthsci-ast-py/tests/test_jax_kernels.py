"""Kernels of real documents inside a caller's own compiled loop, against the
observeds that ``native`` computes, and what a kernel spec is refused for."""

from __future__ import annotations

import json
from typing import NamedTuple

import numpy as np
import pytest
from array_program_helpers import (
    ALGEBRAIC,
    REDUCTION,
    TRANSCENDENTAL,
    assert_field,
    document,
    faq,
    index,
    op,
    problem,
)
from conftest import CONFORMANCE_DIR
from public_program_helpers import GRIDDED, PUBLIC_SUITE, NativeReference

import earthsci_ast as esa
from earthsci_ast.simulation_array import observed_at_state

RNG = np.random.default_rng(23)
NOTHING = np.zeros(0)
OVER_XY = {"i": "x", "j": "y"}


def _on_grid(body: object) -> dict:
    return faq(body, ["i", "j"], OVER_XY)


def _at(name: str) -> dict:
    return index(name, "i", "j")


#: Observeds by name: the definition, the shape, and the tolerance of its value.
#: Together they read the state, a forcing, the time and a parameter.
OBSERVEDS: dict[str, tuple[object, list[str], float]] = {
    "dose": (
        _on_grid(op("*", op("exp", op("*", op("-", "k"), "t")), _at("emis"), _at("q"))),
        ["x", "y"],
        TRANSCENDENTAL,
    ),
    "load": (faq(_at("dose"), ["j"], OVER_XY, reduce="+"), ["y"], REDUCTION),
    "peak": (
        op("+", "total", faq(index("load", "j"), [], {"j": "y"}, reduce="max")),
        [],
        REDUCTION,
    ),
    "next": (
        _on_grid(op("+", _at("q"), op("*", "h", op("-", _at("frac"), op("*", "k", _at("q")))))),
        ["x", "y"],
        ALGEBRAIC,
    ),
    "limit": (op("/", 0.2, op("+", 1.0, "peak")), [], REDUCTION),
}

SPECS = [
    {"name": "sample", "outputs": [{"observed": f"Grid2D.{n}"} for n in ("dose", "load", "peak")]},
    {
        "name": "step",
        "dt_params": ["Grid2D.h"],
        "outputs": [
            {"assign": "Grid2D.q", "from": "Grid2D.next"},
            {"assign": "Grid2D.total", "from": op("+", "Grid2D.total", "Grid2D.h")},
        ],
    },
    {"name": "limit", "outputs": [{"observed": "Grid2D.limit"}]},
]


def _gridded(size: int = 6) -> dict:
    """The gridded document with a longer axis ``x`` and with :data:`OBSERVEDS`."""
    given = json.loads(GRIDDED.read_text())
    given["index_sets"]["x"]["size"] = size
    model = given["models"]["Grid2D"]
    model["variables"]["h"] = {"type": "parameter", "default": 1.0}
    for name, (value, shape, _) in OBSERVEDS.items():
        model["variables"][name] = {"type": "unknown", **({"shape": shape} if shape else {})}
        model["equations"].append({"lhs": name, "rhs": value})
    return given


class _Gridded:
    """The kernels of the document, and their values under ``native``."""

    def __init__(self, directory) -> None:
        path = directory / "gridded.esm"
        path.write_text(json.dumps(_gridded()))
        self.kernels = esa.compile_kernels(
            esa.esm_problem(str(path), (0.0, 1.0), compiler="jax"), SPECS
        )
        self._reference = NativeReference(path, self.kernels.rhs)

    def native(self, names, u, t, forcing, overrides) -> list[np.ndarray]:
        """Observeds at a state in the kernels' layout."""
        prob = self._reference.problem(forcing, overrides)
        y = np.empty(u.size)
        y[self.kernels.rhs.from_problem_state(np.arange(u.size)).astype(int)] = u
        return [
            np.asarray(observed_at_state(prob.build, prob.flat, f"Grid2D.{n}", t, y), dtype=float)
            for n in names
        ]

    def assert_samples(self, out, u, t, forcing, overrides) -> None:
        """The outputs of the kernel ``sample`` agree with ``native``."""
        names = ("dose", "load", "peak")
        expected = self.native(names, u, t, forcing, overrides)
        layout = esa.kernel_layout(self.kernels["sample"])
        for name, block, want in zip(names, layout, expected):
            assert block.label == f"Grid2D.{name}"
            part = np.asarray(out)[block.offset : block.offset + int(np.prod(block.shape))]
            found = part.reshape(block.shape, order="F")
            assert_field(found, want, OBSERVEDS[name][2], name)


@pytest.fixture
def gridded(jax, tmp_path) -> _Gridded:
    return _Gridded(tmp_path)


@pytest.fixture
def forcings(gridded) -> list[esa.ForcingSet]:
    """The default set, and one with another ``emis``."""
    default = esa.default_forcing_set(gridded.kernels)
    slot = gridded.kernels.forcing_slots[0]
    assert slot.name == "Grid2D.emis"
    sample = RNG.uniform(0.5, 1.5, slot.shape)
    return [default, esa.replace_forcing(default, 0, esa.forcing_from_sample(sample, slot))]


def test_sampled_observeds_agree_with_native(gridded, forcings, compilations) -> None:
    ks = gridded.kernels
    changes = [(0, {}), (1, {}), (1, {"Grid2D.k": 0.7})]
    for count, (which, overrides) in enumerate(changes):
        p = esa.parameter_vector(ks, overrides)
        for t in (0.0, 0.3, 2.5):
            u = RNG.uniform(0.5, 1.5, ks.n_states)
            out = ks["sample"](u, NOTHING, p, t, 0.1, forcings[which])
            gridded.assert_samples(out, u, t, forcings[which], overrides)
        if count == 0:
            compilations.clear()
    # The time, the state, the parameters and the forcing are all arguments.
    assert compilations == []


# --------------------------------------------------------------------------- #
# In a caller's loop
# --------------------------------------------------------------------------- #

STEPS = 7


class _Run(NamedTuple):
    states: np.ndarray
    times: np.ndarray
    steps: np.ndarray
    samples: np.ndarray
    last: np.ndarray
    fault: object


class _Caller:
    """A loop that asks one kernel for the step size, samples observeds with
    another, and steps with a third."""

    def __init__(self, ks: esa.KernelSet) -> None:
        self._limit, self._step, self._sample = (
            ks[name].fragment for name in ("limit", "step", "sample")
        )
        self.traces = 0

    def integrate(self, u, p, forcing) -> _Run:
        import jax.numpy as jnp
        from jax import lax

        from earthsci_ast.jax_compiler.faults import combine_faults, no_fault

        self.traces += 1
        z = jnp.zeros(0)
        width = self._sample(u, z, p, 0.0, 0.0, forcing).value.size

        def step(carry):
            u, t, count, fault, held = carry
            limit, first = self._limit(u, z, p, t, 0.0, forcing)
            dt = limit[0] / (1 + count)
            samples, second = self._sample(u, z, p, t, dt, forcing)
            stepped, third = self._step(u, z, p, t, dt, forcing)
            for record in (first, second, third):
                fault = combine_faults(fault, record)
            row = (u, t, dt, samples)
            held = tuple(all_.at[count].set(one) for all_, one in zip(held, row))
            return stepped, t + dt, count + 1, fault, held

        held = tuple(jnp.zeros((STEPS, *shape)) for shape in ((u.size,), (), (), (width,)))
        start = (u, jnp.float64(0.0), jnp.int32(0), no_fault(), held)
        last, _, _, fault, held = lax.while_loop(lambda c: c[2] < STEPS, step, start)
        return _Run(*held, last, fault)


def _assert_run(gridded: _Gridded, run: _Run, forcing, overrides) -> None:
    """Each sample and each step is what ``native`` has for the loop's own state."""
    assert int(run.fault.index) == -1
    dts = np.asarray(run.steps)
    assert np.unique(dts).size == STEPS
    states = [*np.asarray(run.states), np.asarray(run.last)]
    layout = {block.name: block for block in gridded.kernels.state_layout}
    q, total = layout["Grid2D.q"], layout["Grid2D.total"]
    for count, (t, dt) in enumerate(zip(np.asarray(run.times), dts)):
        u, after = states[count], states[count + 1]
        gridded.assert_samples(run.samples[count], u, t, forcing, overrides)
        given = {**overrides, "Grid2D.h": float(dt)}
        limit, stepped = gridded.native(("limit", "next"), u, t, forcing, given)
        # A quotient of a sum.
        np.testing.assert_allclose(dt * (1 + count), limit, rtol=REDUCTION)
        found = after[q.offset : q.offset + stepped.size].reshape(q.shape, order="F")
        assert_field(found, stepped, ALGEBRAIC, "q")
        # One sum.
        np.testing.assert_allclose(after[total.offset], u[total.offset] + dt, rtol=ALGEBRAIC)


def test_a_loop_is_traced_once_across_step_sizes_and_forcing(
    jax, gridded, forcings, compilations
) -> None:
    caller = _Caller(gridded.kernels)
    integrate = jax.jit(caller.integrate)
    u = RNG.uniform(0.5, 1.5, gridded.kernels.n_states)
    p = esa.parameter_vector(gridded.kernels)
    runs = [integrate(u, p, forcings[0].buffers)]
    compilations.clear()
    runs.append(integrate(u, p, forcings[1].buffers))
    assert caller.traces == 1
    assert compilations == []
    assert not np.allclose(runs[0].last, runs[1].last)
    for run, forcing in zip(runs, forcings):
        _assert_run(gridded, run, forcing, {})


def test_a_loop_over_a_batch_of_states(jax, gridded, forcings) -> None:
    caller = _Caller(gridded.kernels)
    integrate = jax.jit(jax.vmap(caller.integrate, in_axes=(0, None, None)))
    batch = RNG.uniform(0.5, 1.5, (3, gridded.kernels.n_states))
    p = esa.parameter_vector(gridded.kernels)
    runs = integrate(batch, p, forcings[1].buffers)
    assert caller.traces == 1
    for lane in range(len(batch)):
        run = jax.tree.map(lambda leaf, lane=lane: leaf[lane], runs)
        _assert_run(gridded, run, forcings[1], {})


def test_a_failed_check_is_a_value(jax) -> None:
    from earthsci_ast.jax_compiler.faults import ProgramFaultError, first_fault

    # `s` reads an array of 5 at the subscript 1 + floor(w).
    path = PUBLIC_SUITE / "fixtures" / "fault_state_gather.esm"
    prob = esa.esm_problem(str(path), (0.0, 1.0), compiler="jax")
    ks = esa.compile_kernels(prob, [{"name": "s", "outputs": [{"observed": "FaultGather.s"}]}])
    kernel, p = ks["s"], esa.parameter_vector(ks)
    assert [block.name for block in ks.state_layout] == ["FaultGather.w", "FaultGather.y"]
    run = jax.jit(kernel.fragment)
    inside = run(np.array([4.5, 0.0]), NOTHING, p, 0.0, 0.1, ())
    assert first_fault(kernel.program, inside.checks) is None
    np.testing.assert_array_equal(inside.value, [50.0])
    outside = run(np.array([7.5, 0.0]), NOTHING, p, 0.0, 0.1, ())
    fault = first_fault(kernel.program, outside.checks)
    assert fault.code == "E_TREEWALK_CONSTARRAY_OOB"
    with pytest.raises(ProgramFaultError, match="E_TREEWALK_CONSTARRAY_OOB"):
        kernel(np.array([7.5, 0.0]), NOTHING, p, 0.0, 0.1, esa.default_forcing_set(ks))


def test_the_size_of_a_kernel_does_not_follow_the_domain(jax) -> None:
    def lines(size: int) -> list[int]:
        prob = esa.esm_problem(_gridded(size), (0.0, 1.0), compiler="jax")
        ks = esa.compile_kernels(prob, [*SPECS, {"name": "rhs"}])
        p, forcing = esa.parameter_vector(ks), esa.default_forcing_set(ks).buffers
        found = []
        for kernel in ks.values():
            u = np.ones(ks.n_states)
            lowered = jax.jit(kernel.fragment).lower(u, NOTHING, p, 0.0, 0.1, forcing)
            found.append(len(lowered.as_text().splitlines()))
        return found

    assert lines(60) == lines(600)


# --------------------------------------------------------------------------- #
# What outputs stand for
# --------------------------------------------------------------------------- #


def _stripped(path: str, *classes: str) -> esa.EsmProblem:
    return esa.esm_problem(
        str(CONFORMANCE_DIR / path), (0.0, 1.0), strip=list(classes), compiler="jax"
    )


def _value(ks: esa.KernelSet, name: str, u, z=NOTHING, t: float = 0.0, dt: float = 0.0):
    p, forcing = esa.parameter_vector(ks), esa.default_forcing_set(ks)
    return ks[name](np.asarray(u, dtype=float), z, p, t, dt, forcing)


def test_the_new_values_of_parameters(jax) -> None:
    prob = _stripped(
        "strip_and_expose/fixtures/parameter_updates.esm", "continuous_events", "parameter_updates"
    )
    outputs = [{"update": "Sfc.scale"}, {"update": "Sfc.gate", "index": 1, "label": "gate"}]
    ks = esa.compile_kernels(prob, [{"name": "new", "outputs": outputs}])
    assert [block.label for block in esa.kernel_layout(ks["new"])] == ["Sfc.scale", "gate"]
    # `scale` doubles from its default 1, and `gate` becomes 1.
    np.testing.assert_array_equal(_value(ks, "new", [0.4]), [2.0, 1.0])
    p = esa.parameter_vector(ks, {"Sfc.scale": 3.0})
    out = ks["new"](np.ones(1), NOTHING, p, 0.0, 0.0, esa.default_forcing_set(ks))
    np.testing.assert_array_equal(out, [6.0, 1.0])


def test_a_condition_and_the_affects_of_a_continuous_event(jax) -> None:
    prob = _stripped(
        "strip_and_expose/fixtures/reaction_system_subsystem_events.esm",
        "continuous_events",
        "discrete_events",
    )
    specs = [
        {"name": "when", "outputs": [{"condition": "Chem.drain"}]},
        {"name": "drain", "outputs": [{"affect": "Chem.drain"}]},
    ]
    ks = esa.compile_kernels(prob, specs)
    names = [block.name for block in ks.state_layout]
    u = np.arange(1.0, 1.0 + len(names))
    pool, a = names.index("Chem.Pool.P"), names.index("Chem.A")
    np.testing.assert_array_equal(_value(ks, "when", u), [u[pool] - 0.25])
    expected = u.copy()
    expected[pool] = u[a]
    np.testing.assert_array_equal(_value(ks, "drain", u), expected)
    with pytest.raises(esa.SimulationError, match="negative affects.*Chem.drain") as info:
        bad = {"name": "bad", "outputs": [{"affect": "Chem.drain", "negative": True}]}
        esa.compile_kernels(prob, [bad])
    assert info.value.code == "kernel_output_unresolved"


def test_an_unknown_that_was_stripped_is_an_input_of_its_own(jax) -> None:
    prob = _stripped("strip_and_expose/fixtures/ssa_residual_1d.esm", "algebraic")
    specs = json.dumps([{"name": "vel", "outputs": [{"observed": "SSA.vel"}]}, {"name": "rhs"}])
    ks = esa.compile_kernels(prob, specs)
    assert [block.name for block in ks.state_layout] == ["SSA.H"]
    assert ks.n_states == 6
    assert [block.name for block in ks.z_layout] == ["SSA.vel"]
    # The right-hand side of the set reads it from `aux`.
    assert [block.name for block in ks.rhs.aux_layout] == ["SSA.vel"]
    u, z = RNG.uniform(size=6), RNG.uniform(size=6)
    np.testing.assert_array_equal(_value(ks, "vel", u, z), z)
    p, forcing = esa.parameter_vector(ks), esa.default_forcing_set(ks)
    du = ks.rhs(u, z, p, 0.0, forcing)
    np.testing.assert_allclose(du, -0.5 * z, rtol=ALGEBRAIC)
    np.testing.assert_allclose(_value(ks, "rhs", u, z), du, rtol=ALGEBRAIC)


def test_values_of_every_kind_of_variable_and_the_sources_of_a_map(jax) -> None:
    given = document(
        {"field": (faq(op("*", 2.0, index("w", "i", "j")), ["i", "j"], OVER_XY))},
        shapes={"field": ["x", "y"]},
    )
    specs = [
        {
            "name": "values",
            "outputs": [
                {"observed": "M.k"},
                {"observed": "M.w"},
                {"observed": "M.field", "label": "twice"},
                {"expr": op("+", "t", "M.s")},
                {"expr": op("+", "M.u", 1.0)},
            ],
        },
        {
            "name": "swap",
            "outputs": [
                # Each reads the state before the step, and a number fills an array.
                {"assign": "M.u", "from": "M.s"},
                {"assign": "M.s", "from": index("M.u", 2)},
            ],
        },
        {"name": "none", "outputs": []},
    ]
    ks = esa.compile_kernels(problem(given), specs)
    assert [block.name for block in ks.state_layout] == ["M.s", "M.u", "M.w"]
    u = np.arange(17.0)
    s, line, grid = u[:1], u[1:5], u[5:]
    blocks = esa.kernel_layout(ks["values"])
    assert [(b.label, b.offset, b.shape) for b in blocks] == [
        ("M.k", 0, ()),
        ("M.w", 1, (4, 3)),
        ("twice", 13, (4, 3)),
        ("out[4]", 25, ()),
        ("out[5]", 26, (4,)),
    ]
    expected = np.concatenate([[-0.3], grid, 2 * grid, 0.5 + s, line + 1])
    np.testing.assert_allclose(_value(ks, "values", u, t=0.5), expected, rtol=ALGEBRAIC)
    swapped = np.concatenate([line[1:2], np.repeat(s, 4), grid])
    np.testing.assert_array_equal(_value(ks, "swap", u), swapped)
    assert esa.kernel_layout(ks["none"]) == ()
    assert _value(ks, "none", u).shape == (0,)


# --------------------------------------------------------------------------- #
# Refusals
# --------------------------------------------------------------------------- #

BAD_SPECS = [
    ("{", "not valid JSON"),
    ({"name": "a"}, "are a list"),
    ([3], "is an object"),
    ([{"outputs": []}], "string `name`"),
    ([{"name": "a"}, {"name": "a"}], "two kernel specs are named 'a'"),
    ([{"name": "a", "dt_params": "M.k"}], "list of parameter names"),
    ([{"name": "a", "outputs": {"observed": "M.s"}}], "`outputs` is a list"),
    ([{"name": "a", "outputs": ["M.s"]}], "output 1 is not an object"),
    ([{"name": "a", "outputs": [{"label": "s"}]}], "exactly one of"),
    ([{"name": "a", "outputs": [{"observed": "M.s", "expr": 1.0}]}], "exactly one of"),
    ([{"name": "a", "outputs": [{"observed": 1}]}], "`observed` is a string"),
    ([{"name": "a", "outputs": [{"assign": "M.s"}]}], "needs `from`"),
    ([{"name": "a", "outputs": [{"condition": "M.e", "index": True}]}], "counted from 1"),
    ([{"name": "a", "outputs": [{"expr": {"args": []}}]}], "no expression"),
    ([{"name": "a", "outputs": [{"expr": op("+", "M.s", "M.gone")}]}], "'M.gone'"),
    ([{"name": "a", "outputs": [{"expr": op("+", "M.u", "M.w")}]}], "no certain shape"),
    ([{"name": "a", "outputs": [{"assign": "M.u", "from": "M.w"}]}], "over \\[x, y\\]"),
    ([{"name": "a", "outputs": [{"update": "M.k"}]}], "'M.k'"),
    ([{"name": "a", "dt_params": ["M.gone"]}], "'M.gone' is not a scalar parameter"),
    ([{"name": "rhs", "dt_params": ["M.k"]}], "takes no `outputs` or `dt_params`"),
    ([{"name": "rhs", "outputs": [{"observed": "M.s"}]}], "takes no `outputs` or `dt_params`"),
]


@pytest.mark.parametrize(("specs", "problem_shown"), BAD_SPECS)
def test_a_spec_that_is_not_well_formed_is_refused(jax, specs, problem_shown) -> None:
    with pytest.raises(esa.SimulationError, match=problem_shown) as info:
        esa.compile_kernels(problem(document()), specs)
    assert info.value.code == "kernel_output_unresolved"


def test_a_step_size_that_shapes_a_table_is_refused(jax) -> None:
    given = document(
        {
            "left": faq(op("*", 1.0, "i"), ["i"], {"i": "x"}),
            "right": faq(op("ceil", op("/", "j", "k")), ["j"], {"j": "y"}),
            "sums": faq(
                op("*", 1.0, "j"),
                ["i"],
                {"i": "x", "j": "y"},
                join=[{"on": [["left", "right"]]}],
                reduce="+",
            ),
        },
        shapes={"left": ["x"], "right": ["y"], "sums": ["x"]},
    )
    given["models"]["M"]["variables"]["k"]["default"] = 2.0
    spec = {"name": "a", "outputs": [{"observed": "M.sums"}]}
    ks = esa.compile_kernels(problem(given), [spec])
    np.testing.assert_array_equal(_value(ks, "a", np.ones(17)), [3.0, 3.0, 0.0, 0.0])
    with pytest.raises(esa.CompilerRefusedRuleError, match="'M.k', which reads the step size"):
        esa.compile_kernels(problem(given), [{**spec, "dt_params": ["M.k"]}])


def test_a_step_size_that_makes_an_index_set_is_refused(jax) -> None:
    # `ms` has a member for each distinct value of `ceil(j / k)`.
    key = op("ceil", op("/", "j", "k"))
    distinct = faq(key, [], {"j": "y"}, distinct=True, key=key, id="made")
    given = document(
        {"made": distinct, "count": faq(1.0, [], {"m": "ms"}, reduce="+")},
        shapes={"made": ["ms"]},
        sets={"ms": {"kind": "derived", "from_faq": "made"}},
    )
    given["models"]["M"]["variables"]["k"]["default"] = 2.0
    spec = {"name": "a", "outputs": [{"observed": "M.count"}]}
    ks = esa.compile_kernels(problem(given), [spec])
    np.testing.assert_array_equal(_value(ks, "a", np.ones(17)), [2.0])
    with pytest.raises(esa.CompilerRefusedRuleError, match="derived index set depends on 'M.k'"):
        esa.compile_kernels(problem(given), [{**spec, "dt_params": ["M.k"]}])


def test_the_arguments_of_a_kernel_are_checked(jax) -> None:
    ks = esa.compile_kernels(problem(document()), [{"name": "rhs"}])
    p, forcing = esa.parameter_vector(ks), esa.default_forcing_set(ks)
    for name, u, z, given in (
        ("u", np.ones(3), NOTHING, p),
        ("z", np.ones(17), np.ones(1), p),
        ("p", np.ones(17), NOTHING, np.ones(4)),
    ):
        with pytest.raises(esa.SimulationError, match=f"`{name}` is a vector"):
            ks["rhs"](u, z, given, 0.0, 0.0, forcing)
