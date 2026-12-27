"""A Problem built with ``compiler="jax"``: running it, reading its observeds,
changing its values without compiling again, and handing it to an integrator."""

from __future__ import annotations

import datetime
import gc
import json
import sys
import time
import tracemalloc
import types
from collections.abc import Callable

import numpy as np
import pytest
from array_program_helpers import ALGEBRAIC, assert_field, faq, index, op
from conftest import CONFORMANCE_DIR

from earthsci_ast import (
    ReturnCode,
    SimulationError,
    esm_problem,
    init,
    load_path,
    load_string,
    observed_field,
    remake,
    solve,
)
from earthsci_ast.cli.compiler_agreement_adapter import (
    fixture_document,
    fixture_run,
    tests_dir_for,
)
from earthsci_ast.compiler import CompilerUnavailableError
from earthsci_ast.elementwise_lift import ElementwiseLiftError
from earthsci_ast.errors import EarthSciAstError, IcReadsStateError
from earthsci_ast.problem import EnsembleProblem, initial_rhs
from earthsci_ast.simulation_common import Solution

AGREEMENT = CONFORMANCE_DIR / "compiler_agreement" / "manifest.json"
AGREEMENT_FIXTURES = json.loads(AGREEMENT.read_text())["fixtures"]

ALIGNMENT = CONFORMANCE_DIR / "broadcast_alignment"
FAULTING = [
    fixture
    for fixture in json.loads((ALIGNMENT / "manifest.json").read_text())["fixtures"]
    if fixture.get("expected_fault")
]


def _over_x(body: object) -> dict:
    return faq(body, ["i"], {"i": "x"})


def _document(size: int = 4, **changes: object) -> dict:
    """``D(u) = k * u + f``, ``D(s) = 1``, with the observeds ``double`` of the
    state, ``grid`` and ``rate`` of neither the state nor the time, and ``f``,
    which is data. ``u`` starts at ``a * i``. ``changes`` adds equations and
    variables."""
    derivative = op("+", op("*", "k", index("u", "i")), index("f", "i"))
    variables = {
        "u": {"type": "unknown", "shape": ["x"]},
        "s": {"type": "unknown", "default": 0.5},
        "k": {"type": "parameter", "default": -0.3},
        "a": {"type": "parameter", "default": 2.0},
        "f": {
            "type": "parameter",
            "shape": ["x"],
            "update": {"kind": "data", "source": "src", "from": {"file_variable": "f"}},
        },
        "double": {"type": "unknown", "shape": ["x"]},
        "grid": {"type": "unknown", "shape": ["x"]},
        "rate": {"type": "unknown"},
        **changes.get("variables", {}),
    }
    equations = [
        {"lhs": op("D", "u", wrt="t"), "rhs": _over_x(derivative)},
        {"lhs": op("D", "s", wrt="t"), "rhs": 1.0},
        {"lhs": "double", "rhs": _over_x(op("*", 2.0, index("u", "i")))},
        {"lhs": "grid", "rhs": _over_x(op("*", "k", "i"))},
        {"lhs": "rate", "rhs": op("+", "k", 1.0)},
        *changes.get("equations", [_starts_at("u", _over_x(op("*", "a", "i")))]),
    ]
    return {
        "esm": "2.6.0",
        "metadata": {"name": "Run"},
        "index_sets": {"x": {"kind": "interval", "size": size}},
        "data_sources": {"src": {"kind": "static", "source": {"url_template": "unused.parquet"}}},
        "models": {"M": {"variables": variables, "equations": equations}},
    }


def _starts_at(state: str, value: object) -> dict:
    return {"lhs": op("ic", state), "rhs": value}


def _problem(document: dict | None = None, compiler: str = "jax", **options: object):
    options.setdefault("const_arrays", {"M.f": np.arange(4.0)})
    given = load_string(json.dumps(document or _document()))
    return esm_problem(given, (0.0, 1.0), compiler=compiler, **options)


class _Refreshed:
    """Data that is ``1 + t`` everywhere, read again at half the run."""

    time_origin = datetime.datetime(2020, 1, 1)

    def sample(self, t: float) -> np.ndarray:
        return np.full(4, 1.0 + t)

    def refresh_times(self) -> list[datetime.datetime]:
        return [self.time_origin + datetime.timedelta(seconds=0.5)]

    def refresh(self, when: datetime.datetime) -> np.ndarray:
        return self.sample((when - self.time_origin).total_seconds())


