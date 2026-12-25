"""Variables declared in binary32 under ``compiler="jax"`` (esm-spec §11.3)."""

from __future__ import annotations

import datetime
import json
from pathlib import Path
from typing import Any

import numpy as np
import pytest

from public_program_helpers import assert_same_fields
from test_jax_selection import add, written_by
from test_jax_tiles import forced, plume, tiled
from tile_helpers import evaluated, global_fields, packed, reassembled, whole

import earthsci_ast as esa
from earthsci_ast.array_program.nodes import ReadStepSize, ReadTime
from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.precision import FLOAT32_RELTOL_FLOOR, PrecisionError

pytestmark = pytest.mark.usefixtures("jax")

REPOSITORY = Path(__file__).resolve().parents[3]
FIXTURES = REPOSITORY / "pkg" / "earthsci-ast-rs" / "tests" / "fixtures" / "precision"
CONFORMANCE = REPOSITORY / "tests" / "conformance"

#: Relative to the largest value of a field: a few hundred roundings to binary32,
#: or functions that are a few units in the last place from the true value.
BINARY32 = 1e-5
#: For the trajectories of two integrations that take different steps.
TRAJECTORY = 1e-4

N = 64


def _op(op: str, *args: Any, **fields: Any) -> dict[str, Any]:
    return {"op": op, "args": list(args), **fields}


def _document(
    variables: dict[str, Any], equations: list[Any], element_type: str | None = "Float32"
) -> dict[str, Any]:
    document: dict[str, Any] = {
        "esm": "2.6.0",
        "metadata": {"name": "Precision"},
        "index_sets": {"x": {"kind": "interval", "size": N}},
        "models": {
            "M": {"variables": variables, "equations": [{"lhs": a, "rhs": b} for a, b in equations]}
        },
    }
    if element_type is not None:
        document["domain"] = {"element_type": element_type}
    return document


def _unknown(*shape: str, **fields: Any) -> dict[str, Any]:
    return {"type": "unknown", **({"shape": list(shape)} if shape else {}), **fields}


def _d(name: str) -> dict[str, Any]:
    return _op("D", name, wrt="t")


def _problem(document: Any, span: tuple[float, float] = (0.0, 1.0), **options: Any) -> Any:
    return esa.esm_problem(document, span, compiler="jax", **options)


def _agree(found: Any, wanted: Any, tolerance: float = BINARY32) -> None:
    found, wanted = np.asarray(found, float), np.asarray(wanted, float)
    assert found.shape == wanted.shape
    scale = np.abs(wanted).max(initial=0.0)
    np.testing.assert_allclose(found, wanted, rtol=0, atol=tolerance * scale)


# --------------------------------------------------------------------------- #
# One operation
# --------------------------------------------------------------------------- #

_RNG = np.random.default_rng(7)
_X = _RNG.uniform(0.1, 0.9, N).astype(np.float32)
_Y = (_RNG.uniform(0.5, 9.0, N) * _RNG.choice([-1.0, 1.0], N)).astype(np.float32)


def _flag(test: Any) -> Any:
    return lambda x, y: test(x, y).astype(np.float32)


#: Correctly rounded in binary32, so that there is one right result.
_DETERMINED = {
    "+": np.add,
    "-": np.subtract,
    "*": np.multiply,
    "/": np.divide,
    "min": np.minimum,
    "max": np.maximum,
    "==": _flag(np.equal),
    "!=": _flag(np.not_equal),
    "<": _flag(np.less),
    "<=": _flag(np.less_equal),
    ">": _flag(np.greater),
    ">=": _flag(np.greater_equal),
}
_DETERMINED_UNARY = {
    "-": np.negative,
    "sqrt": np.sqrt,
    "abs": np.abs,
    "sign": np.sign,
    "floor": np.floor,
    "ceil": np.ceil,
}
_FUNCTIONS = {
    "exp": np.exp,
    "log": np.log,
    "log10": np.log10,
    "sin": np.sin,
    "cos": np.cos,
    "tan": np.tan,
    "asin": np.arcsin,
    "acos": np.arccos,
    "atan": np.arctan,
    "sinh": np.sinh,
    "cosh": np.cosh,
    "tanh": np.tanh,
    "asinh": np.arcsinh,
    "atanh": np.arctanh,
}


