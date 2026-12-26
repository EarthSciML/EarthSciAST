"""Joins, overlaps, ragged rows and equality filters as constant index tables."""

from __future__ import annotations

import itertools

import numpy as np
import pytest
from array_program_fixtures import (
    assert_fixture_agrees,
    build_of,
    const,
    document,
    faq,
    fixture_path,
    fixtures_of,
    observed,
    observed_at,
    program_of,
)
from array_program_helpers import assert_field, index, op

from earthsci_ast import esm_problem
from earthsci_ast.array_program.nodes import Fold, ScatterFold
from earthsci_ast.array_program.relations import _natural_join
from earthsci_ast.compiler import CompilerRefusedRuleError

# An initial-condition equation is refused, whatever the joins around it.
_WAITS_FOR_INITIAL_CONDITIONS = {
    "polygon_intersection_area_padded_ring",
    "polygon_intersection_area_planar",
}

#: Every tier's reductions have few terms, so rounding stays in the algebraic class,
#: apart from the spherical areas, which are sums of arctangents.
FIXTURES = [
    (tier, name, 1e-12 if name.startswith("spherical") else 1e-13)
    for tier in (
        "static_array_semantics",
        "relational_templates",
        "geometry_templates",
        "value_invention_geometry",
        "faq_stepped_ranges",
    )
    for name, fixture in fixtures_of(tier).items()
    if "expected_fault" not in fixture and name not in _WAITS_FOR_INITIAL_CONDITIONS
]


@pytest.mark.parametrize(("tier", "fixture_id", "tolerance"), FIXTURES)
def test_fixtures_agree_with_the_interpreter(
    jax, tier: str, fixture_id: str, tolerance: float
) -> None:
    path = fixture_path(tier, fixtures_of(tier)[fixture_id])
    assert_fixture_agrees(path, tolerance)


def test_an_overlap_over_an_axis_no_range_draws_fails(jax) -> None:
    fixture = fixtures_of("static_array_semantics")["static_overlap_unresolved_axis"]
    path = fixture_path("static_array_semantics", fixture)
    # No derivative reads it, so it fails where its value is asked for.
    build = esm_problem(path, (0.0, 1.0), compiler="jax").build
    (name,) = build.static_skip_reasons
    with pytest.raises(Exception, match="E_TREEWALK_JOIN_OVERLAP"):
        build.observed_values([name], 0.0, build.y0)


# --------------------------------------------------------------------------- #
# The natural join
# --------------------------------------------------------------------------- #


def test_the_natural_join_keeps_the_rows_every_relation_holds() -> None:
    random = np.random.default_rng(3)
    for _ in range(20):
        shapes = [("a", "b"), ("b", "c"), ("c", "a"), ("d",), ("b",)]
        relations = []
        for names in shapes:
            rows = np.unique(random.integers(-2, 4, (7, len(names))), axis=0)
            relations.append(dict(zip(names, rows.T)))
        joined = _natural_join(relations)
        found = set(zip(*(joined[name].tolist() for name in "abcd")))
        held = [set(zip(*(r[n].tolist() for n in r))) for r in relations]
        expected = {
            row
            for row in itertools.product(range(-2, 4), repeat=4)
            if all(
                tuple(row["abcd".index(n)] for n in names) in rows
                for names, rows in zip(shapes, held)
            )
        }
        assert found == expected
        assert len(joined["a"]) == len(expected)


# --------------------------------------------------------------------------- #
# Grouped folds
# --------------------------------------------------------------------------- #

GROUPS, TERMS = 12, 200
FOLDS = {
    "+": (np.add, 0.0),
    "*": (np.multiply, 1.0),
    "max": (np.maximum, -np.inf),
    "min": (np.minimum, np.inf),
}