def _refreshed_problem(compiler: str = "jax", **options: object):
    return _problem(
        compiler=compiler, **options, const_arrays=None, providers={"M.f": _Refreshed()}
    )


def _assert_same_run(found: Solution, expected: Solution, tolerance: float) -> None:
    assert found.retcode is expected.retcode is ReturnCode.Success, found.message
    assert list(found.vars) == list(expected.vars)
    np.testing.assert_array_equal(found.t, expected.t)
    assert_field(found.y, expected.y, tolerance)


#: Two adaptive integrations whose derivatives differ by rounding choose steps
#: that differ by rounding, and the difference grows over the steps of the run.
TRAJECTORY = 1e-10


# --------------------------------------------------------------------------- #
# Running
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("fixture", AGREEMENT_FIXTURES, ids=lambda f: f["id"])
def test_runs_agree_with_native_within_the_fixture_tolerance(jax, fixture: dict) -> None:
    document = fixture_document(fixture, tests_dir_for(AGREEMENT))
    u0, p, tspan, saveat = fixture_run(fixture, document)
    found, expected = (
        solve(
            esm_problem(
                load_string(json.dumps(document)),
                tspan,
                p=p,
                u0=u0,
                compiler=compiler,
            ),
            saveat=saveat,
            **fixture["integration"],
        )
        for compiler in ("jax", "native")
    )
    assert found.retcode is expected.retcode is ReturnCode.Success, found.message
    assert list(found.vars) == list(expected.vars)
    # The fixture gives its bounds, or the error a run at its solver tolerances has.
    given = fixture["tolerance"]
    rtol, atol = given.get("rtol"), given.get("atol")
    if rtol is None:
        factor = given["integration_factor"]
        rtol = given["rtol_class"] + factor * given["reltol_integration"]
        atol = factor * given["abstol_integration"]
    np.testing.assert_allclose(found.y, expected.y, rtol=rtol, atol=atol)


def test_a_run_has_the_rows_of_the_observeds(jax) -> None:
    found, expected = (solve(_problem(compiler=c), saveat=0.25) for c in ("jax", "native"))
    _assert_same_run(found, expected, TRAJECTORY)
    assert {"M.double[1]", "M.grid[4]", "M.rate"} <= set(found.vars)


def test_stepping_agrees_with_native(jax) -> None:
    ends = []
    for compiler in ("jax", "native"):
        integrator = init(_problem(compiler=compiler), alg="RK45")
        for _ in range(3):
            integrator.step()
        ends.append(np.append(integrator.u, integrator.t))
    assert_field(*ends, TRAJECTORY)


@pytest.mark.parametrize("name", ["double", "grid", "rate"])
def test_observed_field_agrees_with_native(jax, name: str) -> None:
    built = [_problem(compiler=c) for c in ("jax", "native")]
    if name == "double":  # It changes along the run.
        for problem in built:
            with pytest.raises(SimulationError, match="double"):
                observed_field(problem, name)
        return
    assert_field(*(observed_field(p, name) for p in built), ALGEBRAIC)


def _joined(on: list[str]) -> dict:
    """The document with ``part``, a sum of ``u`` joined on ``on``."""
    document = _document(
        variables={
            "n": {"type": "parameter", "default": 2.0},
            "keys": {"type": "unknown", "shape": ["x"]},
            **{name: {"type": "unknown"} for name in ("part", "after")},
        }
    )
    total = faq(index("u", "i"), [], {"i": "x", "j": "x"}, join=[{"on": [on]}])
    document["models"]["M"]["equations"] += [
        {"lhs": "keys", "rhs": _over_x(op("ceil", op("/", "i", "n")))},
        {"lhs": "part", "rhs": total},
        {"lhs": "after", "rhs": op("+", "part", 1.0)},
    ]
    return document


def test_an_unread_observed_that_cannot_be_lowered_leaves_the_rest(jax) -> None:
    problem = _problem(_joined(["i", "n"]))
    found, expected = (
        solve(p, saveat=0.5) for p in (problem, _problem(_joined(["i", "n"]), "native"))
    )
    _assert_same_run(found, expected, TRAJECTORY)
    assert "M.rate" in found.vars and "M.after" not in found.vars
    with pytest.raises(EarthSciAstError, match="join key"):
        problem.build.observed_values(["M.after"], 0.0, problem.build.y0)