@pytest.fixture(scope="module")
def operations() -> dict[str, np.ndarray]:
    """The value of each operation on the states ``x`` and ``y``."""
    module = pytest.importorskip("jax")
    before = module.config.jax_enable_x64
    module.config.update("jax_enable_x64", True)
    names = {
        **{f"binary {op}": _op(op, "x", "y") for op in _DETERMINED},
        **{f"unary {op}": _op(op, "y") for op in _DETERMINED_UNARY if op != "sqrt"},
        "unary sqrt": _op("sqrt", "x"),
        **{f"unary {op}": _op(op, "x") for op in _FUNCTIONS},
        "acosh": _op("acosh", _op("+", 1, "x")),
        "power": _op("^", "x", "y"),
        "atan2": _op("atan2", "y", "x"),
        "literal": _op("*", "x", 0.1),
        "ifelse": _op("ifelse", _op("<", "x", 0.5), "y", "x"),
    }
    spelled = {f"v{k}": name for k, name in enumerate(names)}
    variables = {
        **{name: _unknown("x", default=1.0) for name in ("x", "y")},
        **{name: _unknown("x") for name in spelled},
    }
    equations = [(_d("x"), _op("-", "x")), (_d("y"), _op("-", "y"))]
    equations += [(name, names[what]) for name, what in spelled.items()]
    try:
        build = _problem(_document(variables, equations)).build
        state = np.concatenate([_X, _Y])
        found = build.observed_values([f"M.{name}" for name in spelled], 0.0, state)
    finally:
        module.config.update("jax_enable_x64", before)
    return {what: found[f"M.{name}"] for name, what in spelled.items()}


@pytest.mark.parametrize("op", _DETERMINED)
def test_a_determined_operation_on_two_numbers(operations: Any, op: str) -> None:
    np.testing.assert_array_equal(operations[f"binary {op}"], _DETERMINED[op](_X, _Y))


@pytest.mark.parametrize("op", _DETERMINED_UNARY)
def test_a_determined_operation_on_one_number(operations: Any, op: str) -> None:
    x = _X if op == "sqrt" else _Y
    np.testing.assert_array_equal(operations[f"unary {op}"], _DETERMINED_UNARY[op](x))


@pytest.mark.parametrize("op", _FUNCTIONS)
def test_an_elementary_function(operations: Any, op: str) -> None:
    _agree(operations[f"unary {op}"], _FUNCTIONS[op](_X))


def test_the_other_operations(operations: Any) -> None:
    _agree(operations["acosh"], np.arccosh(np.float32(1) + _X))
    _agree(operations["power"], np.power(_X, _Y))
    _agree(operations["atan2"], np.arctan2(_Y, _X))
    # A literal rounds to the precision of the operation, once.
    np.testing.assert_array_equal(operations["literal"], _X * np.float32(0.1))
    np.testing.assert_array_equal(operations["ifelse"], np.where(_X < np.float32(0.5), _Y, _X))


def test_every_operation_rounds_by_itself() -> None:
    """The quotients of this expression are computed in turn. Rounding only its
    result, computed in binary64, would give 1."""
    problem = _problem(str(FIXTURES / "f32_per_op_rounding.esm"))
    x = np.float32(100)
    wanted = x * ((x - np.float32(73.5)) / x) / (x - np.float32(73.5))
    assert wanted == 0.9999999403953552
    assert problem.build.observed_values(["P.y"], 0.0, problem.build.y0)["P.y"].tolist() == [wanted]


