"""Building a Problem from a document whose expressions are very large.

The cost is held to the size of the document by COUNTING calls into the package,
never by timing: a pass that walks an expression again for every node of it, or
a tree again for every question asked about it, changes the number of calls per
node. The documents are generated here.
"""

from __future__ import annotations

import collections
import contextlib
import copy
import json
import sys
import warnings
from unittest.mock import patch

import numpy as np
import pytest

import earthsci_ast
from earthsci_ast import classification, expr_walk, numpy_interpreter, parse, sharing, shape_cover
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.parse import EsmDeprecationWarning
from earthsci_ast.power_lowering import lower_flattened
from earthsci_ast.structural_checks import StructuralValidationError


def _op(name, *args, **fields):
    return {"op": name, "args": list(args), **fields}


def _cell(name="u"):
    return _op("index", name, "i")


def _document(body, cells=4, **model):
    """One arrayed state ``u`` with the per-cell tendency ``body``."""
    rhs = _op("faq", output_idx=["i"], ranges={"i": {"from": "x"}}, expr=body)
    document = {
        "esm": "1.3.0",
        "metadata": {"name": "large"},
        "index_sets": {"x": {"kind": "interval", "size": cells}},
        "models": {
            "M": {
                "variables": {"u": {"type": "unknown", "shape": ["x"], "default": 1.0}},
                "equations": [{"lhs": _op("D", "u", wrt="t"), "rhs": rhs}],
                **model,
            }
        },
    }
    # Written out in full: no two places hold one object.
    return json.loads(json.dumps(document))


def _repeating(depth):
    """An expression written out twice at each of ``depth`` levels."""
    e = _cell()
    for k in range(depth):
        e = _op(
            "+",
            _op("*", 0.5, e),
            _op("ifelse", _op(">", _cell(), 0.1 * k), _op("min", e, 2.0), 1.0),
        )
    return e


def _distinct(leaves):
    """A balanced sum of ``leaves`` terms, no two alike."""

    def tree(lo, hi):
        if hi - lo == 1:
            return _op("*", lo + 0.5, _cell())
        mid = (lo + hi) // 2
        return _op("+", tree(lo, mid), tree(mid, hi))

    return tree(0, leaves)


def _nodes(value):
    count, stack = 0, [value]
    while stack:
        x = stack.pop()
        if isinstance(x, dict):
            count += "op" in x
            stack.extend(x.values())
        elif isinstance(x, list):
            stack.extend(x)
    return count


def _build(document, compiler="native"):
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        return earthsci_ast.esm_problem(document, (0.0, 1.0), compiler=compiler)


def _calls(document):
    """How many times a build enters each function of the package. Resuming a
    generator counts, so a walk counts once per node it yields."""
    calls = collections.Counter()

    def count(frame, event, _arg):
        if event == "call" and "earthsci_ast" in frame.f_code.co_filename:
            calls[frame.f_code.co_qualname] += 1

    before = sys.getprofile()
    sys.setprofile(count)
    try:
        _build(document)
    finally:
        sys.setprofile(before)
    return calls


@pytest.mark.parametrize(
    "small, large, per_node",
    [
        # Repeated subtrees are met once: what is left per written node is
        # finding that they repeat, and evaluating them.
        (_document(_repeating(8)), _document(_repeating(11)), 20),
        (
            _document(_op("broadcast", _repeating(8), fn="sin")),
            _document(_op("broadcast", _repeating(11), fn="sin")),
            20,
        ),
        # Every node is new, and each of the passes of a build visits it.
        (_document(_distinct(256)), _document(_distinct(1024)), 700),
    ],
    ids=["repeating", "broadcast", "distinct"],
)
def test_calls_grow_with_the_nodes_written(small, large, per_node):
    _build(_document(_repeating(2)))  # what the first build in a process compiles
    n_small, n_large = _nodes(small), _nodes(large)
    assert n_large > 3 * n_small
    small_calls, large_calls = _calls(small), _calls(large)
    added = large_calls - small_calls
    assert sum(added.values()) <= per_node * (n_large - n_small), added.most_common(10)


