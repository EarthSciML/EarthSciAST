"""The array program and the ``jax`` compiler on documents of elementwise
arithmetic, maps over output axes and reads of whole blocks."""

from __future__ import annotations

import copy
import json
import subprocess
import sys

import numpy as np
import pytest
from conftest import CONFORMANCE_DIR, FIXTURES_ROOT

from earthsci_ast import esm_problem, load_path, load_string
from earthsci_ast.array_program import Builder, ProgramError, WholeDomain, show, verify
from earthsci_ast.array_program.nodes import (
    Binary,
    InputSignature,
    Output,
    ParameterSlot,
    ReadParameter,
    StateBlock,
    Sweep,
    ValueType,
)
from earthsci_ast.compiler import CompilerRefusedRuleError, CompilerUnavailableError
from earthsci_ast.jax_compiler import runtime
from earthsci_ast.simulation_array import evaluate_rhs

MANIFEST = json.loads((CONFORMANCE_DIR / "compiled_rhs" / "manifest.json").read_text())


@pytest.fixture
def jax():
    """JAX in 64-bit mode, with the setting put back afterwards."""
    module = pytest.importorskip("jax")
    before = module.config.jax_enable_x64
    module.config.update("jax_enable_x64", True)
    yield module
    module.config.update("jax_enable_x64", before)


@pytest.fixture
def compilations(jax):
    """The duration of every compilation JAX does, as it does them."""
    done: list[float] = []

    def listen(event: str, duration: float, **_: object) -> None:
        if event == "/jax/core/compile/backend_compile_duration":
            done.append(duration)

    jax.monitoring.register_event_duration_secs_listener(listen)
    yield done
    jax.monitoring.unregister_event_duration_listener(listen)


def _index(name: str, *subscripts: object) -> dict:
    return {"op": "index", "args": [name, *subscripts]}


def _faq(expr: object, *symbols: str) -> dict:
    sets = {"i": "x", "j": "y"}
    return {
        "op": "faq",
        "output_idx": list(symbols),
        "args": [],
        "ranges": {s: {"from": sets[s]} for s in symbols},
        "expr": expr,
    }


def _decay_document(rhs: object = None) -> dict:
    """``D(u[i]) = k * u[i]`` over four cells, or another right-hand side."""
    return {
        "esm": "1.1.0",
        "metadata": {"name": "Decay"},
        "index_sets": {
            "x": {"kind": "interval", "size": 4},
            "y": {"kind": "interval", "size": 3},
        },
        "models": {
            "M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["x"], "default": 1.0},
                    "w": {"type": "unknown", "shape": ["x", "y"], "default": 2.0},
                    "k": {"type": "parameter", "default": -0.3},
                },
                "equations": [
                    {
                        "lhs": _faq({"op": "D", "args": [_index("u", "i")], "wrt": "t"}, "i"),
                        "rhs": rhs or _faq({"op": "*", "args": ["k", _index("u", "i")]}, "i"),
                    },
                    {
                        "lhs": {"op": "D", "args": ["w"], "wrt": "t"},
                        "rhs": _faq({"op": "*", "args": [2.0, _index("w", "i", "j")]}, "i", "j"),
                    },
                ],
            }
        },
    }


def _problem(document: dict, compiler: str = "jax", **options: object):
    return esm_problem(load_string(json.dumps(document)), (0.0, 1.0), compiler=compiler, **options)


def _state(size: int) -> np.ndarray:
    return np.random.default_rng(7).uniform(0.1, 2.0, size)


# --------------------------------------------------------------------------- #
# Agreement with the NumPy compiler
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    "fixture_id",
    ["units_registry_grammar", "mount_rename_atm_column", "mount_rename_soil_column"],
)
def test_jax_agrees_with_native_at_the_probe_states(jax, fixture_id: str) -> None:
    # Each derivative is one or two correctly rounded operations, which no
    # rewrite or merged rounding can change, so the bits must be equal.
    fixture = next(f for f in MANIFEST["fixtures"] if f["id"] == fixture_id)
    document = load_path(str(FIXTURES_ROOT / fixture["path"]))
    for probe in fixture["rhs_probes"]:
        found, expected = (
            evaluate_rhs(document, probe["state"], probe["t"], compiler=compiler)
            for compiler in ("jax", "native")
        )
        assert found == expected
        assert len(found) == len(fixture["state_order"])