def test_exemption_subnormal_numbers_are_zero_on_the_cpu(jax: Any) -> None:
    """Documents what the ``jax`` compiler is exempt from and requires it of no
    backend: IEEE 754 keeps binary32 numbers below 2**-126, and JAX's CPU backend
    computes, compares and converts them as zeros. An operation that only moves a
    value keeps them. A change here is a change of what the specification has to say
    and not an error."""
    if jax.default_backend() != "cpu":
        pytest.skip(f"stated for the backend 'cpu' and not for '{jax.default_backend()}'")
    least = float(np.finfo(np.float32).tiny)
    # ``x`` is subnormal, and ``y`` is the least number that is not.
    expected = [
        (_op("+", "M.x", "M.x"), 0.0),  # A subnormal operand; the sum is ``least``.
        (_op("*", "M.y", 0.5), 0.0),  # A subnormal result.
        (_op("ifelse", _op(">", "M.x", 0), 1, 0), 0.0),
        (_op("ifelse", _op("==", "M.x", 0), 1, 0), 1.0),
        (_op("-", "M.x"), -least / 2),  # Moved.
        (_op("ifelse", _op(">", "M.y", 0), 1, 0), 1.0),
    ]
    variables = {name: _unknown(default=1.0) for name in ("x", "y")}
    problem = _problem(_document(variables, [(_d(v), _op("-", v)) for v in variables]))
    spec = {"name": "g", "outputs": [{"expr": expression} for expression, _ in expected]}
    kernel = esa.compile_kernels(problem, [spec])["g"]
    found = kernel([least / 2, least], [], [], 0.0, 0.1, kernel.source.default_forcing)
    assert found.tolist() == [value for _, value in expected]

    x = np.array([least / 2, least])
    widened = jax.jit(lambda v: v.astype("float64"))(x.astype(np.float32))
    narrowed = jax.jit(lambda v: v.astype("float32"))(x)
    assert (widened.tolist(), narrowed.tolist()) == ([0.0, least], [0.0, least])
    # A comparison that is compiled together with the conversion of its operand may
    # see the value from before it, so that both of these hold.
    assert jax.jit(lambda v: v.astype("float32") > 0)(x).tolist() == [True, True]
    assert jax.jit(lambda v: v.astype("float32") == 0)(x).tolist() == [True, False]


# --------------------------------------------------------------------------- #
# The types of a program
# --------------------------------------------------------------------------- #


def _reacting(
    element_type: str | None = "Float32", total: Any = None, **fields: Any
) -> dict[str, Any]:
    """A field that decays by a rate, a sum over it, and a function of the time."""
    total = total or _op(
        "faq", output_idx=[], expr=_op("index", "u", "j"), ranges={"j": {"from": "x"}}
    )
    variables = {
        "k": {"type": "parameter", "default": 0.3},
        "u": _unknown("x", default=1.1, **fields),
        "s": _unknown(),
    }
    rate = _op("*", _op("-", "k"), "u", _op("exp", _op("-", _op("/", "s", 100), "t")))
    return _document(variables, [("s", total), (_d("u"), rate)], element_type)


def _dtypes(jaxpr: Any, *, counters: bool = True) -> set[str]:
    """The types of every value in a traced program, inner programs included, but
    without ``counters`` not those of a converted integer."""
    found = {
        str(v.aval.dtype)
        for eqn in jaxpr.eqns
        if counters
        or eqn.primitive.name != "convert_element_type"
        or eqn.invars[0].aval.dtype != np.int64
        for v in eqn.outvars
    }
    for eqn in jaxpr.eqns:
        for value in eqn.params.values():
            for held in value if isinstance(value, (tuple, list)) else (value,):
                inner = getattr(held, "jaxpr", held)
                if hasattr(inner, "eqns"):
                    found |= _dtypes(inner, counters=counters)
    return found


def test_a_binary32_document_has_no_binary64_operation(jax: Any) -> None:
    program = esa.rhs_program(_problem(_reacting()))
    body = program.program.body
    for node, kind in zip(body.nodes, body.types):
        if not isinstance(node, (ReadTime, ReadStepSize)):
            assert kind.element_type != "float64", node
    u, p = np.ones(N, np.float32), esa.parameter_vector(program)
    traced = jax.make_jaxpr(program.fragment)(u, np.zeros(0, np.float32), p, np.float64(0), ())
    assert "float64" not in _dtypes(traced.jaxpr)


def test_the_inputs_and_outputs_have_the_declared_types() -> None:
    program = esa.rhs_program(_problem(_reacting()))
    p = esa.parameter_vector(program)
    assert {block.element_type for block in program.state_layout} == {"float32"}
    assert [slot.element_type for slot in program.parameters] == ["float32"]
    assert (program.state_type, program.parameter_type, p.dtype) == (
        "float32",
        "float32",
        "float32",
    )
    du = program(np.ones(N), np.zeros(0), p, 0.0, program.source.default_forcing)
    assert du.dtype == np.float32


