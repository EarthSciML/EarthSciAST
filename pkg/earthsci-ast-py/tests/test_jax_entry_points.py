"""Which compilers have the programs of the public surface."""

from __future__ import annotations

import pytest

import earthsci_ast as esa


@pytest.mark.parametrize("name", ["rhs_program", "initial_state", "compile_kernels"])
@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_other_compilers_do_not_provide_programs(name: str, compiler: str) -> None:
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "Decay"},
        "models": {
            "M": {
                "variables": {"u": {"type": "unknown", "default": 1.0}},
                "equations": [
                    {
                        "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                        "rhs": {"op": "neg", "args": ["u"]},
                    }
                ],
            }
        },
    }
    problem = esa.esm_problem(document, (0.0, 1.0), compiler=compiler)
    arguments = [problem, []] if name == "compile_kernels" else [problem]
    with pytest.raises(esa.CompilerUnavailableError, match=f"`{name}`.*compiler='jax'") as info:
        getattr(esa, name)(*arguments)
    assert info.value.value == compiler