def test_a_failed_check_of_an_observed_is_raised_with_its_code(jax) -> None:
    document = _document(variables={"far": {"type": "unknown"}})
    subscript = op("ceil", op("*", 20.0, "s"))
    document["models"]["M"]["equations"].append({"lhs": "far", "rhs": index("f", subscript)})
    problem = _problem(document)
    with pytest.raises(SimulationError, match=r"M\.f.*outside 1\.\.4") as raised:
        problem.build.observed_values(["M.far"], 0.0, problem.build.y0)
    assert raised.value.code == "E_TREEWALK_CONSTARRAY_OOB"
    solution = solve(problem)
    assert solution.retcode is ReturnCode.Failure
    assert "E_TREEWALK_CONSTARRAY_OOB" in solution.message


# --------------------------------------------------------------------------- #
# Extents that do not align
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("fixture", FAULTING, ids=lambda f: f["id"])
def test_a_misaligned_document_is_refused_before_lowering(jax, monkeypatch, fixture) -> None:
    from earthsci_ast.jax_compiler import problem_build

    def lowered(*_: object, **__: object) -> None:
        pytest.fail("the document was lowered")

    monkeypatch.setattr(problem_build, "lower_system", lowered)
    monkeypatch.setattr(problem_build, "lower_starting_values", lowered)
    refusals = []
    for compiler in ("interpreter", "jax"):
        with pytest.raises((EarthSciAstError, ElementwiseLiftError)) as raised:
            esm_problem(load_path(str(ALIGNMENT / fixture["path"])), (0.0, 1.0), compiler=compiler)
        # A structural error has its codes beside the message.
        codes = [code for code, _ in getattr(raised.value, "findings", [])]
        refusals.append((type(raised.value), " ".join([str(raised.value), *codes])))
    assert refusals[0] == refusals[1]
    assert fixture["expected_fault"]["code"] in refusals[1][1]


def test_the_sides_of_an_indexed_derivative_pair_as_in_the_interpreter(jax) -> None:
    path = str(ALIGNMENT / "fixtures" / "derivative_sides_by_position.esm")
    found, expected = (
        initial_rhs(esm_problem(load_path(path), (0.0, 1.0), compiler=compiler))
        for compiler in ("jax", "interpreter")
    )
    assert list(found) == list(expected)
    assert_field(*(np.array(list(d.values())) for d in (found, expected)), ALGEBRAIC)


def _derivative_of_6_cells(rhs: dict, compiler: str):
    return esm_problem(
        load_string(
            json.dumps(
                {
                    "esm": "2.6.0",
                    "metadata": {"name": "Shapes"},
                    "index_sets": {
                        "x": {"kind": "interval", "size": 2},
                        "y": {"kind": "interval", "size": 3},
                    },
                    "models": {
                        "M": {
                            "variables": {
                                "w": {"type": "unknown", "shape": ["x", "y"], "default": 0.0}
                            },
                            "equations": [{"lhs": op("D", "w", wrt="t"), "rhs": rhs}],
                        }
                    },
                }
            )
        ),
        (0.0, 1.0),
        compiler=compiler,
    )


def test_a_derivative_with_other_extents_is_refused(jax) -> None:
    """Six elements for six cells, but in rows of two where the state has three."""
    turned = op("transpose", op("const", value=[[1, 2, 3], [4, 5, 6]]))
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        _derivative_of_6_cells(turned, "jax")
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        initial_rhs(_derivative_of_6_cells(turned, "interpreter"))


def test_a_flat_derivative_must_match_the_first_axis(jax) -> None:
    flat = op("reshape", op("const", value=[1, 2, 3, 4, 5, 6]), shape=[6])
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        _derivative_of_6_cells(flat, "jax")
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        initial_rhs(_derivative_of_6_cells(flat, "interpreter"))


def _reshaped_observed(shape: list[int], reader: object, compiler: str):
    """``o ~ reshape(A, shape)`` with ``o`` over two by three cells, and ``D(w) ~ reader``."""
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "Reshaped"},
        "index_sets": {
            "x": {"kind": "interval", "size": 2},
            "y": {"kind": "interval", "size": 3},
        },
        "models": {
            "M": {
                "variables": {
                    "w": {"type": "unknown", "shape": ["x", "y"], "default": 0.0},
                    "o": {"type": "unknown", "shape": ["x", "y"]},
                },
                "equations": [
                    {
                        "lhs": "o",
                        "rhs": op(
                            "reshape", op("const", value=[[1, 2, 3], [4, 5, 6]]), shape=shape
                        ),
                    },
                    {"lhs": op("D", "w", wrt="t"), "rhs": reader},
                ],
            }
        },
    }
    return esm_problem(load_string(json.dumps(document)), (0.0, 1.0), compiler=compiler)