def test_a_vector_with_a_binary64_entry_is_in_binary64() -> None:
    """Every entry is exact in it, and is rounded where it is read."""
    variables = {
        "a": _unknown(default=1.0, element_type="Float32"),
        "b": _unknown(default=1.0),
    }
    document = _document(variables, [(_d("a"), "a"), (_d("b"), "b")], None)
    program = esa.rhs_program(_problem(document))
    assert [block.element_type for block in program.state_layout] == ["float32", "float64"]
    assert program.state_type == "float64"
    du = program([0.1, 0.1], [], [], 0.0, program.source.default_forcing)
    assert du.dtype == np.float64
    assert du.tolist() == [float(np.float32(0.1)), 0.1]


def test_a_conversion_to_binary32_and_back_is_not_removed(jax: Any) -> None:
    """The compiler must keep the rounding of a value that is held in binary64."""
    x = np.random.default_rng(3).uniform(size=100)
    found = jax.jit(lambda v: v.astype("float32").astype("float64"))(x)
    np.testing.assert_array_equal(found, x.astype(np.float32).astype(float))


def test_time_crosses_in_binary64_and_is_read_in_the_precision_of_the_expression() -> None:
    document = _document({"a": _unknown(default=0.0)}, [(_d("a"), "t")])
    program = esa.rhs_program(_problem(document))
    du = program([0.0], [], [], 100000001.0, program.source.default_forcing)
    assert du.tolist() == [100000000.0]


def test_derived_programs_compute_in_the_declared_types() -> None:
    """A part of the domain, tiles, lanes, cells and kernels of one program."""
    program = esa.rhs_program(_problem(_reacting(total="t")))
    none, p, forcing = np.zeros(0), esa.parameter_vector(program), program.source.default_forcing
    u = _X
    whole = program(u, none, p, 0.0, forcing)
    cells = np.array([[3, 9, 10, 64]])
    at = cells[0] - 1
    lanes = esa.lanes(program, "cells", ["x"], capacity=4)
    found = lanes(u[at], none, p, 0.0, forcing, cells)
    assert (lanes.state_type, found.dtype) == ("float32", np.float32)
    _agree(found, whole[at])
    replaced = esa.cell_program(program, ["x"], capacity=4)(u, none, p, 0.0, forcing, cells)
    assert replaced.dtype == np.float32
    _agree(replaced[at], whole[at])
    spec = {"name": "g", "outputs": [{"expr": _op("*", "M.u", "M.k")}, {"observed": "M.s"}]}
    kernel = esa.compile_kernels(_problem(_reacting()), [spec])["g"]
    values = kernel(u, none, p, 0.0, 0.1, forcing)
    assert values.dtype == np.float32
    np.testing.assert_array_equal(values[:N], u * np.float32(0.3))
    _agree(values[N:], [u.sum()])


def _assert_in_binary32(jax: Any, program: Any, *more: Any) -> None:
    """``program`` declares binary32 at every input and output, and has no binary64
    operation. ``more`` ends the arguments of its fragment.

    A running value compares the number of its steps, an integer, in binary64. It
    computes nothing with it: that would be another value."""
    blocks = (*program.state_layout, *program.aux_layout)
    typed = (*blocks, *program.parameters, *program.forcing_slots)
    assert {held.element_type for held in typed} == {"float32"}
    p, forcing = esa.parameter_vector(program), program.source.default_forcing
    vectors = [
        np.ones(sum(int(np.prod(b.shape)) for b in layout), np.float32)
        for layout in (program.state_layout, program.aux_layout)
    ]
    traced = jax.make_jaxpr(program.fragment)(*vectors, p, np.float64(0), forcing.buffers, *more)
    assert "float64" not in _dtypes(traced.jaxpr, counters=False)
    assert "float32" in {str(v.aval.dtype) for v in traced.jaxpr.outvars}


def test_selected_operators_compute_in_binary32(jax: Any) -> None:
    """The operators of a document, each with the terms of one origin, add up to its
    whole right-hand side."""
    path = CONFORMANCE / "range_restricted_rhs" / "fixtures" / "selection_two_operator.esm"
    document = json.loads(path.read_text())
    document["domain"] = {**document.get("domain", {}), "element_type": "Float32"}
    program = esa.rhs_program(_problem(document))
    fields = global_fields(program)
    wanted = whole(program, fields)
    assert wanted.dtype == np.float32
    total = {name: np.zeros(field.shape) for name, field in fields.items()}
    operators = written_by(program)
    assert len(operators) > 1
    for origin, writes in operators.items():
        part = esa.select(program, writes=sorted(writes), terms=[origin])
        _assert_in_binary32(jax, part)
        found = whole(part, fields)
        assert found.dtype == np.float32
        add(total, part, found)
    assert_same_fields(program, packed(program.state_layout, total), wanted, BINARY32)


