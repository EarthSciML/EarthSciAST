"""`^` must not leave the reals — esm-spec §4.2, §4.3.4.

`x^0.333333333` with `x = -2.5` has no real value. Python's own `**` answers a
`complex` on a scalar operand, and casting that to a real would raise an
unnamed `TypeError` or silently discard the imaginary part (0.6786044051723126,
a plausible wrong number). The ruled value is IEEE 754's, NaN, the value numpy
gives on an array operand and every other binding gives: `_apply_pow` returns
it, and the casts project any complex value that still reaches them onto NaN.

A complex value in an eager `ifelse` branch that is evaluated but not selected
must not change the taken, real branch.
"""

from __future__ import annotations

import numpy as np
import pytest

from earthsci_ast import solve
from earthsci_ast.problem import esm_problem, observed_field

CUBE_ROOT = 0.333333333


def _doc(expression, shape=None, extra_vars=None):
    """One model whose observed unknown ``y`` is defined by ``expression``.

    esm 1.0.0 declares ``y`` as ``unknown`` and puts its body in a
    bare-variable-LHS equation; that equation is what makes it observed
    (esm-spec §6.3.1).
    """
    variables = {"x": {"type": "parameter", "default": -2.5}}
    variables.update(extra_vars or {})
    variables["y"] = {
        "type": "unknown",
        **({"shape": list(shape)} if shape else {}),
    }
    return {
        "esm": "1.1.0",
        "metadata": {"name": "complex_guard"},
        "index_sets": {"n": {"kind": "interval", "size": 3}},
        "models": {
            "M": {
                "variables": variables,
                "equations": [{"lhs": "y", "rhs": expression}],
            }
        },
    }


def _pow_x():
    return {"op": "^", "args": ["x", CUBE_ROOT]}


@pytest.mark.parametrize(
    "label,shape,expression",
    [
        # the plain scalar observed
        ("scalar", None, _pow_x()),
        # the pure-map materializer (`np.asarray(..., dtype=float)`)
        (
            "map",
            ["n"],
            {
                "op": "faq",
                "output_idx": ["i"],
                "ranges": {"i": {"from": "n"}},
                "args": ["x"],
                "expr": _pow_x(),
            },
        ),
        # the scalar reducing aggregate (`float(eval_expr(body, ctx))`)
        (
            "reduce",
            None,
            {
                "op": "faq",
                "output_idx": [],
                "ranges": {"i": {"from": "n"}},
                "args": ["x"],
                "expr": _pow_x(),
            },
        ),
        # a SELECTED ifelse branch
        (
            "ifelse_taken",
            None,
            {"op": "ifelse", "args": [{"op": "true", "args": []}, _pow_x(), 1.0]},
        ),
    ],
)
def test_negative_base_with_fractional_exponent_is_nan(label, shape, expression):
    prep = esm_problem(_doc(expression, shape), (0.0, 1.0), model_name="M")
    assert np.all(np.isnan(observed_field(prep, "y")))


def test_untaken_eager_ifelse_branch_stays_evaluable():
    """A non-real power in a branch that is evaluated but NOT selected leaves
    the taken, real branch as it is."""
    prep = esm_problem(
        _doc({"op": "ifelse", "args": [{"op": "false", "args": []}, _pow_x(), 1.0]}),
        (0.0, 1.0),
        model_name="M",
    )
    assert observed_field(prep, "y") == 1.0


def test_real_powers_are_untouched():
    prep = esm_problem(_doc({"op": "^", "args": [4.0, 0.5]}), (0.0, 1.0), model_name="M")
    assert observed_field(prep, "y") == 2.0


@pytest.mark.parametrize("base, want", [(0.0, np.inf), (-0.0, -np.inf)])
@pytest.mark.parametrize(
    "exponent, product",
    [("exponent", False), (-1, False), (-1, True), (-0.5, False)],
    ids=["parameter-exponent", "literal-exponent", "product", "reciprocal-square-root"],
)
def test_sympy_power_pole(base, want, exponent, product):
    power = {"op": "^", "args": ["x", exponent]}
    doc = _doc(
        {"op": "*", "args": [2.0, power]} if product else power,
        extra_vars={
            "x": {"type": "parameter", "default": base},
            "exponent": {"type": "parameter", "default": -1.0},
        },
    )
    prob = esm_problem(doc, (0.0, 1.0), model_name="M", compiler="sympy")
    sol = solve(prob, saveat=[0.0, 1.0])
    assert sol.retcode.name == "Success", sol.message
    expected = np.inf if exponent == -0.5 else want
    np.testing.assert_array_equal(sol["M.y"], [expected, expected])


