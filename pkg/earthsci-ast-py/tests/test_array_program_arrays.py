"""Scalar operators, reads and array operators of the array program."""

from __future__ import annotations

import json

import numpy as np
import pytest
from array_program_helpers import (
    ALGEBRAIC,
    REDUCTION,
    TRANSCENDENTAL,
    assert_agrees_with_native,
    assert_field,
    document,
    faq,
    index,
    node_count,
    observed,
    op,
    problem,
    state,
)
from conftest import CONFORMANCE_DIR, FIXTURES_ROOT

from earthsci_ast import esm_problem
from earthsci_ast import op_registry
from earthsci_ast.array_program.expressions import LOWERERS
from earthsci_ast.cli.compiled_rhs_adapter import run_fixture
from earthsci_ast.cli.inline_tests_adapter import fixture_path
from earthsci_ast.compiler import CompilerRefusedRuleError
from earthsci_ast.simulation_array import observed_at_state

pytestmark = pytest.mark.usefixtures("jax")

#: Operators that no lowerer handles, and what does with them instead.
NOT_LOWERED = {
    "=": "the sign of an equation",
    "D": "the left-hand side of an equation",
    "ic": "the left-hand side of an equation",
    "enum": "resolved when a document is loaded",
    "apply_operator": "expanded when a document is loaded",
    "distinct": "a form of an index set",
    "join": "a field of a reduction",
}


def test_every_operator_has_a_lowerer_or_a_reason_not_to() -> None:
    known = {*op_registry.OPS, *op_registry.scalar_fn_names()}
    assert set(LOWERERS) <= known
    assert known - set(LOWERERS) == set(NOT_LOWERED)


# --------------------------------------------------------------------------- #
# Conformance fixtures
# --------------------------------------------------------------------------- #

COMPILED_RHS = json.loads((CONFORMANCE_DIR / "compiled_rhs" / "manifest.json").read_text())
#: Fixtures whose construction needs an initial-condition equation or a recurrence.
ELSEWHERE = {
    "pde_inline_observed_indexed_lhs",
    "pde_inline_observed_state_dependent",
    "recurrence_ladder_rhs",
    "recurrence_thomas_rhs",
}
CLASS_TOLERANCE = {
    "algebraic": ALGEBRAIC,
    "transcendental": TRANSCENDENTAL,
    "reduction": REDUCTION,
}


@pytest.mark.parametrize(
    "fixture",
    [pytest.param(f, id=f["id"]) for f in COMPILED_RHS["fixtures"] if f["id"] not in ELSEWHERE],
)
def test_compiled_right_hand_sides_agree_with_native(fixture: dict) -> None:
    # The tolerance of the fixture's own class.
    tolerance = CLASS_TOLERANCE[fixture["tolerance_class"]]
    found, expected = (
        run_fixture(fixture, FIXTURES_ROOT, compiler)["rhs"] for compiler in ("jax", "native")
    )
    assert found.keys() == expected.keys()
    for probe, derivative in expected.items():
        assert found[probe].keys() == derivative.keys()
        assert_field(list(found[probe].values()), list(derivative.values()), tolerance, probe)


@pytest.mark.parametrize(
    "name", ["pde_inline_observed_indexed_lhs", "pde_inline_observed_state_dependent"]
)
def test_equations_beside_an_initial_condition_equation(name: str) -> None:
    # Correctly rounded sums and products. The initial conditions are left out:
    # the state is given.
    fixture = next(f for f in COMPILED_RHS["fixtures"] if f["id"] == name)
    given = json.loads((FIXTURES_ROOT / fixture["path"]).read_text())
    for model in given["models"].values():
        model.pop("tests", None)
        model["equations"] = [
            e for e in model["equations"] if not (isinstance(e["lhs"], dict) and _is_ic(e["lhs"]))
        ]
        for variable in model["variables"].values():
            if variable["type"] == "unknown":
                variable.setdefault("default", 1.0)
    built = {compiler: problem(given, compiler).build for compiler in ("jax", "native")}
    y = np.random.default_rng(3).uniform(0.1, 2.0, built["native"].total_size)
    for t in (0.0, 0.75):
        found, expected = (built[c].rhs_function(t, y) for c in ("jax", "native"))
        assert_field(found, expected, ALGEBRAIC)