@pytest.mark.parametrize("periodic", [False, True])
def test_tiles_compute_in_binary32(jax: Any, periodic: bool) -> None:
    """A stencil, a running value, a sum over layers and forcing, cut along one axis."""
    document = plume(8, 3, periodic=periodic)
    document["domain"] = {"element_type": "Float32"}
    program = esa.rhs_program(_problem(document))
    decomposition = esa.Decomposition({"x": 8 if periodic else None})
    fields, forcing = global_fields(program), forced(program)
    tiles = tiled(program, decomposition, {"x": [(1, 2), (3, 5), (6, 8)]}, {"x": (1, 1)})
    for tile in tiles:
        _assert_in_binary32(jax, tile, tile.origin)
        assert evaluated(tile, fields, decomposition, forcing).dtype == np.float32
    found = reassembled(program, tiles, fields, decomposition, forcing)
    assert_same_fields(program, found, whole(program, fields, forcing), BINARY32)


def test_the_starting_state_and_the_reads_of_a_binary32_document() -> None:
    initial = esa.initial_state(_problem(_reacting(), u0={"M.u": 0.7}))
    np.testing.assert_array_equal(initial, np.full(N, np.float32(0.7)))
    found, wanted = (
        esa.element_reads(esa.rhs_program(_problem(_reacting(kind)))) for kind in ("Float32", None)
    )
    assert found.reads == wanted.reads


def test_a_kernel_that_assigns_a_value_of_another_type_is_refused() -> None:
    """Two states of different types, and a map that writes one from the other."""
    variables = {
        "a": _unknown(default=1.0, element_type="Float32"),
        "b": _unknown(default=1.0),
    }
    problem = _problem(_document(variables, [(_d("a"), "a"), (_d("b"), "b")], None))
    spec = {"name": "copy", "outputs": [{"assign": "M.a", "from": "M.b"}]}
    with pytest.raises(PrecisionError, match="mixed_element_type.*M.a.*M.b"):
        esa.compile_kernels(problem, [spec])
    spec["outputs"][0]["from"] = _op("<", "M.b", 0.5)
    kernel = esa.compile_kernels(problem, [spec])["copy"]
    found = kernel([0.1, 0.1], [], [], 0.0, 0.1, kernel.source.default_forcing)
    assert found.tolist() == [1.0, 0.1]


class _Refreshed:
    """Data that is 1 everywhere, read again at half the run."""

    time_origin = datetime.datetime(2020, 1, 1)

    def sample(self, t: float) -> np.ndarray:
        return np.ones(N)

    def refresh_times(self) -> list[datetime.datetime]:
        return [self.time_origin + datetime.timedelta(seconds=0.5)]

    def refresh(self, when: datetime.datetime) -> np.ndarray:
        return self.sample(0.5)


@pytest.mark.parametrize("fed_by_data", [False, True], ids=["array_parameter", "data"])
def test_new_values_of_a_key_that_binary32_cannot_hold_are_refused(
    jax: Any, fed_by_data: bool
) -> None:
    """``code`` is compared for equality and ``rate`` is not. 16777217 would become
    16777216 (esm-spec §11.3.3)."""
    shaped = {"type": "parameter", "shape": ["x"]}
    variables = {"code": {**shaped}, "rate": {**shaped}, "u": _unknown("x", default=1.0)}
    start = np.ones(N)
    options: dict[str, Any] = {}
    if fed_by_data:
        for name in ("code", "rate"):
            source = {"kind": "data", "source": "src", "from": {"file_variable": name}}
            variables[name]["update"] = source
        options["providers"] = {"M.code": _Refreshed(), "M.rate": _Refreshed()}
    else:
        for name in ("code", "rate"):
            variables[name]["default"] = start.tolist()
        options["runtime_array_parameters"] = True
    rate = _op("ifelse", _op("==", "code", 1), "rate", 0)
    document = _document(variables, [(_d("u"), rate)])
    document["data_sources"] = {
        "src": {"kind": "static", "source": {"url_template": "unused.parquet"}}
    }
    problem = _problem(document, **options)
    program = esa.rhs_program(problem)
    slots, default = program.forcing_slots, program.source.default_forcing
    assert [(slot.name, slot.exact) for slot in slots] == [("M.code", True), ("M.rate", False)]
    inexact = np.full(N, 16777217.0)
    build = problem.segment_seed.build if fed_by_data else problem.build
    replace = build.with_forcing if fed_by_data else build.with_parameters
    for refused in (
        lambda values: esa.forcing_from_sample(values, slots[0]),
        lambda values: esa.replace_forcing(default, 0, values),
        lambda values: esa.replace_forcing(default, 0, jax.numpy.asarray(values)),
        lambda values: esa.forcing_set(program, [values, start]),
        lambda values: replace({"M.code": values}),
    ):
        refused(start + 1)
        with pytest.raises(PrecisionError, match=r"'M\.code'") as error:
            refused(inexact)
        assert error.value.code == "key_precision_insufficient"
    # Any other input is rounded.
    held = esa.replace_forcing(default, 1, inexact)
    assert set(held.buffers[1].tolist()) == {16777216.0}
    replace({"M.rate": inexact})