@pytest.mark.parametrize(
    "body",
    [
        pytest.param({"op": "*", "args": ["k", _index("u", "i")]}, id="same cell"),
        pytest.param(_index("u", {"op": "-", "args": [5, "i"]}), id="reversed"),
        pytest.param({"op": "/", "args": [_index("u", 2), _index("u", "i")]}, id="one cell"),
        pytest.param(_index("w", "i", 3), id="one column"),
        pytest.param(
            {"op": "atan2", "args": [{"op": "sqrt", "args": [_index("u", "i")]}, "t"]},
            id="functions",
        ),
    ],
)
def test_reads_of_one_block_agree_with_native(jax, body: dict) -> None:
    document = _decay_document(_faq(body, "i"))
    y = _state(16)
    found, expected = (
        _problem(document, compiler).build.rhs_function(0.4, y) for compiler in ("jax", "native")
    )
    # Four units in the last place, for the arctangent.
    np.testing.assert_allclose(found, expected, rtol=1e-15, atol=0.0)


def test_equations_can_write_one_cell_each(jax) -> None:
    document = _decay_document()
    equations = document["models"]["M"]["equations"]
    equations[:1] = [
        {
            "lhs": {"op": "D", "args": [_index("u", cell)], "wrt": "t"},
            "rhs": {"op": "*", "args": ["k", cell, _index("u", 5 - cell)]},
        }
        for cell in (1, 2, 3, 4)
    ]
    y = _state(16)
    found, expected = (
        _problem(document, compiler).build.rhs_function(0.0, y) for compiler in ("jax", "native")
    )
    np.testing.assert_array_equal(found, expected)


def test_observeds_are_computed_on_request(jax) -> None:
    path = str(FIXTURES_ROOT / "valid" / "units_registry_grammar.esm")
    build = esm_problem(path, (0.0, 1.0), compiler="jax").build
    names = ["UnitsRegistryGrammar.wave_speed", "UnitsRegistryGrammar.bearing_is_an_angle"]
    values = build.observed_values(names, 0.0, build.y0)
    assert values[names[0]] == 2.0
    assert values[names[1]] == pytest.approx(np.arctan2(3.0, 4.0), rel=1e-15)


# --------------------------------------------------------------------------- #
# The builder
# --------------------------------------------------------------------------- #


def _two_parameters() -> tuple[Builder, int, int]:
    builder = Builder()
    return builder, builder.add(ReadParameter(0)), builder.add(ReadParameter(1))


def _finish(builder: Builder, *values: int):
    outputs = []
    for k, value in enumerate(values):
        box = tuple((0, n) for n in builder.shape_of(value))
        outputs.append(Output("observed", f"o{k}", value, box))
    slots = (ParameterSlot("a", 1.0), ParameterSlot("b", None))
    program = builder.finish(WholeDomain(), InputSignature(parameters=slots), outputs)
    verify(program)
    return program


def test_an_expression_used_twice_is_one_node() -> None:
    builder, a, b = _two_parameters()
    assert builder.binary("add", a, b) == builder.binary("add", a, b)
    assert builder.constant(2.0) == builder.constant(2.0)


def test_only_identical_operations_are_merged() -> None:
    builder, a, b = _two_parameters()
    assert builder.binary("add", a, b) != builder.binary("add", b, a)
    assert builder.binary("add", a, b) != builder.binary("subtract", a, b)
    # The two zeros are different numbers here, and so are the two precisions.
    assert builder.constant(0.0) != builder.constant(-0.0)
    assert builder.constant(1.0) != builder.constant(1.0, "float32")


def test_a_repeated_expression_of_a_document_is_one_node(jax) -> None:
    product = {"op": "*", "args": ["k", _index("u", "i")]}
    program = _problem(
        _decay_document(_faq({"op": "+", "args": [product, copy.deepcopy(product)]}, "i"))
    ).build.program
    products = [n for n in program.body.nodes if isinstance(n, Binary) and n.op == "multiply"]
    assert len(products) == 2  # one for `u` and one for `w`


def test_finishing_drops_what_no_output_reads() -> None:
    builder, a, b = _two_parameters()
    builder.binary("divide", a, builder.constant(3.0))
    program = _finish(builder, builder.unary("sqrt", b))
    assert [type(n).__name__ for n in program.body.nodes] == ["ReadParameter", "Unary"]
    assert program.constants == ()


