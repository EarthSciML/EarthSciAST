"""End-to-end tests for esm_problem() consuming a FlattenedSystem.

These cover the spec-§4.7.5 contract: esm_problem() routes through flatten()
and rejects *undiscretized* spatial operators (a spatial independent variable
surviving into the flattened system) with UnsupportedDimensionalityError.
Discretized PDEs simulate normally.
"""

from __future__ import annotations

import pickle

import numpy as np
import pytest

pytest.importorskip("scipy")  # the solve() path requires scipy

from earthsci_ast import evaluate
from earthsci_ast.esm_types import (
    Equation,
    EsmFile,
    ExprNode,
    Metadata,
    Model,
    ModelVariable,
    Parameter,
    Reaction,
    ReactionSystem,
    Species,
)
from earthsci_ast.flatten import (
    UnsupportedDimensionalityError,
    flatten,
)
from earthsci_ast.numpy_interpreter import _compile_expr
from earthsci_ast.problem import ReturnCode, _rhs_of, esm_problem, remake, solve
from earthsci_ast.sympy_bridge import _compile_flat_rhs


def _metadata() -> Metadata:
    return Metadata(title="test")


def _decay_file() -> EsmFile:
    species_a = Species(name="A", default=1.0)
    species_b = Species(name="B", default=0.0)
    k = Parameter(name="k", value=0.5)
    reaction = Reaction(
        name="decay",
        reactants={"A": 1.0},
        products={"B": 1.0},
        rate_constant=0.5,
    )
    rs = ReactionSystem(
        name="Decay",
        species=[species_a, species_b],
        parameters=[k],
        reactions=[reaction],
    )
    return EsmFile(version="1.0.0", metadata=_metadata(), reaction_systems={"Decay": rs})


# ----------------------------------------------------------------------------
# esm_problem(esm_file, …) routes through flatten()
# ----------------------------------------------------------------------------


def test_simulate_esm_file_runs_through_flatten():
    file = _decay_file()
    result = solve(esm_problem(file, (0.0, 5.0), p={}, u0={"A": 1.0, "B": 0.0}), alg="RK45")
    assert result.retcode is ReturnCode.Success, f"solve() did not succeed: {result.message}"
    # State variables are dot-namespaced.
    assert "Decay.A" in result.vars
    assert "Decay.B" in result.vars
    a_idx = result.vars.index("Decay.A")
    b_idx = result.vars.index("Decay.B")
    # A decays, B grows, mass is conserved.
    assert result.y[a_idx, -1] < result.y[a_idx, 0]
    assert result.y[b_idx, -1] > result.y[b_idx, 0]
    total = result.y[a_idx, :] + result.y[b_idx, :]
    assert np.allclose(total, 1.0, atol=1e-5)


# ----------------------------------------------------------------------------
# esm_problem(flatten(esm_file), …) gives the same result
# ----------------------------------------------------------------------------


def test_simulate_flatten_round_trip_matches_esm_file_path():
    file = _decay_file()
    initial = {"A": 1.0, "B": 0.0}

    via_file = solve(esm_problem(file, (0.0, 5.0), p={}, u0=initial), alg="RK45")
    via_flat = solve(esm_problem(flatten(file), (0.0, 5.0), p={}, u0=initial), alg="RK45")

    assert (via_file.retcode is ReturnCode.Success) and (via_flat.retcode is ReturnCode.Success)
    assert via_file.vars == via_flat.vars
    # Same final state to numerical tolerance — both paths use the same RHS.
    assert np.allclose(via_file.y[:, -1], via_flat.y[:, -1], atol=1e-9)


# ----------------------------------------------------------------------------
# Undiscretized-operator rejection: esm_problem() raises on a surviving spatial independent variable
# ----------------------------------------------------------------------------


def test_simulate_rejects_pde_systems():
    """A model with an unlowered spatial operator should raise
    UnsupportedDimensionalityError carrying the uniform `unlowered_operator`
    code (esm-spec §4.2 / §9.6.8), superseding the old per-binding code."""
    var_u = ModelVariable(type="unknown", default=0.0)
    eq = Equation(
        lhs=ExprNode(op="D", args=["u"], wrt="t"),
        rhs=ExprNode(op="grad", args=["u"], dim="x"),
    )
    model = Model(name="Adv", variables={"u": var_u}, equations=[eq])
    file = EsmFile(version="1.0.0", metadata=_metadata(), models={"Adv": model})

    with pytest.raises(UnsupportedDimensionalityError) as excinfo:
        solve(esm_problem(file, (0.0, 1.0)))

    msg = str(excinfo.value)
    assert excinfo.value.code == "unlowered_operator"
    assert "unlowered_operator" in msg
    assert "spatial" in msg.lower()