def test_a_model_is_classified_a_fixed_number_of_times():
    """Asking whether an equation is an initialization equation walks all of it, so
    a build asks a few times for each, however often it needs the answer and
    however large the expression."""
    asked = [_calls(_document(_repeating(depth)))["is_initial_condition"] for depth in (3, 6, 9)]
    assert asked[0] == asked[1] == asked[2] <= 13


def test_extents_are_compared_once_for_a_shared_operand(monkeypatch):
    asked = []
    extents_of = classification.anonymous_extents
    monkeypatch.setattr(
        classification,
        "anonymous_extents",
        lambda node, index_sets: asked.append(node) or extents_of(node, index_sets),
    )
    e = ExprNode(op="const", args=[], value=[1.0, 2.0, 3.0])
    depth = 10
    for _ in range(depth):
        e = ExprNode(op="+", args=[e, e])
    message = classification.anonymous_extent_mismatch("u", [4], e, {}, {"+"})
    assert message is not None and "extents [3]" in message
    assert classification.anonymous_extent_mismatch("u", [3], e, {}, {"+"}) is None
    assert len(asked) == 2 * (depth + 1)


def test_placement_handles_deep_elementwise_chains():
    e = ExprNode(op="const", args=[], value=1.0)
    for _ in range(400):
        e = ExprNode(op="abs", args=[e])
    assert shape_cover.place_in_frame(e, ["x"]) is e


def test_a_shared_operand_is_placed_once():
    inner = ExprNode(op="const", args=[], value=1.0)
    e = ExprNode(op="faq", args=[], output_idx=[1], ranges={}, expr=inner)
    depth = 10
    for _ in range(depth):
        e = ExprNode(op="+", args=[e, e])
    with patch.object(
        shape_cover, "_with_trailing_axes", wraps=shape_cover._with_trailing_axes
    ) as pad:
        placed = shape_cover.place_in_frame(e, ["x"])
        assert pad.call_count == depth
    with patch.object(shape_cover, "_args", wraps=shape_cover._args) as args:
        assert shape_cover.mismatch(placed, ["x"], shape_cover.WHOLE, {"x": 3}) is None
        assert args.call_count == depth
    with patch.object(shape_cover, "first_repeated", wraps=shape_cover.first_repeated) as check:
        assert shape_cover.repeated_output_index(placed) is None
        assert check.call_count == depth + 2  # operators, aggregation and its body
    while placed.op == "+":
        assert placed.args[0] is placed.args[1]
        placed = placed.args[0]
    assert placed.ranges == {"_x": {"from": "x"}}


# --- the same Problem -------------------------------------------------------


def _outcome(document, compiler):
    problem = _build(document, compiler)
    flat = [(repr(eq.lhs), repr(eq.rhs)) for eq in problem.flat.equations]
    passes = [(r.name, r.ran, r.fired) for r in problem.compiler_report.passes]
    return flat, passes


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_sharing_changes_nothing_a_problem_reports(compiler, monkeypatch):
    """The equations and the count of every document pass are those of the same
    document with no subtree shared."""
    square = _op("^", _op("+", _cell(), _op("+", 1.0, 2.0)), 2)
    root = _op("sqrt", _op("^", _op("*", 1.0, _op("abs", _cell())), 1.5))
    body = _op("+", square, _op("*", square, root), _op("/", root, _op("+", square, 1.0)))
    document = _document(body)
    shared = _outcome(document, compiler)
    monkeypatch.setattr("earthsci_ast.problem.sharing_expressions", contextlib.nullcontext)
    assert shared == _outcome(document, compiler)
    fired = {name: count for name, _ran, count in shared[1]}
    assert fired["power_lowering"] == 5
    assert fired["simplification"] >= 3