def test_a_loop_body_captures_the_values_it_reads() -> None:
    builder, a, _ = _two_parameters()
    seed = builder.constant(np.zeros(3))
    outer = builder.binary("add", a, a)
    with builder.subblock([ValueType((), "int64"), ValueType((3,))]) as body:
        assert body.binary("add", a, a) == outer
        # A constant is repeated inside, where an emitter can see it.
        half = body.constant(0.5)
        _, carried = body.own
        block = body.close([body.binary("add", body.binary("multiply", carried, half), outer)])
    assert block.captures == (outer,)
    program = _finish(builder, builder.add(Sweep(4, (seed,), block, 0)))
    assert program.body.type_of(program.outputs[0].value).shape == (3,)
    assert "= outer %" in show(program)


def test_a_malformed_node_is_an_internal_error() -> None:
    builder = Builder()
    x, y = builder.constant(np.zeros(3)), builder.constant(np.zeros(4))
    with pytest.raises(ProgramError, match="shapes"):
        builder.binary("add", x, y)


def test_equal_programs_have_equal_signatures() -> None:
    def signature(value: float, *, unread: bool = False, swapped: bool = False) -> str:
        builder, a, b = _two_parameters()
        if unread:
            builder.unary("exp", builder.constant(9.0))
        scaled = builder.binary("multiply", a, builder.constant(value))
        operands = (b, scaled) if swapped else (scaled, b)
        return _finish(builder, builder.binary("add", *operands)).signature

    assert signature(2.0) == signature(2.0) == signature(2.0, unread=True)
    assert len({signature(2.0), signature(3.0), signature(2.0, swapped=True)}) == 3


def test_the_signature_of_a_document_follows_its_equations(jax) -> None:
    def signature(document: dict, **options: object) -> str:
        return _problem(document, **options).build.program.signature

    base = signature(_decay_document())
    assert signature(_decay_document()) == base
    # A parameter's value is an argument of the program, not a part of it.
    assert signature(_decay_document(), p={"M.k": 5.0}) == base
    assert signature(_decay_document(_faq(_index("u", "i"), "i"))) != base


def test_the_neutral_package_does_not_import_jax() -> None:
    script = (
        "import sys, pkgutil, importlib, earthsci_ast.array_program as package\n"
        "for m in pkgutil.iter_modules(package.__path__):\n"
        "    importlib.import_module(f'{package.__name__}.{m.name}')\n"
        "import earthsci_ast.jax_compiler, earthsci_ast.problem\n"
        "sys.exit(' '.join(m for m in sys.modules if m.split('.')[0] in ('jax', 'jaxlib')) or None)\n"
    )
    result = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True)
    assert result.returncode == 0, result.stderr


# --------------------------------------------------------------------------- #
# Refusals
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    ("body", "reason"),
    [
        ({"op": "exp", "args": [_index("u", "i")]}, "the operator 'exp'"),
        (_index("u", {"op": "+", "args": ["i", 1]}), "outside axis 1"),
    ],
)
def test_what_cannot_be_lowered_is_refused_at_construction(jax, body: dict, reason: str) -> None:
    with pytest.raises(CompilerRefusedRuleError, match=reason) as excinfo:
        _problem(_decay_document(_faq(body, "i")))
    assert excinfo.value.code == "compiler_refused_rule"
    assert excinfo.value.compiler == "jax"
    assert excinfo.value.rule == "equation D(M.u)"


def test_an_observed_no_derivative_reads_is_refused_at_construction(jax) -> None:
    document = _decay_document()
    model = document["models"]["M"]
    model["variables"]["growth"] = {"type": "unknown"}
    model["equations"].append({"lhs": "growth", "rhs": {"op": "exp", "args": ["k"]}})
    with pytest.raises(CompilerRefusedRuleError, match="'exp'") as excinfo:
        _problem(document)
    assert excinfo.value.rule == "observed M.growth"


def test_construction_needs_64_bit_mode(jax) -> None:
    jax.config.update("jax_enable_x64", False)
    with pytest.raises(CompilerUnavailableError, match="jax_enable_x64") as excinfo:
        _problem(_decay_document())
    assert excinfo.value.code == "compiler_unavailable"


def test_construction_names_the_versions_it_needs(monkeypatch) -> None:
    monkeypatch.setattr(runtime, "MINIMUM_PYTHON", (99, 0))
    with pytest.raises(CompilerUnavailableError, match="Python 99.0 or newer"):
        runtime.require_jax()