def test_an_observed_with_other_extents_is_a_fault_of_the_document(jax) -> None:
    with pytest.raises(SimulationError, match=r"array_shape_mismatch: observed 'M\.o'"):
        _reshaped_observed([3, 2], "o", "jax")
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        initial_rhs(_reshaped_observed([3, 2], "o", "interpreter"))


def test_a_flat_observed_must_match_the_first_axis(jax) -> None:
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        initial_rhs(_reshaped_observed([6], "o", "interpreter"))
    with pytest.raises(SimulationError, match=r"array_shape_mismatch: observed 'M\.o'"):
        _reshaped_observed([6], "o", "jax")


def test_an_unread_observed_with_other_extents_leaves_the_rest(jax) -> None:
    problem = _reshaped_observed([3, 2], 1.0, "jax")
    assert set(initial_rhs(problem).values()) == {1.0}
    with pytest.raises(SimulationError, match="array_shape_mismatch"):
        problem.build.observed_values(["M.o"], 0.0, problem.build.y0)


def _derivative_of_3_cells(count: int, compiler: str):
    """``faq{k in 1:3}(D(w[k])) = b + b`` with ``b`` the values ``2*m`` for ``m in 1:count``."""
    box = op("faq", output_idx=["m"], ranges={"m": [1, count]}, expr=op("*", 2, "m"))
    cells = op(
        "faq",
        output_idx=["k"],
        ranges={"k": [1, 3]},
        expr=op("D", op("index", "w", "k"), wrt="t"),
    )
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "Boxes"},
        "index_sets": {"x": {"kind": "interval", "size": 3}},
        "models": {
            "M": {
                "variables": {"w": {"type": "unknown", "shape": ["x"], "default": 0.0}},
                "equations": [{"lhs": cells, "rhs": op("+", box, box)}],
            }
        },
    }
    return esm_problem(load_string(json.dumps(document)), (0.0, 1.0), compiler=compiler)


def test_a_sum_of_aggregates_is_the_whole_box_of_an_indexed_derivative(jax) -> None:
    """A singleton repeats across the cells, but two elements cannot fill three."""
    for compiler in ("interpreter", "jax"):
        assert list(initial_rhs(_derivative_of_3_cells(3, compiler)).values()) == [4, 8, 12]
        assert list(initial_rhs(_derivative_of_3_cells(1, compiler)).values()) == [4, 4, 4]
        with pytest.raises(SimulationError, match=r"array_shape_mismatch: .*\[3\].*\[2\]"):
            _derivative_of_3_cells(2, compiler)


# --------------------------------------------------------------------------- #
# The state at the start of the run
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    "equations",
    [
        [_starts_at("u", _over_x(op("*", "a", "i")))],
        [_starts_at("u", op("+", "a", "t"))],
        [_starts_at("u", "f")],
        [_starts_at("u", op("*", "grid", "f"))],
        [_starts_at("u", _over_x(index("f", op("-", 5, "i")))), _starts_at("s", "rate")],
        [_starts_at("u", faq("i", ["i"], {"i": [2, 3]}))],
        # Equations solved by substitution, each from the values before it.
        [
            _starts_at("u", _over_x("i")),
            {"lhs": op("ic", "s"), "rhs": op("+", index(op("ic", "u"), 3), "k")},
        ],
    ],
    ids=["a map", "a scalar", "data", "an observed", "both", "some cells", "solved for"],
)
def test_the_start_of_a_run_agrees_with_native(jax, equations: list[dict]) -> None:
    document = _document(equations=equations)
    document["models"]["M"]["variables"]["u"]["default"] = 0.25
    starts = [_problem(document, compiler).build.y0 for compiler in ("jax", "native")]
    assert_field(*starts, ALGEBRAIC)


def test_a_start_that_reads_a_state_is_refused(jax) -> None:
    with pytest.raises(IcReadsStateError):
        _problem(_document(equations=[_starts_at("u", op("*", 2.0, "s"))]))


def test_a_value_of_the_caller_replaces_an_initial_condition(jax) -> None:
    starts = [
        _problem(compiler=compiler, u0={"M.u[2]": 9.0, "M.s": 3.0}).build.y0
        for compiler in ("jax", "native")
    ]
    assert 9.0 in starts[0]
    assert_field(*starts, ALGEBRAIC)


# --------------------------------------------------------------------------- #
# New values without a new compilation
# --------------------------------------------------------------------------- #