def test_a_power_is_counted_at_every_occurrence():
    power = ExprNode(op="^", args=["x", 2])
    twice = ExprNode(op="+", args=[power, power])
    apart = ExprNode(op="+", args=[copy.deepcopy(power), copy.deepcopy(power)])
    counts = []
    for rhs in (twice, apart):
        flat = copy.copy(_build(_document(_cell())).flat)
        flat.equations = [copy.copy(flat.equations[0])]
        flat.equations[0].contributions = []
        flat.equations[0].rhs = rhs
        counts.append(lower_flattened(flat))
    assert counts == [2, 2]


def test_the_callers_document_is_left_as_it_was():
    document = _document(_repeating(4))
    before = copy.deepcopy(document)
    _build(document)
    assert document == before
    sides = document["models"]["M"]["equations"][0]["rhs"]["expr"]["args"]
    assert sides[0]["args"][1] is not sides[1]["args"][1]["args"][0]


def test_a_defect_is_reported_at_every_place_it_occurs(monkeypatch):
    """Skipping what has already been read may not drop the later sites of a
    defect."""
    bad = _op("broadcast", _cell(), fn="not_an_op")
    missing = _op("abs", "missing")
    document = _document(_op("+", bad, _op("*", bad, 2.0), missing, missing))
    validate = parse._validate_structural

    def check_shared(data, **kwargs):
        args = data["models"]["M"]["equations"][0]["rhs"]["expr"]["args"]
        assert args[0] is args[1]["args"][0]
        assert args[2] is args[3]
        return validate(data, **kwargs)

    monkeypatch.setattr(parse, "_validate_structural", check_shared)
    with pytest.raises(StructuralValidationError) as raised:
        _build(document)
    at = "/models/M/equations[0]/rhs/expr/args"
    broadcasts = [m for code, m in raised.value.findings if code == "invalid_broadcast_fn"]
    assert [m.split(":")[0] for m in broadcasts] == [f"{at}[0]", f"{at}[1]/args[0]"]
    undefined = [m for code, m in raised.value.findings if code == "undefined_variable"]
    assert len(undefined) == 2


def test_every_deprecated_spelling_is_still_listed():
    old = _op("neg", _cell())
    document = _document(_op("+", old, _op("*", old, 2.0)))
    with pytest.warns(EsmDeprecationWarning) as caught:
        earthsci_ast.esm_problem(document, (0.0, 1.0))
    text = " ".join(str(w.message) for w in caught)
    assert "expr/args/0" in text and "expr/args/1/args/0" in text


def test_a_duplicate_node_id_is_still_refused():
    """Two equal nodes with one ``id`` are two nodes."""
    named = _op("faq", output_idx=[], ranges={"k": [1, 2]}, expr=1.0, id="total")
    with pytest.raises(Exception, match="total"):
        _build(_document(_op("+", named, named)))


# --- share_expressions ------------------------------------------------------


def test_share_expressions_merges_equal_nodes_only():
    a, b = _op("+", "x", 1), _op("+", "x", 1)
    shared = sharing.share_expressions({"p": a, "q": [_op("*", b, 2.0)]})
    assert shared == {"p": a, "q": [_op("*", b, 2.0)]}
    assert shared["p"] is shared["q"][0]["args"][0]
    assert shared["p"] is not a


@pytest.mark.parametrize(
    "one, other",
    [
        (_op("+", 1), _op("+", 1.0)),
        (_op("+", 1), _op("+", True)),
        (_op("+", 0.0), _op("+", -0.0)),
        (_op("+", "1"), _op("+", 1)),
        (_op("+", None), _op("+", "None")),
        ({"op": "D", "args": ["x"], "wrt": "t"}, {"op": "D", "wrt": "t", "args": ["x"]}),
        (_op("+", ["x"]), _op("+", "x")),
        (_op("faq", id="a"), _op("faq", id="a")),
        (_op("+", _op("faq", id="a")), _op("+", _op("faq", id="a"))),
    ],
)
def test_share_expressions_keeps_distinct_nodes_apart(one, other):
    first, second = sharing.share_expressions([one, other])
    assert first is not second
    assert json.dumps([first, second]) == json.dumps([one, other])