# ----------------------------------------------------------------------------
# Models with explicit ODEs (no reaction system) work
# ----------------------------------------------------------------------------


def test_simulate_works_for_pure_ode_model():
    """A Model with explicit equations (no reactions) should run end-to-end."""
    var_x = ModelVariable(type="unknown", default=2.0)
    var_k = ModelVariable(type="parameter", default=0.3)
    eq = Equation(
        lhs=ExprNode(op="D", args=["x"], wrt="t"),
        rhs=ExprNode(op="*", args=[ExprNode(op="-", args=["k"]), "x"]),
    )
    model = Model(name="Decay", variables={"x": var_x, "k": var_k}, equations=[eq])
    file = EsmFile(version="1.0.0", metadata=_metadata(), models={"Decay": model})

    result = solve(esm_problem(file, (0.0, 5.0), u0={"x": 2.0}), alg="RK45")
    assert result.retcode is ReturnCode.Success, f"solve() did not succeed: {result.message}"
    idx = result.vars.index("Decay.x")
    # Analytical solution: x(t) = 2*exp(-0.3*t); at t=5 → 2*exp(-1.5) ≈ 0.4463.
    assert abs(result.y[idx, -1] - 2.0 * np.exp(-1.5)) < 1e-3


# ----------------------------------------------------------------------------
# Compile cache: repeated builds on the same FlattenedSystem reuse the
# lambdified RHS instead of recompiling. Different parameter overrides hit
# the cache because parameters are runtime args, not inlined into expressions.
#
# The cache is the SYMPY compiler's (`_simulate_compile_cache` holds the
# lambdified vector functions), so these tests name that compiler. Under the
# strict `native` default no document reaches the SymPy tier at all, which is
# what makes naming it necessary rather than merely explicit.
# ----------------------------------------------------------------------------


def test_simulate_caches_compiled_rhs_across_calls():
    flat = flatten(_decay_file())

    # First call populates the cache.
    assert getattr(flat, "_simulate_compile_cache", None) is None
    r1 = solve(esm_problem(flat, (0.0, 1.0), u0={"A": 1.0, "B": 0.0}, compiler="sympy"))
    assert r1.retcode is ReturnCode.Success
    cache_after_first = flat._simulate_compile_cache
    assert cache_after_first is not None

    # Second call must reuse the same compiled functions (identity check).
    r2 = solve(esm_problem(flat, (0.0, 1.0), u0={"A": 1.0, "B": 0.0}, compiler="sympy"))
    assert r2.retcode is ReturnCode.Success
    assert flat._simulate_compile_cache is cache_after_first
    assert flat._simulate_compile_cache.rhs_vector_func is cache_after_first.rhs_vector_func


def test_simulate_cache_survives_parameter_overrides():
    # Pure-ODE model where k is referenced symbolically in the equation,
    # so a parameter override observably changes the trajectory.
    var_x = ModelVariable(type="unknown", default=1.0)
    var_k = ModelVariable(type="parameter", default=0.3)
    eq = Equation(
        lhs=ExprNode(op="D", args=["x"], wrt="t"),
        rhs=ExprNode(op="*", args=[ExprNode(op="-", args=["k"]), "x"]),
    )
    model = Model(name="Decay", variables={"x": var_x, "k": var_k}, equations=[eq])
    file = EsmFile(version="1.0.0", metadata=_metadata(), models={"Decay": model})
    flat = flatten(file)

    # Prime the cache with one set of parameters.
    r1 = solve(esm_problem(flat, (0.0, 1.0), p={"k": 0.5}, u0={"x": 1.0}, compiler="sympy"))
    compile1 = flat._simulate_compile_cache
    assert (r1.retcode is ReturnCode.Success) and compile1 is not None

    # A different parameter override must not invalidate the compiled RHS:
    # parameter values are passed as runtime arguments, not inlined.
    r2 = solve(esm_problem(flat, (0.0, 1.0), p={"k": 2.0}, u0={"x": 1.0}, compiler="sympy"))
    assert r2.retcode is ReturnCode.Success
    assert flat._simulate_compile_cache is compile1

    # And the parameter change must actually affect the trajectory.
    x_idx = r1.vars.index("Decay.x")
    # Larger k means faster decay, so r2's x should fall further.
    assert r2.y[x_idx, -1] < r1.y[x_idx, -1] - 1e-3


