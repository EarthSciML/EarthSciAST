"""Regression tests for lowering arrays defined in pieces."""

import numpy as np
from array_program_helpers import document, faq, index, observed, op, problem

from earthsci_ast import numpy_interpreter, prepared_system


def _run(size, equations):
    given = document(size=size)
    model = given["models"]["M"]
    model["variables"]["v"] = {"type": "unknown", "shape": ["x"]}
    model["equations"].extend({"lhs": lhs, "rhs": rhs} for lhs, rhs in equations)
    return observed(problem(given, "native"), "v")


def test_many_interleaved_ranges(monkeypatch):
    gather = numpy_interpreter._gather_index
    conditional = numpy_interpreter._eval_ifelse

    def counted_gather(array, indices, *args, **kwargs):
        nonlocal work
        work += np.size(indices[0])
        return gather(array, indices, *args, **kwargs)

    def counted_conditional(condition, *args, **kwargs):
        nonlocal work
        work += np.size(condition)
        return conditional(condition, *args, **kwargs)

    monkeypatch.setattr(numpy_interpreter, "_gather_index", counted_gather)
    monkeypatch.setattr(numpy_interpreter, "_eval_ifelse", counted_conditional)
    for stride in (32, 512):
        work = 0
        equations = [
            (faq(index("v", "i"), ["i"], {"i": [start, stride, 2 * stride]}), start)
            for start in range(stride, 0, -1)
        ]
        expected = np.tile(np.arange(1, stride + 1), 2)
        np.testing.assert_array_equal(_run(2 * stride, equations), expected)
        assert work == 2 * stride


def test_recurrence_shares_forcing(monkeypatch):
    evaluate = numpy_interpreter._eval_makearray
    calls = []

    def counted(expr, ctx):
        calls.append(expr)
        return evaluate(expr, ctx)

    monkeypatch.setattr(numpy_interpreter, "_eval_makearray", counted)
    forcing = op("makearray", regions=[[[1, 7]]], values=[2])
    lhs = faq(index("v", "i"), ["i"], {"i": [2, 8]})
    rhs = op("+", index("v", op("-", "i", 1)), forcing)
    np.testing.assert_array_equal(_run(8, [(index("v", 1), 0), (lhs, rhs)]), np.arange(8) * 2)
    assert len(calls) == 1

    calls.clear()
    seed = op("makearray", regions=[[[1, 4]]], values=[2])
    first = faq(index("v", "i"), ["i"], {"i": [1, 4]})
    rest = faq(index("v", "i"), ["i"], {"i": [5, 8]})
    step = op("+", index("v", op("-", "i", 1)), 1)
    np.testing.assert_array_equal(_run(8, [(first, seed), (rest, step)]), [2, 2, 2, 2, 3, 4, 5, 6])
    assert len(calls) == 1


def test_concat_piece_with_scalar_parameter(monkeypatch):
    infer = prepared_system.operand_shapes
    calls = 0

    def counted(*args):
        nonlocal calls
        calls += 1
        return infer(*args)

    monkeypatch.setattr(prepared_system, "operand_shapes", counted)
    lhs = faq(index("v", "i"), ["i"], {"i": [1, 4]})
    scaled = op("*", "k", op("const", value=[1, 2]))
    rhs = op("concat", scaled, op("const", value=[3, 4]), axis=0)
    np.testing.assert_allclose(_run(5, [(lhs, rhs), (index("v", 5), 0)]), [-0.3, -0.6, 3, 4, 0])
    assert calls == 1