@pytest.mark.parametrize("where", ["array", "scalar", "literal"])
@pytest.mark.parametrize("by_document", [False, True])
def test_a_key_of_a_kernel_alone_must_be_exact(jax: Any, where: str, by_document: bool) -> None:
    """The document reads ``code`` as a number and the kernel compares it.
    16777217 would become 16777216, and equal to ``other``."""
    kind = {} if by_document else {"element_type": "Float32"}

    def compile_with(value: float) -> Any:
        variables = {"u": _unknown("x", default=1.0, **kind)}
        equations = [(_d("u"), "code")]
        if where == "literal":
            variables["code"] = _unknown(**kind)
            equations.append(("code", _op("const", value=value)))
        else:
            variables["code"] = {"type": "parameter", "default": value, **kind}
            if where == "array":
                variables["code"].update(shape=["x"], default=[value] * N)
        document = _document(variables, equations, "Float32" if by_document else None)
        test = _op("ifelse", _op("==", _op("+", "M.code", 1), 16777217), 1, 0)
        problem = _problem(document)
        # As a number it may be rounded.
        esa.compile_kernels(problem, [{"name": "g", "outputs": [{"observed": "M.code"}]}])
        return esa.compile_kernels(problem, [{"name": "g", "outputs": [{"expr": test}]}])["g"]

    compile_with(5.0)
    with pytest.raises(PrecisionError, match=r"'M\.code'.*16777217") as error:
        compile_with(16777217.0)
    assert error.value.code == "key_precision_insufficient"


def test_an_input_that_only_a_kernel_uses_as_a_key_is_refused(jax: Any) -> None:
    """Its data can be replaced later, when nothing would check it."""
    shaped = {"type": "parameter", "shape": ["x"], "default": 1.0, "element_type": "Float32"}
    variables = {"u": _unknown("x", default=1.0, element_type="Float32"), "code": shaped}
    problem = _problem(
        _document(variables, [(_d("u"), "code")], None), runtime_array_parameters=True
    )
    test = _op("ifelse", _op("==", "M.code", 1), 1, 0)
    with pytest.raises(PrecisionError, match=r"kernel 'g' .*'M\.code'") as error:
        esa.compile_kernels(problem, [{"name": "g", "outputs": [{"expr": test}]}])
    assert error.value.code == "key_precision_insufficient"


def _beyond(name: str) -> dict[str, Any]:
    """``name`` read at a subscript that passes 2**24 on its way to 1."""
    last = _op("min", _op("*", "j", 200000), 1)
    return _op("faq", output_idx=[], expr=_op("index", name, last), ranges={"j": [1, 100]})