def test_sympy_cache_tracks_lowered_equations():
    flat = flatten(_decay_file())
    equation = next(eq for eq in flat.equations if eq.lhs.args == ["Decay.A"])
    equation.rhs = ExprNode("^", ["Decay.A", 2])

    def build(**kwargs):
        return esm_problem(flat, (0.0, 1.0), u0={"A": 0.5, "B": 0.0}, compiler="sympy", **kwargs)

    first = build()
    assert equation.rhs.op == "^"
    assert build().scalar_build.compiled is first.scalar_build.compiled
    passes_off = build(passes={"power_lowering": False})
    assert passes_off.scalar_build.compiled is not first.scalar_build.compiled

    # An in-place change inside the caller's AST must also invalidate the cache.
    before_edit = build()
    equation.rhs.args[1] = 3
    edited = build()
    assert edited.scalar_build.compiled is not before_edit.scalar_build.compiled
    r1 = solve(first, alg="RK45")
    r2 = solve(edited, alg="RK45")
    assert r1.retcode is r2.retcode is ReturnCode.Success
    a_idx = r1.vars.index("Decay.A")
    assert r2.y[a_idx, -1] < r1.y[a_idx, -1] - 1e-3


def test_sympy_cache_reuses_rhs_after_numpy_evaluation():
    flat = flatten(_decay_file())
    equation = next(eq for eq in flat.equations if eq.lhs.args == ["Decay.A"])
    operand = ExprNode("-", ["Decay.A"], shared_operand=True)
    rhs = ExprNode("+", [operand, operand], share_operands=True)
    equation.rhs = rhs

    def build():
        return esm_problem(flat, (0.0, 1.0), compiler="sympy", passes={"power_lowering": False})

    first = build()
    assert evaluate(rhs, {"Decay.A": 2.0}) == -4.0
    assert callable(rhs._compiled_fn)

    restored = pickle.loads(pickle.dumps(rhs))
    assert restored.share_operands
    assert restored.args[0].shared_operand
    assert restored.args[0] is restored.args[1]
    assert not hasattr(restored, "_compiled_fn")
    assert build().scalar_build.compiled is first.scalar_build.compiled


def test_sympy_cache_reuses_rhs_after_numpy_compiles_a_node():
    flat = flatten(_decay_file())
    equation = next(eq for eq in flat.equations if eq.lhs.args == ["Decay.A"])
    rhs = ExprNode("*", [-1, "Decay.A"])
    equation.rhs = rhs
    compiled = _compile_flat_rhs(flat)

    numpy_fn = _compile_expr(rhs)
    assert rhs._compiled_fn is numpy_fn
    assert _compile_flat_rhs(flat) is compiled


def test_sympy_cache_rebuilds_unsigned_rhs_after_equation_edit():
    flat = flatten(_decay_file())
    equation = next(eq for eq in flat.equations if eq.lhs.args == ["Decay.A"])
    equation.rhs = ExprNode("*", [-1, "Decay.A"])

    # Simulate legacy pre-population with callables but no AST signature.
    legacy = _compile_flat_rhs(flat)
    legacy._signature = None
    equation.rhs.args[0] = -2

    problem = esm_problem(flat, (0.0, 1.0), compiler="sympy")
    result = solve(problem, alg="RK45", reltol=1e-8, abstol=1e-10)
    assert result.retcode is ReturnCode.Success
    assert result.y[result.vars.index("Decay.A"), -1] == pytest.approx(np.exp(-2))
    assert flat._simulate_compile_cache is not legacy


def test_compile_flat_rhs_returns_parametric_form():
    """_compile_flat_rhs returns vector functions taking states + parameters."""
    flat = flatten(_decay_file())
    compiled = _compile_flat_rhs(flat)

    assert "Decay.A" in compiled.state_names
    assert "Decay.B" in compiled.state_names
    assert "Decay.k" in compiled.parameter_names

    # rhs_vector_func signature: state args followed by parameter args.
    n_states = len(compiled.state_names)
    n_params = len(compiled.parameter_names)
    args = [1.0] * n_states + [0.5] * n_params
    out = compiled.rhs_vector_func(*args)
    assert len(out) == n_states


