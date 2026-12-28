"""The forcing that run-time data providers give a Problem, and a program of the
``jax`` compiler (``tests/conformance/provider_forcing``; API_SPEC §5.8, "Forcing sets")."""

from __future__ import annotations

import datetime
import json

import numpy as np
import pytest
from array_program_helpers import ALGEBRAIC, assert_field
from public_program_helpers import CONFORMANCE

import earthsci_ast as esa
from earthsci_ast.errors import SimulationError

SUITE = CONFORMANCE / "provider_forcing"
MANIFEST = json.loads((SUITE / "manifest.json").read_text())
ORIGIN = datetime.datetime(2020, 1, 1)


class _Const:
    """A provider of one field that is read once."""

    def __init__(self, entry: dict) -> None:
        self.base = np.array(entry["base"], dtype=float).reshape(entry["shape"])
        self.slope = entry["slope"]

    def sample(self, t: float) -> np.ndarray:
        return np.asarray(self.base + self.slope * t)


class _Refreshed(_Const):
    """A provider of one field that changes at its refresh times."""

    time_origin = ORIGIN

    def __init__(self, entry: dict) -> None:
        super().__init__(entry)
        self.times = [ORIGIN + datetime.timedelta(seconds=t) for t in entry["refresh_times"]]

    def refresh_times(self) -> list[datetime.datetime]:
        return self.times

    def refresh(self, when: datetime.datetime) -> np.ndarray:
        return self.sample((when - ORIGIN).total_seconds())


def _providers(case: dict) -> dict[str, _Const]:
    return {
        entry["key"]: (_Refreshed if entry["refresh_times"] else _Const)(entry)
        for entry in case["providers"]
    }


def _problem(case: dict, compiler: str = "jax"):
    return esa.esm_problem(
        str(SUITE / case.get("document", MANIFEST["document"])),
        tuple(MANIFEST["tspan"]),
        providers=_providers(case),
        sample_time=case.get("sample_time"),
        compiler=compiler,
    )


def _case(name: str) -> dict:
    return next(case for case in MANIFEST["cases"] if case["id"] == name)


def _at_the_start(program: esa.RhsProgram, forcing: esa.ForcingSet) -> np.ndarray:
    u = np.ones(program.n_states)
    return program(u, [], esa.parameter_vector(program), MANIFEST["tspan"][0], forcing)


@pytest.mark.parametrize("case", MANIFEST["cases"], ids=lambda case: case["id"])
def test_a_program_holds_the_data_of_the_providers(jax, case: dict) -> None:
    problem = _problem(case)
    program = esa.rhs_program(problem)
    assert [
        {"name": s.name, "shape": list(s.shape), "kind": s.kind} for s in program.forcing_slots
    ] == case["forcing_slots"]
    default = esa.default_forcing_set(program)
    # The samples are moved and not computed with, so they are the same bits.
    assert {
        slot.name: buffer.tolist() for slot, buffer in zip(program.forcing_slots, default.buffers)
    } == case["default_forcing"]
    # A product, a difference and a read: a few roundings.
    assert_field(_at_the_start(program, default), case["du_default"], ALGEBRAIC)
    # The Problem's own right-hand side. In this binding one whose data refreshes
    # holds the samples at the start of the run, whatever its sample time is.
    if "sample_time" not in case:
        build = problem.build or problem.segment_seed.build
        found = build.rhs_function(MANIFEST["tspan"][0], esa.initial_state(problem))
        assert_field(found, case["du_default"], ALGEBRAIC)


@pytest.mark.parametrize("compiler", MANIFEST["reads_outside_extent"]["compilers"]["python"])
def test_a_refreshed_field_reads_zero_outside_its_extent(
    request: pytest.FixtureRequest, compiler: str
) -> None:
    if compiler == "jax":
        request.getfixturevalue("jax")
    case = MANIFEST["reads_outside_extent"]
    problem = _problem(case, compiler)
    build = problem.build or problem.segment_seed.build
    found = build.rhs_function(MANIFEST["tspan"][0], build.y0)
    # Copies of elements, times 8, and one sum: exact.
    assert np.asarray(found).tolist() == case["problem_du"]


def test_a_caller_makes_the_forcing_of_a_later_stop(jax, compilations: list[float]) -> None:
    case = _case("discrete_at_tspan_start")
    program = esa.rhs_program(_problem(case))
    providers = _providers(case)
    forcing = esa.default_forcing_set(program)
    _at_the_start(program, forcing)
    compilations.clear()
    for t in (0.25, 0.5):
        for index, slot in enumerate(program.forcing_slots):
            sample = providers[slot.name].sample(t)
            forcing = esa.replace_forcing(forcing, index, esa.forcing_from_sample(sample, slot))
        # D(u[i]) = s E[i, 2] - k u[i], at u = 1.
        expected = (3.0 + 4.0 * t) * (np.array([0.25, 0.5, 0.75]) + t) - 0.25
        assert_field(_at_the_start(program, forcing), expected, ALGEBRAIC)
    assert compilations == []


def test_a_sample_must_have_the_shape_of_its_slot(jax) -> None:
    program = esa.rhs_program(_problem(_case("no_providers")))
    field, scalar = program.forcing_slots
    sample = np.arange(6.0).reshape(3, 2)
    assert esa.forcing_from_sample(sample, field).tolist() == [0.0, 2.0, 4.0, 1.0, 3.0, 5.0]
    assert esa.forcing_from_sample([7.0], scalar).tolist() == [7.0]
    with pytest.raises(SimulationError, match=r"'Fed\.E' has the shape \(3, 2\)"):
        esa.forcing_from_sample(sample.T, field)
    with pytest.raises(SimulationError, match=r"'Fed\.s'"):
        esa.forcing_from_sample(sample, scalar)


def test_making_a_program_leaves_the_problems_runs_alone(jax) -> None:
    case = _case("discrete_at_sample_time")
    untouched, used = _problem(case), _problem(case)
    esa.rhs_program(used)
    expected, found = esa.solve(untouched), esa.solve(used)
    # The same compiled functions with the same data take the same steps.
    np.testing.assert_array_equal(found.y, expected.y)


def test_a_value_of_the_caller_is_the_default_forcing(jax) -> None:
    problem = esa.esm_problem(
        str(SUITE / MANIFEST["document"]),
        (0.0, 1.0),
        p={"Fed.s": 5.0, "Fed.k": 0.5},
        compiler="jax",
    )
    program = esa.rhs_program(problem)
    assert [slot.name for slot in program.forcing_slots] == ["Fed.E", "Fed.s"]
    assert esa.default_forcing_set(program).buffers[1].tolist() == [5.0]
    # The parameter vector starts from what the document declares.
    assert esa.parameter_vector(program).tolist() == [0.25]


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_a_bare_key_of_a_scalar_is_read_by_the_numpy_compilers(compiler: str) -> None:
    case = _case("const_bare_keys")
    build = _problem(case, compiler).build
    # A product, a difference and a read: a few roundings.
    assert_field(build.rhs_function(0.0, build.y0), case["du_default"], ALGEBRAIC)