def test_containers_outside_expressions_are_not_shared():
    empty = {"variables": {}, "equations": []}
    shared = sharing.share_expressions({"a": empty, "b": copy.deepcopy(empty)})
    assert shared["a"] is not shared["b"]
    assert shared["a"]["variables"] is not shared["b"]["variables"]


def test_the_public_loaders_return_a_tree():
    """A caller may edit what a loader returns, one occurrence at a time."""
    file = earthsci_ast.load_document(_document(_op("+", _op("*", _cell(), 2.0), _cell())))
    body = file.models["M"].equations[0].rhs.expr
    assert body.args[1] == body.args[0].args[0]
    assert body.args[1] is not body.args[0].args[0]


# --- the walks --------------------------------------------------------------


def test_walk_once_is_walk_without_the_repeats():
    leaf = ExprNode(op="index", args=["u", "i"])
    tree = ExprNode(op="+", args=[leaf, ExprNode(op="*", args=[leaf, "k"])])
    everything = list(expr_walk.walk(tree))
    once = list(expr_walk.walk_once(tree))
    assert [getattr(n, "op", n) for n in once] == ["+", "index", "u", "i", "*", "k"]
    assert len(everything) == len(once) + 3
    with sharing.sharing_expressions():
        assert list(expr_walk.walk(tree)) == once
        assert list(expr_walk.walk(tree, all_occurrences=True)) == everything


def test_classification_is_reused_only_inside_its_block(monkeypatch):
    model = {
        "variables": {"x": {"type": "unknown"}, "y": {"type": "unknown"}},
        "equations": [{"lhs": _op("D", "x", wrt="t"), "rhs": "y"}, {"lhs": "y", "rhs": 1.0}],
    }
    computed = []
    classify = classification._classify_unknowns
    monkeypatch.setattr(
        classification,
        "_classify_unknowns",
        lambda m: computed.append(m) or classify(m),
    )
    with classification.reading_unchanged_models():
        assert classification.ode_states(model) == ["x"]
        assert list(classification.observed_definitions(model)) == ["y"]
        assert classification.algebraic_unknowns(model) == []
    assert len(computed) == 1
    model["equations"].pop()
    assert classification.algebraic_unknowns(model) == ["y"]


def test_the_built_right_hand_side_has_the_written_value():
    """The repeated expression evaluates to what the formula gives."""
    problem = _build(_document(_repeating(5)))
    expected = 1.0
    for k in range(5):
        expected = 0.5 * expected + (min(expected, 2.0) if 1.0 > 0.1 * k else 1.0)
    build = problem.build
    np.testing.assert_array_equal(build.rhs_function(0.0, build.y0), np.full(4, expected))


def test_distinct_scalar_requirements_are_stored_once():
    nodes = []
    expr = "x0"
    for i in range(1, 100):
        expr = ExprNode(op="+", args=[expr, f"x{i}"])
        nodes.append(expr)
    assert len(numpy_interpreter._box_scalar_needs(expr, False)) == 100
    assert numpy_interpreter._free_frame_names(expr) == {f"x{i}" for i in range(100)}
    for attr in ("_box_scalar_needs", "_free_frame_names"):
        assert sum(len(getattr(node, attr, ())) for node in nodes) == 100


def test_left_hand_frame_visits_shared_rhs_once(monkeypatch):
    lhs = _op("faq", output_idx=["i"], ranges={"i": [1, 2]}, expr=_cell("y"))
    rhs = _op("sin", "x")
    for _ in range(12):
        rhs = _op("+", rhs, rhs)
    names = []
    original = classification.iter_free_names

    def counted(*args, **kwargs):
        for name in original(*args, **kwargs):
            names.append(name)
            yield name

    monkeypatch.setattr(classification, "iter_free_names", counted)
    assert classification.in_left_hand_frame(lhs, rhs) is rhs
    assert names == ["x"]