def test_new_values_compile_nothing(jax, compilations: list[float]) -> None:
    problem = _problem()
    solve(problem, saveat=[0.0, 1.0])
    values = {"p": {"M.k": -0.7, "M.a": 3.0}, "u0": {"M.s": 4.0}}
    compiled = len(compilations)
    changed = remake(problem, **values)
    found = solve(changed, saveat=[0.0, 1.0])
    observed_field(changed, "grid")
    longer = solve(remake(changed, tspan=(0.0, 2.0)), saveat=[0.0, 2.0])
    assert len(compilations) == compiled
    assert longer.t[-1] == 2.0

    expected = solve(remake(_problem(compiler="native"), **values), saveat=[0.0, 1.0])
    _assert_same_run(found, expected, TRAJECTORY)
    # The first Problem keeps its own values.
    assert observed_field(problem, "rate") == pytest.approx(0.7, rel=ALGEBRAIC)


def test_with_parameters_keeps_the_start(jax, compilations: list[float]) -> None:
    build = _problem().build
    compiled = len(compilations)
    changed = build.with_parameters({"M.k": 1.0, "M.a": 5.0})
    found = changed.rhs_function(0.0, changed.y0)
    assert len(compilations) == compiled
    np.testing.assert_array_equal(changed.y0, build.y0)
    assert_field(found[:4], build.y0[:4] + np.arange(4.0), ALGEBRAIC)
    with pytest.raises(SimulationError, match="not a scalar parameter"):
        build.with_parameters({"M.f": 1.0})


def test_refreshed_data_compiles_nothing_new(jax, compilations: list[float]) -> None:
    problem = _refreshed_problem()
    solve(problem, saveat=[0.0])
    compiled = len(compilations)
    found = solve(problem, saveat=[0.0, 0.25, 0.75, 1.0])
    changed = solve(remake(problem, p={"M.k": -0.9}), saveat=[0.0, 1.0])
    assert len(compilations) == compiled

    native = _refreshed_problem("native")
    _assert_same_run(found, solve(native, saveat=[0.0, 0.25, 0.75, 1.0]), TRAJECTORY)
    # A new Problem, because ``native`` keeps the observeds of the first run.
    fresh = _refreshed_problem("native", p={"M.k": -0.9})
    expected = solve(fresh, saveat=[0.0, 1.0])
    _assert_same_run(changed, expected, TRAJECTORY)


def test_with_forcing_replaces_only_time_varying_data(jax) -> None:
    build = _refreshed_problem().segment_seed.build
    before = build.rhs_function(0.0, build.y0)
    changed = build.with_forcing({"M.f": np.full(4, 11.0)})
    after = changed.rhs_function(0.0, build.y0)
    assert_field(after[:4] - before[:4], np.full(4, 10.0), ALGEBRAIC)
    assert build.forcing.epoch != changed.forcing.epoch
    with pytest.raises(SimulationError, match="shape"):
        build.with_forcing({"M.f": np.zeros(5)})
    with pytest.raises(SimulationError, match="not a time-varying input"):
        build.with_forcing({"M.k": np.zeros(())})


def test_a_parameter_that_shaped_the_program_cannot_change(jax) -> None:
    problem = _problem(_joined(["keys", "j"]))
    assert "M.n" in problem.build._observeds.inputs.baked_parameters
    with pytest.raises(SimulationError, match=r"'M\.n' shaped the compiled program"):
        remake(problem, p={"M.n": 3.0})
    # Its own value, and any other parameter, are accepted.
    remake(problem, p={"M.n": 2.0, "M.k": 0.1})


def test_an_array_parameter_cannot_change(jax) -> None:
    document = _document()
    document["models"]["M"]["variables"]["f"] = {
        "type": "parameter",
        "shape": ["x"],
        "default": [1.0, 2.0, 3.0, 4.0],
    }
    problem = _problem(document, const_arrays=None)
    for _ in range(2):
        with pytest.raises(SimulationError, match=r"'M\.f' shaped the compiled program"):
            remake(problem, p={"M.f": [1.0, 2.0, 3.0, 5.0]})
    # A refused change leaves nothing behind.
    remake(problem, p={"M.k": 0.1})


# --------------------------------------------------------------------------- #
# Another integrator
# --------------------------------------------------------------------------- #


def _recording_backend(calls: list[dict]) -> Callable[..., Solution]:
    def run(prob, **options: object) -> Solution:
        calls.append(options)
        return solve(prob, saveat=options["saveat"])

    return run