def _grouped(bins: np.ndarray, reduce: str, by: str) -> dict:
    """``s[i]`` folds the values whose bin is ``i``, times the state."""
    condition = (
        {"join": [{"on": [["i", "bin"]]}]}
        if by == "join"
        else {"filter": op("==", index("bin", "j"), "i")}
    )
    return document(
        {"x": GROUPS, "y": TERMS},
        {"bin": ["y"], "c": ["y"], "s": ["x"]},
        {
            "bin": const(bins),
            "c": const(_values()),
            "s": faq(
                op("*", index("c", "j"), "u"),
                "i",
                {"i": {"from": "x"}, "j": {"from": "y"}},
                reduce=reduce,
                **condition,
            ),
        },
    )


def _values() -> np.ndarray:
    return np.random.default_rng(5).uniform(0.4, 0.6, TERMS)


def _program_nodes(source: dict, name: str) -> list:
    return program_of(build_of(source), [f"M.{name}"]).body.nodes


@pytest.mark.parametrize("by", ["join", "filter"])
@pytest.mark.parametrize("reduce", list(FOLDS))
@pytest.mark.parametrize("skewed", [False, True], ids=["table", "scatter"])
def test_a_grouped_fold_agrees_with_one_pass_over_the_terms(
    jax, by: str, reduce: str, skewed: bool
) -> None:
    # Group 5 stays empty, and gives the identity of the reduction.
    random = np.random.default_rng(11)
    bins = random.choice([i for i in range(1, GROUPS + 1) if i != 5], TERMS)
    if skewed:
        bins[:] = 7
        bins[:3] = [1, 2, 12]
    fold, identity = FOLDS[reduce]
    expected = np.full(GROUPS, identity)
    for group, value in zip(bins, _values()):
        expected[group - 1] = fold(expected[group - 1], value * 2.0)
    source = _grouped(bins.astype(float), reduce, by)
    found = observed(source, "s")
    finite = np.isfinite(expected)
    np.testing.assert_array_equal(found[~finite], expected[~finite])
    assert_field(found[finite], expected[finite], 1e-13)

    kinds = {type(node) for node in _program_nodes(source, "s")}
    assert (ScatterFold in kinds, Fold in kinds) == (skewed, not skewed)


def test_axes_the_groups_do_not_use_stay_in_their_place(jax) -> None:
    bins = np.full(TERMS, 7.0)
    weights = np.random.default_rng(2).uniform(size=(3, GROUPS))
    source = _grouped(bins, "+", "join")
    model = source["models"]["M"]
    source["index_sets"]["w"] = {"kind": "interval", "size": 3}
    model["variables"]["weight"] = {"type": "unknown", "shape": ["w", "x"]}
    model["variables"]["s"]["shape"] = ["w", "x"]
    model["equations"].append({"lhs": "weight", "rhs": const(weights)})
    definition = next(e for e in model["equations"] if e["lhs"] == "s")["rhs"]
    definition["output_idx"] = ["h", "i"]
    definition["ranges"]["h"] = {"from": "w"}
    definition["expr"] = op("*", index("c", "j"), "u", index("weight", "h", "i"))
    assert ScatterFold in {type(node) for node in _program_nodes(source, "s")}
    expected = np.zeros((3, GROUPS))
    expected[:, 6] = 2.0 * _values().sum() * weights[:, 6]
    assert_field(observed(source, "s"), expected, 1e-13)


def test_an_equality_filter_does_not_visit_every_combination(jax) -> None:
    bins = np.repeat(np.arange(1, 11), 20)
    program = program_of(build_of(_grouped(bins, "+", "filter")), ["M.s"])
    sizes = [int(np.prod(type_.shape)) for type_ in program.body.types]
    assert max(sizes) < GROUPS * TERMS


def test_a_group_may_be_chosen_while_the_program_runs(jax) -> None:
    bins = np.tile(np.arange(1, 11), 20).astype(float)
    source = _grouped(bins, "+", "join")
    model = source["models"]["M"]
    definition = next(e for e in model["equations"] if e["lhs"] == "s")["rhs"]
    # The state is 2, so this is the second group.
    model["variables"]["picked"] = {"type": "unknown"}
    model["equations"].append({"lhs": "picked", "rhs": index(definition, "u")})
    assert_field(observed(source, "picked"), 2.0 * _values()[bins == 2].sum(), 1e-13)