def test_simulate_rechecks_cached_rhs_after_pass_changes_and_equation_edits():
    flat = flatten(_decay_file())
    equation = flat.equations[0]
    equation.rhs = ExprNode("^", ["Decay.A", 2])

    def build(passes=None):
        return esm_problem(
            flat, (0.0, 1.0), u0={"A": 2.0, "B": 0.0}, compiler="sympy", passes=passes
        )

    build()
    lowered_cache = flat._simulate_compile_cache
    build()
    assert flat._simulate_compile_cache is lowered_cache
    assert equation.rhs.op == "^"

    equation.rhs.args[1] = 3
    rhs, state, _ = _rhs_of(build())
    edited_cache = flat._simulate_compile_cache
    assert edited_cache is not lowered_cache
    assert rhs(0.0, state)[0] == 8.0

    build("power_lowering=off")
    assert flat._simulate_compile_cache is not edited_cache


# ----------------------------------------------------------------------------
# Public ``cse`` kwarg (esm-7tw): downstream consumers (e.g. ESM's inline-test
# runner) need to build with cse=False without hand-building
# _CompiledRhs to flip the lambdify flag.
# ----------------------------------------------------------------------------


def test_simulate_accepts_cse_kwarg_and_matches_default():
    """esm_problem(..., cse=False) produces the same trajectory as the default."""
    flat = flatten(_decay_file())
    r_default = solve(esm_problem(flat, (0.0, 1.0), u0={"A": 1.0, "B": 0.0}))
    r_no_cse = solve(esm_problem(flat, (0.0, 1.0), u0={"A": 1.0, "B": 0.0}, cse=False))
    assert (r_default.retcode is ReturnCode.Success) and (r_no_cse.retcode is ReturnCode.Success)
    a_idx = r_default.vars.index("Decay.A")
    assert abs(r_default.y[a_idx, -1] - r_no_cse.y[a_idx, -1]) < 1e-8


def test_simulate_caches_cse_true_and_false_independently():
    """Flipping cse must not invalidate the other compile's cache."""
    flat = flatten(_decay_file())

    solve(esm_problem(flat, (0.0, 1.0), u0={"A": 1.0, "B": 0.0}, compiler="sympy"))
    cse_true_cache = flat._simulate_compile_cache
    assert cse_true_cache is not None
    assert getattr(flat, "_simulate_compile_cache_no_cse", None) is None

    solve(esm_problem(flat, (0.0, 1.0), u0={"A": 1.0, "B": 0.0}, cse=False, compiler="sympy"))
    cse_false_cache = flat._simulate_compile_cache_no_cse
    assert cse_false_cache is not None
    # cse=True cache untouched.
    assert flat._simulate_compile_cache is cse_true_cache
    # The two compiles produce different lambdified callables.
    assert cse_false_cache.rhs_vector_func is not cse_true_cache.rhs_vector_func


def test_simulate_recompiles_when_the_lowered_rhs_changes():
    flat = flatten(_decay_file())
    equation = next(eq for eq in flat.equations if eq.lhs.args == ["Decay.A"])
    equation.rhs = ExprNode("^", [2, 2])

    prob = esm_problem(flat, (0.0, 1.0), compiler="sympy")
    first = solve(prob)
    compile1 = flat._simulate_compile_cache
    assert first.retcode is ReturnCode.Success
    a_idx = first.vars.index("Decay.A")
    assert first.y[a_idx, -1] == pytest.approx(5.0)
    repeated = esm_problem(flat, (0.0, 1.0), compiler="sympy")
    assert remake(repeated, u0={"A": 2.0}).scalar_build.compiled is compile1

    equation.rhs.args[0] = 3
    second = solve(esm_problem(flat, (0.0, 1.0), compiler="sympy"))
    assert second.retcode is ReturnCode.Success
    assert flat._simulate_compile_cache is not compile1
    assert second.y[a_idx, -1] == pytest.approx(10.0)
    assert equation.rhs.op == "^"


def test_compile_flat_rhs_cse_false_skips_lambdify_cse():
    """_compile_flat_rhs(flat, cse=False) is the documented bypass for the
    lambdify CSE pass and stores its result under a separate cache attribute."""
    flat = flatten(_decay_file())
    compiled = _compile_flat_rhs(flat, cse=False)
    assert compiled is flat._simulate_compile_cache_no_cse
    # And the legacy attribute is reserved for the cse=True compile.
    assert getattr(flat, "_simulate_compile_cache", None) is None