@pytest.mark.parametrize(
    "output",
    [
        {"expr": _beyond("M.u")},
        {"assign": "M.a", "from": _beyond("M.u")},
        {"expr": _op("ifelse", _op("<", _beyond("M.u"), 1), 1, 0)},
    ],
    ids=["value", "map", "comparison"],
)
@pytest.mark.parametrize("by_document", [False, True])
def test_a_kernel_with_a_subscript_binary32_cannot_count_to_is_refused(
    output: dict[str, Any], by_document: bool
) -> None:
    kind = {} if by_document else {"element_type": "Float32"}
    variables = {"u": _unknown("x", default=1.0, **kind), "a": _unknown(default=1.0, **kind)}
    equations = [(_d("u"), _op("-", "u")), (_d("a"), _op("-", "a"))]
    specs = [{"name": "g", "outputs": [output]}]
    problem = _problem(_document(variables, equations, "Float32" if by_document else None))
    with pytest.raises(PrecisionError, match="index expression") as error:
        esa.compile_kernels(problem, specs)
    assert error.value.code == "float32_unsupported"
    # The same kernel of a binary64 document counts exactly.
    esa.compile_kernels(_problem(_without_binary32(_document(variables, equations, None))), specs)


# --------------------------------------------------------------------------- #
# Documents with both precisions
# --------------------------------------------------------------------------- #


def _without_binary32(document: Any) -> Any:
    if isinstance(document, dict):
        return {
            key: "Float64" if key == "element_type" else _without_binary32(value)
            for key, value in document.items()
        }
    return [_without_binary32(v) for v in document] if isinstance(document, list) else document


def test_both_precisions_in_one_document() -> None:
    """Another compiler evaluates binary64 alone, so the reference is the document
    with every variable in it. The keys of the binary64 variable stay exact."""
    path = (
        REPOSITORY / "tests" / "fixtures" / "element_type" / "float32_state_float64_neighbour.esm"
    )
    document = json.loads(path.read_text())
    found = esa.solve(_problem(document), reltol=1e-6, abstol=1e-9)
    twin = esa.esm_problem(_without_binary32(document), (0.0, 1.0), compiler="native")
    wanted = esa.solve(twin, reltol=1e-9, abstol=1e-12)
    assert found.retcode == wanted.retcode == esa.ReturnCode.Success
    assert found.precision.state == "mixed"
    _agree(found["MixedPrecision.x"][:, -1], wanted["MixedPrecision.x"][:, -1], TRAJECTORY)
    _agree(found["MixedPrecision.y"][:, -1], wanted["MixedPrecision.y"][:, -1], TRAJECTORY)


def test_a_comparison_is_made_in_the_precision_of_its_operands() -> None:
    """16777217 and 16777216 are one number in binary32. The flag is exact, so a
    binary32 variable may hold it."""
    variables = {
        "x": _unknown(default=1.0, element_type="Float32"),
        "key": {"type": "parameter", "default": 16777217.0},
        "other": {"type": "parameter", "default": 16777216.0},
        "same": _unknown(element_type="Float32"),
    }
    equations = [(_d("x"), _op("*", "x", "same")), ("same", _op("==", "key", "other"))]
    problem = _problem(_document(variables, equations, None))
    assert problem.build.observed_at("M.same", 0.0, problem.build.y0) == 0.0


# --------------------------------------------------------------------------- #
# Integration
# --------------------------------------------------------------------------- #

VANISHING = str(CONFORMANCE / "precision_integration" / "vanishing_increment.esm")
METHODS = ["RK23", "RK45", "DOP853", "Radau", "BDF", "LSODA"]


@pytest.mark.parametrize("method", METHODS)
def test_an_increment_below_the_precision_of_the_state_vanishes(method: str) -> None:
    """``x`` is exactly 1 at every step. A state that is carried in binary64 and
    rounded in the output reaches about 1.000001."""
    solution = esa.solve(_problem(VANISHING, (0.0, 100.0)), alg=method)
    assert solution.retcode == esa.ReturnCode.Success, solution.message
    assert set(solution["M.x"].tolist()) == {1.0}


@pytest.mark.parametrize("method", METHODS)
def test_every_accepted_step_is_stored_in_binary32(method: str) -> None:
    integrator = esa.init(_problem(_reacting()), alg=method)
    for _, u in integrator:
        np.testing.assert_array_equal(u, u.astype(np.float32))
    solution = integrator.solution()
    assert solution.retcode == esa.ReturnCode.Success
    assert solution.precision == esa.solve(_problem(_reacting())).precision
    assert (solution.precision.state, solution.precision.time) == ("Float32", "Float64")


