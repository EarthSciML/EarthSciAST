"""The Python binding's public surface: ``__all__`` is sound, and the API manifest sees it.

``scripts/gen-api-surface.py`` builds that manifest (API_SPEC.md §9) by reading
``__all__`` as text and inferring each kind from the spelling. These tests hold
both assumptions against the imported package.
"""

from __future__ import annotations

import importlib.util
import inspect
from pathlib import Path
from types import ModuleType

import pytest

import earthsci_ast

REPO_ROOT = Path(__file__).resolve().parents[3]


@pytest.fixture(scope="module")
def generator() -> ModuleType:
    path = REPO_ROOT / "scripts" / "gen-api-surface.py"
    spec = importlib.util.spec_from_file_location("gen_api_surface", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_all_is_a_set() -> None:
    """__all__ must not repeat a name -- duplicates hide surface changes."""
    dupes = sorted({n for n in earthsci_ast.__all__ if earthsci_ast.__all__.count(n) > 1})
    assert not dupes, f"duplicate entries in __all__: {dupes}"


def test_every_exported_name_resolves() -> None:
    """__all__ must not name an attribute that does not exist."""
    unresolved = sorted(n for n in earthsci_ast.__all__ if not hasattr(earthsci_ast, n))
    assert not unresolved, f"__all__ names unresolvable attributes: {unresolved}"


def test_generator_reads_every_exported_name(generator: ModuleType) -> None:
    """A name added to __all__ in a form the generator cannot read as text would
    be missing from the API reference."""
    unread = sorted(set(earthsci_ast.__all__) - set(generator._ex.extract_python()))
    assert not unread, f"scripts/extract-api-surface.py does not find: {unread}"


def test_inferred_kinds_match_python_objects(generator: ModuleType) -> None:
    """A symbol the manifest calls a type must be a type in Python, and so on.
    A name that breaks the spelling rule belongs in the generator's KIND_OVERRIDES."""
    mismatches = []
    for name in earthsci_ast.__all__:
        obj = getattr(earthsci_ast, name, None)
        kind = generator.KIND_OVERRIDES.get(("python", name)) or generator.kind_of(name)
        is_error = inspect.isclass(obj) and issubclass(obj, BaseException)
        if kind == "error" and not is_error:
            mismatches.append(f"{name}: inferred error, is {type(obj).__name__}")
        elif kind == "type" and (is_error or inspect.isroutine(obj)):
            mismatches.append(f"{name}: inferred type, is {type(obj).__name__}")
        elif kind == "function" and inspect.isclass(obj):
            mismatches.append(f"{name}: inferred function, is a class")
    assert not mismatches, "\n  ".join(["wrong kinds:", *mismatches])