def _is_ic(e: dict) -> bool:
    return e.get("op") == "ic" or (isinstance(e.get("expr"), dict) and _is_ic(e["expr"]))


#: Tiers whose golden values are pinned to the bit hold only sums, products,
#: quotients and comparisons, so they get the algebraic tolerance.
INLINE_TIERS = {
    "array_expression_forms": TRANSCENDENTAL,
    "broadcast_alignment": TRANSCENDENTAL,
    "faq_pointwise_filter": TRANSCENDENTAL,
    "faq_stepped_ranges": TRANSCENDENTAL,
    "scalar_operator_semantics": TRANSCENDENTAL,
    "bool_and_or_reductions": 0.0,
    "datetime_templates": ALGEBRAIC,
    "interp_templates": ALGEBRAIC,
    "template_array_args": ALGEBRAIC,
}
#: Needs the table of a join.
WITH_A_JOIN = {"stepped_join_keys"}


def _inline_fixtures() -> list:
    found = []
    for tier in INLINE_TIERS:
        path = CONFORMANCE_DIR / tier / "manifest.json"
        for fixture in json.loads(path.read_text())["fixtures"]:
            if fixture["id"] not in WITH_A_JOIN:
                found.append(pytest.param(tier, path, fixture, id=f"{tier}-{fixture['id']}"))
    return found


@pytest.mark.parametrize(("tier", "manifest", "fixture"), _inline_fixtures())
def test_inline_test_documents_agree_with_native(tier: str, manifest, fixture: dict) -> None:
    """Every observed and every derivative, at the start of each inline test and
    at another state and time. A document ``native`` rejects is rejected alike."""
    path = fixture_path(manifest, fixture)
    model = json.loads(path.read_text())["models"][fixture["model"]]
    rng = np.random.default_rng(5)
    for test in model["tests"]:
        start, end = test["time_span"]["start"], test["time_span"]["end"]
        built, errors = {}, {}
        for compiler in ("jax", "native"):
            try:
                built[compiler] = esm_problem(
                    str(path),
                    (start, end),
                    model_name=fixture["model"],
                    p=test.get("parameter_overrides") or {},
                    u0=test.get("initial_conditions") or {},
                    compiler=compiler,
                )
            except CompilerRefusedRuleError:
                raise
            except Exception as error:
                errors[compiler] = str(error)
        assert errors.get("jax") == errors.get("native")
        if errors:
            continue
        jax_build, native = built["jax"].build, built["native"].build
        names = [
            name
            for name, _ in native.ordered_observed
            # XLA on CPU reads the smallest negative number as zero.
            if not (tier == "datetime_templates" and name.endswith("frac_epoch_below_ulp"))
        ]
        y0 = native.y0
        for t, y in ((start, y0), (end, y0 * rng.uniform(0.5, 1.5, y0.shape))):
            values = jax_build.observed_values(names, t, y)
            for name in names:
                expected = observed_at_state(native, built["native"].flat, name, t, y)
                assert_field(values[name], expected, INLINE_TIERS[tier], name)
            assert_field(
                jax_build.rhs_function(t, y), native.rhs_function(t, y), INLINE_TIERS[tier]
            )


def test_run_time_subscripts_round_half_away_from_zero() -> None:
    """Against the golden values, since ``native`` rounds a half to even. Every
    value is a copy of an element, so it is exact."""
    tier = CONFORMANCE_DIR / "runtime_gather_rounding"
    built = esm_problem(
        str(tier / "fixtures" / "runtime_gather_rounding.esm"), (0.0, 1.0), compiler="jax"
    )
    golden = json.loads((tier / "golden" / "runtime_gather_rounding.json").read_text())
    states = dict(zip(built.build.elem_names, built.build.rhs_function(0.0, built.build.y0)))
    for assertion in golden["assertions"]:
        name = assertion["variable"]
        if f"M.{name}" in states:
            # Each of these states starts at 0 and has a gather as its derivative.
            assert states[f"M.{name}"] == assertion["actual"] == 0.0
        else:
            assert observed(built, name) == assertion["actual"]


# --------------------------------------------------------------------------- #
# Operators, against the NumPy compiler
# --------------------------------------------------------------------------- #

