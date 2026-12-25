"""The entry points of the ``jax`` compiler that are not there yet refuse by name."""

from __future__ import annotations

import ast
import importlib.util
import inspect
import pkgutil

import pytest

import earthsci_ast as esa
from earthsci_ast import jax_compiler
from earthsci_ast.compiler import CompilerRefusedRuleError


def _refuses(function: ast.FunctionDef) -> bool:
    """Whether the body, after the docstring, only raises ``not_provided``."""
    last = function.body[-1]
    return (
        len(function.body) <= 2
        and isinstance(last, ast.Raise)
        and isinstance(last.exc, ast.Call)
        and isinstance(last.exc.func, ast.Name)
        and last.exc.func.id == "not_provided"
    )


def _entry_points() -> list[tuple[str, str]]:
    """The module and name of each function that does nothing but refuse. One that
    gets a body leaves this list."""
    found = []
    for info in pkgutil.iter_modules(jax_compiler.__path__):
        module = importlib.util.find_spec(f"{jax_compiler.__name__}.{info.name}")
        tree = ast.parse(module.loader.get_source(module.name))
        found += [
            (module.name, node.name)
            for node in tree.body
            if isinstance(node, ast.FunctionDef) and _refuses(node)
        ]
    return found


@pytest.mark.parametrize(("module", "name"), _entry_points())
def test_an_entry_point_without_a_body_refuses_by_name(module: str, name: str) -> None:
    function = getattr(importlib.import_module(module), name)
    required = {
        p.name: None
        for p in inspect.signature(function).parameters.values()
        if p.default is inspect.Parameter.empty
    }
    with pytest.raises(CompilerRefusedRuleError, match=f"`{name}`") as info:
        function(**required)
    assert info.value.compiler == "jax"
    assert info.value.code == "compiler_refused_rule"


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