def test_array_operand_keeps_numpy_nan_semantics():
    """On an ARRAY operand numpy's real `power` answers `nan`, as the scalar
    path now does."""
    doc = _doc(
        {
            "op": "faq",
            "output_idx": ["i"],
            "ranges": {"i": {"from": "n"}},
            "args": ["v"],
            "expr": {"op": "^", "args": [{"op": "index", "args": ["v", "i"]}, CUBE_ROOT]},
        },
        shape=["n"],
        extra_vars={"v": {"type": "parameter", "default": 0.0, "shape": ["n"]}},
    )
    prep = esm_problem(
        doc, (0.0, 1.0), const_arrays={"M.v": np.array([-2.5, 8.0, -1.0])}, model_name="M"
    )
    got = observed_field(prep, "y")
    assert np.isnan(got[0]) and np.isnan(got[2])
    assert got[1] == pytest.approx(2.0, rel=1e-8)


# --------------------------------------------------------------------------- #
# IEEE division — CONFORMANCE_SPEC §5.7 rule 6
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    "num,den,want",
    [(1.0, 0.0, np.inf), (-1.0, 0.0, -np.inf), (0.0, 0.0, np.nan)],
)
def test_scalar_division_by_zero_is_ieee_not_an_exception(num, den, want):
    """CONFORMANCE_SPEC §5.7 rule 6: "division is IEEE, never an exception, so
    every binding agrees". Numpy already did this on any array operand, and this
    binding's own `value_invention._vi_eval` already did it for scalars; only
    the numpy interpreter's scalar `/` raised `ZeroDivisionError`."""
    prep = esm_problem(_doc({"op": "/", "args": [num, den]}), (0.0, 1.0), model_name="M")
    got = observed_field(prep, "y")
    assert np.isnan(got) if np.isnan(want) else got == want


def test_untaken_eager_ifelse_branch_may_divide_by_zero():
    """`ifelse(false, x/0, 1)` — the shape of the regrid normalisation idiom
    `ifelse(A_j > 0, x/A_j, 0)`. `ifelse` is EAGER, so before this the untaken
    branch aborted the whole build with `ZeroDivisionError` while Julia and Rust
    returned the taken branch."""
    prep = esm_problem(
        _doc(
            {
                "op": "ifelse",
                "args": [{"op": "false", "args": []}, {"op": "/", "args": [1.0, 0.0]}, 1.0],
            }
        ),
        (0.0, 1.0),
        model_name="M",
    )
    assert observed_field(prep, "y") == 1.0


def test_untaken_eager_ifelse_branch_may_leave_the_reals_through_solve():
    """`ifelse(false, x^(1/3), 6.0)` with `x < 0`, read back through `solve`.

    The real-world shape (EarthSciModels `holtslag_boville/nonlocal_abl.esm`):
    a Monin-Obukhov stability function written as
    `ifelse(L > 0, 1 + 5*ζ, (1 - 16*ζ)^(-1/4))`. Under STABLE conditions the
    taken branch is the linear one, but BOTH `ifelse` lowerings in this binding
    are eager -- the codegen path becomes `sympy.Piecewise` and thence
    `numpy.select`, which evaluates every arm -- so the untaken arm's negative
    base with a fractional exponent promoted the whole result to a complex
    dtype whose imaginary part is ZERO.

    That is a real answer wearing a complex dtype. `_observed_rows` cast it
    with a bare `float()` and raised an unnamed `TypeError` ("can't convert
    complex to float"), so a model whose taken branch is perfectly real could
    not be simulated at all -- and its sibling cast, `np.asarray(...,
    dtype=float)`, would have silently discarded the imaginary part instead.
    The array observed path already routed through `_require_real`; this scalar
    one did not.

    Asserts the VALUE, not merely the absence of an exception: projecting a
    zero-imaginary complex back onto the reals has to give the taken branch.
    """
    # `x` defaults to -2.5, so the condition is TRUE and 6.0 is the taken
    # branch -- exactly the stable-branch selection in the real model.
    doc = _doc(
        {
            "op": "ifelse",
            "args": [{"op": "<", "args": ["x", 0.0]}, 6.0, _pow_x()],
        }
    )
    sol = solve(esm_problem(doc, (0.0, 1.0), model_name="M"))
    assert sol.retcode.name != "Failure", sol.message
    # `vars` are model-qualified ("M.y"), so match on the final component.
    idx = next(i for i, n in enumerate(sol.vars) if n.split(".")[-1] == "y")
    y = np.asarray(sol.y[idx])
    assert y.size and np.all(y == 6.0), y[:5]