X = {"i": "x"}
XY = {"i": "x", "j": "y"}
MATRIX = {"op": "const", "args": [], "value": [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0], [7.0, 8.0]]}
PRODUCT = faq(op("*", index("u", "i"), index("w", "i", "j")), ["i", "j"], XY)


def u(subscript: object) -> dict:
    return index("u", subscript)


def makearray(regions: list, values: list, **fields: object) -> dict:
    return op("makearray", regions=regions, values=values, **fields)


CASES = {
    "chain in order": (["x"], op("+", 1e16, "u", -1e16, "s")),
    "power": (["x"], op("^", "u", op("neg", "s"))),
    "extrema of several": (["x"], op("min", op("max", "u", 1.0, "s"), 1.5, op("*", "u", "u"))),
    "choice": (["x"], op("ifelse", op(">", "u", 1.0), op("sqrt", "u"), op("neg", "u"))),
    "truth values as numbers": (
        ["x"],
        op("+", op("and", op(">", "u", 1.0), op("<", "u", 1.5)), op("or", "u", 0), op("not", "u")),
    ),
    "negative zero of an index": (
        ["x"],
        faq(op("/", 1.0, op("neg", op("-", "i", 1))), ["i"], X),
    ),
    "floor of a quotient": (
        ["x"],
        faq(op("-", "i", op("*", 2, op("floor", op("/", "i", 2)))), ["i"], X),
    ),
    "read of a computed array": (["x"], faq(index(PRODUCT, "i", 2), ["i"], X)),
    "one element of a computed array": ([], index(PRODUCT, 3, 2)),
    "run-time subscript": (["x"], faq(u(op("+", op("*", u("i"), 1.2), 1.0)), ["i"], X)),
    "partial read": ([], index(op("+", index("w", 2), 1.0), 3)),
    "transpose": (["y", "x"], op("transpose", "w")),
    "transposed vector": ([], index(op("transpose", "u"), 1, 3)),
    "reshape": (["y", "x"], op("reshape", "w", shape=[3, 4])),
    "concat": ([], index(op("concat", "w", PRODUCT, axis=1), 2, 5)),
    "broadcast from the first axis": (["x", "y"], op("broadcast", "w", "u", fn="*")),
    "broadcast choice": (
        ["x", "y"],
        op("broadcast", op(">", "w", 1.0), "w", 0.0, fn="ifelse"),
    ),
    "regions with a loop symbol": (
        ["x"],
        makearray(
            [[[1, 1]], [[2, 3]], [[4, 4]]],
            [u(1), op("-", u(op("+", "q", 1)), u(op("-", "q", 1))), 9.0],
            output_idx=["q"],
        ),
    ),
    "regions under a map": (
        ["x"],
        faq(
            index(
                makearray(
                    [[[1, 1]], [[2, 3]], [[4, 4]]],
                    [u(1), op("-", u(op("+", "i", 1)), u(op("-", "i", 1))), 9.0],
                ),
                "i",
            ),
            ["i"],
            X,
        ),
    ),
    "overlapping regions": (["x"], makearray([[[1, 4]], [[2, 3]]], ["u", 7.0])),
    "regions filled by arrays": (
        ["x", "y"],
        makearray(
            [[[1, 4], [1, 3]], [[2, 2], [1, 3]], [[1, 4], [3, 3]]],
            ["s", index("w", 1), "u"],
        ),
    ),
    "array that varies with the cell": (
        ["x"],
        faq(
            index(faq(op("*", u("j"), u("i")), ["j"], {"j": "x"}), op("-", 5, "i")),
            ["i"],
            X,
        ),
    ),
    "constant under a choice": (
        ["x"],
        faq(
            op("ifelse", op("<=", "i", 3), index(MATRIX, op("+", "i", 1), 1), -1.0),
            ["i"],
            X,
        ),
    ),
}


@pytest.mark.parametrize("case", CASES)
def test_operators_agree_with_native(case: str) -> None:
    # A few operations on each element, of which the power is the least accurate.
    shape, body = CASES[case]
    given = document({"o": body}, shapes={"o": shape})
    assert_agrees_with_native(given, ["o"], TRANSCENDENTAL)


ELEMENTWISE_OPS = sorted(op_registry.unary_elementary())