def test_a_backend_gets_the_resolved_options(jax) -> None:
    calls: list[dict] = []
    problem = _problem()
    solution = solve(
        problem, backend=_recording_backend(calls), saveat=[1.0, 0.5, 0.5], reltol=1e-7, maxiters=9
    )
    assert solution.retcode is ReturnCode.Success
    assert calls == [
        {"alg": None, "abstol": 1e-6, "reltol": 1e-7, "saveat": [0.5, 1.0], "maxiters": 9}
    ]
    solve(EnsembleProblem(problem), trajectories=2, backend=_recording_backend(calls))
    assert len(calls) == 3


def test_a_backend_can_be_an_installed_package(jax, monkeypatch) -> None:
    package = types.ModuleType("some_integrator")
    monkeypatch.setitem(sys.modules, "some_integrator", package)
    with pytest.raises(CompilerUnavailableError, match="provides 'solve_problem'"):
        solve(_problem(), backend="some_integrator")
    calls: list[dict] = []
    package.solve_problem = _recording_backend(calls)
    solve(_problem(), backend="some_integrator")
    assert len(calls) == 1


def test_a_backend_that_cannot_run_is_named(jax) -> None:
    with pytest.raises(CompilerUnavailableError, match="'no_such_integrator', which is not inst"):
        solve(_problem(), backend="no_such_integrator")
    with pytest.raises(CompilerUnavailableError, match="compiler='jax'.*'native'"):
        solve(_problem(compiler="native"), backend=_recording_backend([]))
    with pytest.raises(ValueError, match="callbacks do not run with a backend"):
        solve(_problem(), backend=_recording_backend([]), callback=lambda t, y: None)


# --------------------------------------------------------------------------- #
# Construction
# --------------------------------------------------------------------------- #


def test_construction_needs_64_bit_mode(jax) -> None:
    jax.config.update("jax_enable_x64", False)
    with pytest.raises(CompilerUnavailableError, match="jax_enable_x64"):
        _problem()


def test_the_report_names_the_compiler_and_every_rule(jax) -> None:
    problem = _problem()
    assert problem.compiler == "jax"
    landed = {(entry.phase, entry.tier) for entry in problem.compiler_report.entries}
    assert landed == {
        ("construction", "array_program"),
        ("rhs", "array_program"),
        ("observed-output", "array_program"),
    }


def _construction(size: int) -> tuple[float, int, int]:
    """The seconds, the objects kept and the peak bytes of building a document."""
    source = json.dumps(_document(size))
    data = {"M.f": np.zeros(size)}

    def build():
        return esm_problem(load_string(source), (0.0, 1.0), compiler="jax", const_arrays=data)

    gc.collect()
    blocks, started = sys.getallocatedblocks(), time.perf_counter()
    problem = build()
    seconds = time.perf_counter() - started
    gc.collect()
    kept = sys.getallocatedblocks() - blocks
    del problem
    tracemalloc.start()
    try:
        build()
        return seconds, kept, tracemalloc.get_traced_memory()[1]
    finally:
        tracemalloc.stop()


def test_construction_makes_no_object_for_each_cell(jax) -> None:
    _construction(3)
    small, large = _construction(4), _construction(200_000)
    # A Python object for each cell would be 200,000 more, and JAX keeps a few
    # hundred that differ from one build to the next.
    assert large[1] < small[1] + 2_000
    # Arrays of the size of the state are allowed: a number is 8 bytes, and a
    # list of integers takes about five times that.
    assert large[2] < small[2] + 200_000 * 8 * 12
    # The arrays are filled and the right-hand side runs once, so this is loose.
    assert large[0] < 20 * max(small[0], 0.05)


def test_observed_checks_only_cover_the_requested_outputs(jax) -> None:
    document = _document(variables={"indexed": {"type": "unknown"}})
    document["models"]["M"]["equations"].append(
        {"lhs": "indexed", "rhs": index("f", op("ceil", "s"))}
    )
    build = _problem(document).build
    build.observed_values(["M.rate", "M.indexed"], 0.0, build.y0)
    changed = np.full_like(build.y0, 5.0)
    assert build.observed_at("rate", 0.0, changed) == pytest.approx(0.7)
    with pytest.raises(SimulationError, match="outside"):
        build.observed_at("indexed", 0.0, changed)


def test_segmented_problem_rejects_a_backend(jax) -> None:
    def backend(prob, **options):
        return prob.build.y0

    with pytest.raises(ValueError, match="segmented"):
        solve(_refreshed_problem(), backend=backend)