def test_sparse_rows_are_listed_without_their_empty_places(jax) -> None:
    lengths = np.zeros(60)
    lengths[[3, 40]] = [30, 1]
    rows = {"kind": "ragged", "of": ["x"], "offsets": "n", "values": "m"}
    member = op("*", index("m", "i", "j"), "u")
    source = document(
        {"x": 60, "place": 30, "row": rows},
        {"n": ["x"], "m": ["x", "place"], "s": ["x"]},
        {
            "n": const(lengths),
            "m": const(np.tile(np.arange(1.0, 31.0), (60, 1))),
            "s": faq(member, "i", {"i": {"from": "x"}, "j": {"from": "row", "of": ["i"]}}),
        },
    )
    expected = np.zeros(60)
    expected[[3, 40]] = [2.0 * sum(range(1, 31)), 2.0]
    np.testing.assert_array_equal(observed(source, "s"), expected)
    assert ScatterFold in {type(node) for node in _program_nodes(source, "s")}


# --------------------------------------------------------------------------- #
# Keys
# --------------------------------------------------------------------------- #


def _computed_key(key: object) -> dict:
    """``s[i]`` counts the ``j`` whose computed key is that of ``i``."""
    return document(
        {"x": 3, "y": 6},
        {"left": ["x"], "right": ["y"], "s": ["x"], "k": {"type": "parameter", "default": 2.0}},
        {
            "left": faq(op("*", 1.0, "i"), "i", {"i": {"from": "x"}}),
            "right": faq(key, "j", {"j": {"from": "y"}}),
            "s": faq(
                op("*", 1.0, "j"),
                "i",
                {"i": {"from": "x"}, "j": {"from": "y"}},
                join=[{"on": [["left", "right"]]}],
            ),
        },
    )


def test_a_parameter_a_key_reads_cannot_change(jax) -> None:
    source = _computed_key(op("ceil", op("/", "j", "k")))
    source["models"]["M"]["equations"][0]["rhs"] = op("*", index("s", 1), "u")
    build = build_of(source)
    np.testing.assert_array_equal(observed_at(build, ["M.s"])["M.s"], [3, 7, 11])
    assert build.program.inputs.baked_parameters == ("M.k",)
    with pytest.raises(Exception, match="'M.k' shaped the compiled program"):
        build.with_parameters({"M.k": 3.0})


@pytest.mark.parametrize(("key", "read"), [("u", "the state 'M.u'"), ("t", "the time")])
def test_a_key_a_run_changes_is_refused(jax, key: str, read: str) -> None:
    with pytest.raises(CompilerRefusedRuleError, match=read):
        build_of(_computed_key(op("ceil", op("/", "j", key))))


def test_a_key_that_is_not_a_number_matches_nothing(jax) -> None:
    source = _computed_key(op("ifelse", op("<=", "j", 2), op("log", op("-", 0.0, "j")), 2.0))
    np.testing.assert_array_equal(observed(source, "s"), [0.0, 18.0, 0.0])


def test_a_filter_keeps_the_conditions_that_are_not_equalities(jax) -> None:
    source = _computed_key(op("ceil", op("/", "j", 2)))
    definition = source["models"]["M"]["equations"][-1]["rhs"]
    del definition["join"]
    definition["filter"] = op(
        "and", op("==", index("right", "j"), index("left", "i")), op(">", "j", "u")
    )
    np.testing.assert_array_equal(observed(source, "s"), [0.0, 7.0, 11.0])