def test_construction_names_the_extra_when_jax_is_missing(monkeypatch) -> None:
    monkeypatch.setattr(runtime, "MINIMUM_PYTHON", (3, 0))
    monkeypatch.setitem(sys.modules, "jax", None)
    with pytest.raises(CompilerUnavailableError, match=r"earthsci-ast\[jax\]"):
        runtime.require_jax()


# --------------------------------------------------------------------------- #
# The compiled function
# --------------------------------------------------------------------------- #


def test_a_new_parameter_value_compiles_nothing(jax, compilations: list[float]) -> None:
    build = _problem(_decay_document()).build
    y = _state(16)
    first = build.rhs_function(0.0, y)
    assert compilations
    compilations.clear()
    changed = build.with_parameters({"M.k": 0.7})
    np.testing.assert_array_equal(changed.rhs_function(0.0, y)[:4], 0.7 * y[:4])
    np.testing.assert_array_equal(build.rhs_function(0.0, y), first)
    assert compilations == []


def test_remake_uses_the_same_compiler(jax) -> None:
    from earthsci_ast import remake

    changed = remake(_problem(_decay_document()), p={"M.k": 0.7})
    y = _state(16)
    np.testing.assert_array_equal(changed.build.rhs_function(0.0, y)[:4], 0.7 * y[:4])


def test_a_fragment_gives_the_same_bits_inside_a_callers_program(jax) -> None:
    from earthsci_ast.jax_compiler.emit import emit

    quotient = {"op": "/", "args": [{"op": "sqrt", "args": [_index("u", "i")]}, 3.7]}
    program = _problem(_decay_document(_faq(quotient, "i"))).build.program
    fragment = emit(program)
    states = np.random.default_rng(3).uniform(0.1, 2.0, (5, 16))
    rest = (np.zeros(0), np.array([-0.3]), 0.0, ())
    compiled = jax.jit(fragment)
    alone = np.stack([compiled(u, *rest).value for u in states])

    @jax.jit
    def inside_jit(u):
        return fragment(u * 1.0, *rest).value

    @jax.jit
    def inside_scan(all_states):
        return jax.lax.scan(lambda _, u: (None, fragment(u, *rest).value), None, all_states)[1]

    np.testing.assert_array_equal(np.stack([inside_jit(u) for u in states]), alone)
    np.testing.assert_array_equal(inside_scan(states), alone)
    batched = jax.jit(jax.vmap(lambda u: fragment(u, *rest).value))
    np.testing.assert_array_equal(batched(states), alone)


def test_derivative_blocks_match_the_vector(jax) -> None:
    from earthsci_ast.jax_compiler.emit import emit

    build = _problem(_decay_document()).build
    fragment = emit(build.program)
    arguments = (_state(16), np.zeros(0), np.array([-0.3]), 0.0, ())
    blocks, _ = fragment.blocks(*arguments)
    assert [(b.name, b.offset, b.length) for b in blocks] == [("M.u", 0, 4), ("M.w", 4, 12)]
    np.testing.assert_array_equal(
        np.concatenate([b.value for b in blocks]), fragment(*arguments).value
    )


def test_a_block_is_read_in_logical_axis_order_from_either_layout(jax) -> None:
    from earthsci_ast.array_program.names import state_blocks
    from earthsci_ast.jax_compiler.layout import (
        derivative_blocks,
        pack_derivative,
        unpack_block,
    )

    vector = np.arange(10.0)
    shapes = {"b": (2, 3), "a": (3,), "s": ()}
    problem = state_blocks(["b", "a", "s"], shapes, "problem")
    public = state_blocks(["b", "a", "s"], shapes, "public")
    assert problem[0] == StateBlock("b", (2, 3), 0, (3, 1))
    assert [(b.name, b.offset) for b in public] == [("s", 0), ("a", 1), ("b", 4)]
    np.testing.assert_array_equal(unpack_block(vector, problem[0]), vector[:6].reshape(2, 3))
    np.testing.assert_array_equal(
        unpack_block(vector, public[2]), vector[4:].reshape((2, 3), order="F")
    )
    for blocks in (problem, public):
        pieces = [(b.name, tuple((0, n) for n in b.shape), unpack_block(vector, b)) for b in blocks]
        np.testing.assert_array_equal(pack_derivative(derivative_blocks(blocks, pieces)), vector)