@pytest.mark.parametrize("name", ELEMENTWISE_OPS)
def test_each_function_agrees_with_native(name: str) -> None:
    # The state lies in (0.1, 2), so acosh gets arguments above 1 and the
    # functions of a bounded argument get one below 1.
    argument = {
        "acosh": op("+", "u", 1.0),
        "asin": op("/", "u", 2.0),
        "acos": op("/", "u", 2.0),
        "atanh": op("/", "u", 2.5),
    }.get(name, "u")
    given = document({"o": op(name, argument)}, shapes={"o": ["x"]})
    assert_agrees_with_native(given, ["o"], TRANSCENDENTAL)


VARYING = {
    "transpose": index(
        op(
            "transpose",
            faq(op("*", index("w", "a", "b"), u("i")), ["a", "b"], {"a": "x", "b": "y"}),
        ),
        2,
        "i",
    ),
    "elementwise": index(op("+", faq(op("*", u("j"), u("i")), ["j"], {"j": "x"}), "u"), "i"),
    "regions": index(
        makearray([[[1, 4]], [[2, 3]]], [u("i"), op("*", 2, u("i"))]), op("-", 5, "i")
    ),
    "row of a matrix": index(index("w", "i"), 2),
}


@pytest.mark.parametrize("case", VARYING)
def test_elements_of_arrays_that_vary_with_the_cell(case: str) -> None:
    # One or two operations per element. ``native`` refuses these, so the
    # reference is the interpreter that goes cell by cell.
    given = document({"o": faq(VARYING[case], ["i"], X)}, shapes={"o": ["x"]})
    y = state(given)
    found, expected = (
        observed(problem(given, compiler), "o", y) for compiler in ("jax", "interpreter")
    )
    assert_field(found, expected, ALGEBRAIC)


# --------------------------------------------------------------------------- #
# Reads outside an array
# --------------------------------------------------------------------------- #


def test_a_read_outside_a_state_or_a_computed_array_is_zero() -> None:
    given = document(
        {
            "of_state": faq(u(op("+", "i", 2)), ["i"], X),
            "before_state": faq(u(op("-", "i", 2)), ["i"], X),
            "of_computed": faq(index(PRODUCT, op("+", "i", 2), 1), ["i"], X),
            "at_run_time": u(op("*", "s", 100)),
        },
        shapes={"of_state": ["x"], "before_state": ["x"], "of_computed": ["x"]},
    )
    built, y = problem(given), state(given)
    first_column = y[4:16].reshape(4, 3)[:, 0]
    np.testing.assert_array_equal(observed(built, "of_state", y), [y[2], y[3], 0, 0])
    np.testing.assert_array_equal(observed(built, "before_state", y), [0, 0, y[0], y[1]])
    np.testing.assert_array_equal(
        observed(built, "of_computed", y), [y[2] * first_column[2], y[3] * first_column[3], 0, 0]
    )
    assert observed(built, "at_run_time", y) == 0.0


@pytest.mark.parametrize(
    ("policy", "expected"),
    [("clamp", [10.0, 10.0, 20.0, 30.0]), ("periodic", [40.0, 10.0, 20.0, 30.0])],
)
def test_a_read_outside_an_input_array_follows_its_boundary(policy: str, expected: list) -> None:
    given = document({"o": faq(index("a", op("-", "i", 1)), ["i"], X)}, shapes={"o": ["x"]})
    given["models"]["M"]["variables"]["a"] = {"type": "parameter", "shape": ["x"]}
    built = _with_input(given, policy)
    np.testing.assert_array_equal(observed(built, "o"), expected)


def test_a_read_outside_an_input_array_without_a_boundary_fails() -> None:
    given = document(rhs=faq(index("a", op("-", "i", 1)), ["i"], X))
    given["models"]["M"]["variables"]["a"] = {"type": "parameter", "shape": ["x"]}
    built = _with_input(given, None).build
    with pytest.raises(Exception, match=r"E_TREEWALK_CONSTARRAY_OOB.*'M.a' is read at index 0"):
        built.rhs_function(0.0, built.y0)


def _with_input(given: dict, policy: str | None):
    from earthsci_ast import load_string

    boundaries = {"M.a": [policy]} if policy else None
    return esm_problem(
        load_string(json.dumps(given)),
        (0.0, 1.0),
        compiler="jax",
        const_arrays={"M.a": np.array([10.0, 20.0, 30.0, 40.0])},
        const_array_boundaries=boundaries,
    )