@pytest.mark.parametrize("reverse", [False, True])
def test_guarded_skewed_groups_use_scatter(jax, reverse: bool) -> None:
    bins = np.full(TERMS, 7.0)
    bins[0] = 1
    source = _grouped(bins, "+", "filter")
    equation = next(e for e in source["models"]["M"]["equations"] if e["lhs"] == "s")
    grouped = equation["rhs"]
    grouped["expr"] = index("c", op("-", "j", 1))
    group = op("-", GROUPS + 1, "h") if reverse else "h"
    equation["rhs"] = faq(
        op("ifelse", op(">", group, "u"), index(grouped, group), -1.0),
        "h",
        {"h": {"from": "x"}},
    )
    program = program_of(build_of(source), ["M.s"])
    assert ScatterFold in {type(node) for node in program.body.nodes}
    assert max(np.prod(t.shape) for t in program.body.types) <= TERMS
    expected = np.zeros(GROUPS)
    expected[:2] = -1.0
    expected[6] = _values()[:-1].sum()
    if reverse:
        expected = expected[::-1]
    assert_field(observed(source, "s"), expected, 1e-13)


def test_joined_reverse_scan_folds_from_the_high_end(jax) -> None:
    source = document(
        {"x": 4},
        {"a": ["x"], "b": ["x"], "c": ["x"], "s": ["x"]},
        {
            "a": const(np.ones(4)),
            "b": const(np.ones(4)),
            "c": const([1e16, 1.0, -1e16, 1.0]),
            "s": faq(
                index("c", "j"),
                "i",
                {"i": {"from": "x"}, "j": {"from": "x"}},
                reduce="+",
                filter=op(">=", "j", "i"),
                join=[{"on": [["a", "b"]]}],
            ),
        },
    )
    assert observed(source, "s")[0] == 0.0


@pytest.mark.parametrize(
    "scale",
    [1, 2, 0.5, 0.1, 0.10000000000000002, None],
    ids=["anti_diagonal", "scaled", "half", "decimal", "rounded", "one_to_one"],
)
def test_linear_equality_construction(jax, monkeypatch, scale) -> None:
    from earthsci_ast.array_program import relations

    n = 10000
    condition = op("==", "i", "j")
    positions = np.arange(1, n + 1)
    if scale:
        term = "i" if scale == 1 else op("*", scale, "i")
        condition = op("==", op("+", term, "j"), op("+", n, 1))
        scaled = scale * positions
        positions = np.maximum(np.rint(n + 1 - scaled), 0)
        # A rounded sum can equal the target even if scaled is nonintegral.
        positions[scaled + positions != n + 1] = 0
    source = document(
        {"x": n},
        {"s": ["x"]},
        {
            "s": faq(
                op("*", "u", "j"),
                "i",
                {"i": {"from": "x"}, "j": {"from": "x"}},
                reduce="+",
                filter=condition,
            )
        },
    )
    grid = relations._Conditions.grid

    def bounded_grid(self, symbols):
        assert len(symbols) <= 1
        return grid(self, symbols)

    monkeypatch.setattr(relations._Conditions, "grid", bounded_grid)

    class Construction:
        rows = 0
        additions = 0

        def argsort(self, keys, *, kind):
            assert kind == "stable" and keys.dtype.kind in "iu"
            return np.argsort(keys, kind=kind)

        def add(self, x, y, **kwargs):
            self.additions += np.broadcast(x, y).size
            return np.add(x, y, **kwargs)

        def fromiter(self, keys, dtype, count):
            self.rows += count
            return np.fromiter(keys, dtype, count)

        def __getattr__(self, name):
            assert name not in ("unique", "searchsorted")
            return getattr(np, name)

    construction = Construction()
    monkeypatch.setattr(relations, "np", construction)
    program = program_of(build_of(source), ["M.s"])
    assert 0 < construction.rows <= 4 * n
    # Each of two bounds advances at most n times and stops once per row.
    assert construction.additions <= 4 * n
    assert max(np.prod(t.shape) for t in program.body.types) <= n
    np.testing.assert_array_equal(observed(source, "s"), 2.0 * positions)
