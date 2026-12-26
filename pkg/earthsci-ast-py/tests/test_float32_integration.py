"""A state that is stored in binary32 (CONFORMANCE_SPEC §5.18.5)."""

import pytest
from conftest import CONFORMANCE_DIR

import earthsci_ast as esa
from earthsci_ast.problem import Float32UnsupportedError

FIXTURE = CONFORMANCE_DIR / "precision_integration" / "vanishing_increment.esm"


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_compilers_without_binary32_refuse_the_state(compiler: str) -> None:
    with pytest.raises(Float32UnsupportedError) as error:
        esa.esm_problem(str(FIXTURE), (0.0, 100.0), compiler=compiler)
    assert error.value.code == "float32_unsupported"


@pytest.mark.parametrize("method", ["RK23", "RK45", "DOP853", "Radau", "BDF", "LSODA"])
def test_an_increment_below_the_precision_of_the_state_vanishes(jax, method: str) -> None:
    """``x`` is exactly 1 at every step. A state that is carried in binary64 and
    rounded in the output reaches about 1.000001."""
    solution = esa.solve(esa.esm_problem(str(FIXTURE), (0.0, 100.0), compiler="jax"), alg=method)
    assert solution.retcode == esa.ReturnCode.Success, solution.message
    assert set(solution["M.x"].tolist()) == {1.0}