def _guarded(limit: float) -> dict:
    """Row ``i + 1`` of a matrix of 4 rows, where ``u[i]`` is below ``limit``."""
    read = index(MATRIX, op("+", "i", 1), 1)
    return document(rhs=faq(op("ifelse", op("<", u("i"), limit), read, 0.0), ["i"], X))


def test_a_failed_read_counts_only_in_the_arm_that_is_taken() -> None:
    built = problem(_guarded(1.0)).build
    y = built.y0.copy()
    y[:4] = [0.5, 0.5, 0.5, 2.0]
    np.testing.assert_array_equal(built.rhs_function(0.0, y)[:4], [3.0, 5.0, 7.0, 0.0])
    y[3] = 0.5
    with pytest.raises(Exception, match="read at index 5, outside 1..4 of axis 1"):
        built.rhs_function(0.0, y)


def test_a_failed_read_does_not_count_in_a_term_that_is_filtered_out() -> None:
    read = index(MATRIX, op("+", "i", "j"), 1)
    ranges = {"i": "x", "j": "x"}
    body = faq(read, ["i"], ranges, filter=op("<=", op("+", "i", "j"), 4))
    built = problem(document(rhs=body)).build
    np.testing.assert_array_equal(
        built.rhs_function(0.0, built.y0)[:4], [3.0 + 5.0 + 7.0, 5.0 + 7.0, 7.0, 0.0]
    )
    built = problem(document(rhs=faq(read, ["i"], ranges))).build
    with pytest.raises(Exception, match="E_TREEWALK_CONSTARRAY_OOB"):
        built.rhs_function(0.0, built.y0)


def test_an_elementwise_choice_guards_each_cell() -> None:
    rows = faq(index(MATRIX, op("+", "i", 1), 1), ["i"], X)
    given = document(rhs=op("ifelse", op("<", "u", 1.0), rows, 0.0))
    built = problem(given).build
    y = built.y0.copy()
    y[:4] = [0.5, 0.5, 0.5, 2.0]
    np.testing.assert_array_equal(built.rhs_function(0.0, y)[:4], [3.0, 5.0, 7.0, 0.0])


# --------------------------------------------------------------------------- #
# Extents
# --------------------------------------------------------------------------- #


def test_the_program_does_not_grow_with_the_number_of_cells() -> None:
    def count(size: int) -> int:
        stencil = op("-", u(op("+", "i", 1)), u(op("-", "i", 1)))
        body = op(
            "+",
            index(
                makearray([[[1, 1]], [[2, size - 1]], [[size, size]]], [u(1), stencil, u(size)]),
                "i",
            ),
            faq(index("w", "i", "j"), [], {"j": "y"}),
            faq(u("q"), [], {"q": "x"}, filter=op("<=", "q", "i")),
        )
        given = document(rhs=faq(body, ["i"], X), size=size)
        return node_count(problem(given).build.program)

    assert count(4) == count(4000)


def test_an_observed_repeats_a_value_with_fewer_elements() -> None:
    given = document(
        {"scalar": op("*", 2, "s"), "row": faq(index("w", 1, "j"), [1, "j"], {"j": "y"})},
        shapes={"scalar": ["x"], "row": ["x", "y"]},
    )
    built, y = problem(given), state(given)
    np.testing.assert_array_equal(observed(built, "scalar", y), np.full(4, 2 * y[-1]))
    np.testing.assert_array_equal(observed(built, "row", y), np.tile(y[4:7], (4, 1)))


# --------------------------------------------------------------------------- #
# Refusals
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    ("body", "reason"),
    [
        (faq(index("s", "i"), ["i"], X), "0 axes and is read at 1 subscripts"),
        (faq(index("w", "i"), ["i"], X), "2 axes and is read at 1 subscripts"),
        (op("reshape", "w", shape=[5, 2]), "cannot be reshaped"),
    ],
)
def test_what_cannot_be_lowered_is_refused(body: dict, reason: str) -> None:
    with pytest.raises(CompilerRefusedRuleError, match=reason) as excinfo:
        problem(document(rhs=body))
    assert excinfo.value.code == "compiler_refused_rule"
    assert excinfo.value.rule == "equation D(M.u)"