@pytest.mark.parametrize("method", METHODS)
def test_a_binary32_state_follows_the_binary64_one(method: str) -> None:
    times = [0.0, 0.3, 1.0]
    options: dict[str, Any] = {"saveat": times, "abstol": 1e-9}
    found = esa.solve(_problem(_reacting()), alg=method, reltol=1e-6, **options)
    twin = esa.esm_problem(_reacting(None), (0.0, 1.0), compiler="native")
    wanted = esa.solve(twin, reltol=1e-9, **options)
    np.testing.assert_array_equal(found["M.u"], found["M.u"].astype(np.float32))
    _agree(found["M.u"], wanted["M.u"], TRAJECTORY)


def test_a_tolerance_below_the_precision_of_the_state_is_refused() -> None:
    below = FLOAT32_RELTOL_FLOOR / 2
    problem = _problem(_reacting())
    for run in (esa.solve, esa.init):
        with pytest.raises(PrecisionError, match="`reltol` of the call") as error:
            run(problem, reltol=below)
        assert error.value.code == "tolerance_below_working_precision"
    declared = _problem({**_reacting(), "solver": {"reltol": below}})
    with pytest.raises(PrecisionError, match="`solver.reltol`"):
        esa.solve(declared)
    # A binary64 state has no such limit, whatever its parameters are.
    esa.solve(_problem(_reacting(None)), reltol=below)


def test_the_initial_state_is_rounded() -> None:
    problem = _problem(_reacting(), u0={"M.u": 0.7})
    assert set(problem.build.y0.tolist()) == {float(np.float32(0.7))}


# --------------------------------------------------------------------------- #
# A recurrence
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("by_document", [False, True])
@pytest.mark.parametrize("compiler", ["native", "jax"])
def test_a_recurrence_rounds_each_cell_once(compiler: str, by_document: bool) -> None:
    """Each cell adds a tenth to the one before it, both rounded first."""
    path = REPOSITORY / "tests" / "fixtures" / "recurrence" / "06_recurrence_float32_state.esm"
    document = json.loads(path.read_text())
    (model,) = document["models"].values()
    if by_document:
        assert model["variables"]["s"].pop("element_type") == "Float32"
        document["domain"] = {**document.get("domain", {}), "element_type": "Float32"}
    problem = esa.esm_problem(document, (0.0, 1.0), compiler=compiler)
    solution = esa.solve(problem)
    found = solution["RecurrenceFloat32State.s"][:, -1]
    np.testing.assert_array_equal(found, found.astype(np.float32))
    wanted = [np.float32(0.1)]
    while len(wanted) < len(found):
        wanted.append(wanted[-1] + np.float32(0.1))
    if compiler == "jax":
        np.testing.assert_array_equal(found, wanted)
    else:
        _agree(found, wanted)


# --------------------------------------------------------------------------- #
# Fixtures shared with other bindings
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    ("fixture", "code", "named"),
    [
        ("f32_flat_offset_subscript", "float32_unsupported", "index expression"),
        ("f32_per_variable_offset_subscript", "float32_unsupported", "index expression"),
        ("f32_key_not_representable", "key_precision_insufficient", "sccA"),
        ("f32_key_through_arithmetic", "key_precision_insufficient", "sccA"),
        ("f32_mixed_element_types", "mixed_element_type", r"M\.quant.*M\.key"),
    ],
)
def test_a_document_that_cannot_be_evaluated_is_refused(
    fixture: str, code: str, named: str
) -> None:
    with pytest.raises(PrecisionError, match=named) as error:
        _problem(str(FIXTURES / f"{fixture}.esm"))
    assert error.value.code == code


@pytest.mark.parametrize(
    "fixture",
    [
        "f32_key_name_in_other_model",
        "f32_per_op_rounding",
        "f32_per_variable_element_type",
        "f64_per_op_rounding",
    ],
)
def test_the_inline_tests_of_a_fixture_pass(fixture: str) -> None:
    results = run_inline_tests(str(FIXTURES / f"{fixture}.esm"), compiler="jax")
    assert results
    assert [r for r in results if not r.passed] == []


def test_a_mounted_component_keeps_its_precision() -> None:
    directory = CONFORMANCE / "mount_element_type"
    expected = json.loads((directory / "expected.json").read_text())
    for fixture, code in expected["build_errors"].items():
        with pytest.raises(PrecisionError) as error:
            _problem(str(directory / fixture))
        assert error.value.code == code
    for fixture, values in expected["values"].items():
        solution = esa.solve(_problem(str(directory / fixture)))
        for name, value in values.items():
            assert np.ravel(solution[name])[-1] == value, (fixture, name)
