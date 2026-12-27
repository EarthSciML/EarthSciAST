"""Saving the operator calls of a loaded document (esm-spec §9.6.4 rule 5, "Load
preservation").

The load expands every ``apply_operator`` reference and leaves with each
expansion the reference it came from: on the root node
(``ExprNode.template_source``), on the name (``AppliedName.template_source``), or,
for a literal, which can carry nothing, beside it (``ExprNode.template_literals``,
``Equation._template_literals``, ``EsmFile.template_literals``). A save writes the
reference wherever expanding it against the definitions being saved gives exactly
what the document holds there. An expansion that was edited is written as it
stands, with the references inside it that were not.
"""

from __future__ import annotations

from collections.abc import Callable, Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import fields
from typing import Any

from .esm_types import AppliedName, EsmFile, Expr, ExprNode

#: Marks a save does not compare: they depend on where the expansion stands, or
#: on how the load shared equal nodes.
_NOT_COMPARED = frozenset(
    {"template_dead_shapes", "substituted_exponent", "share_operands", "shared_operand"}
)
_COMPARED_FIELDS = tuple(f.name for f in fields(ExprNode) if f.name not in _NOT_COMPARED)


def _same_expansion(current: Any, image: Any) -> bool:
    """Whether two expressions are equal in structure and in the reference each
    part came from. A pair of shared objects is read once."""
    # The value keeps the pair alive, so no id is reused.
    seen: dict[tuple[int, int], tuple[Any, Any]] = {}

    def same(a: Any, b: Any) -> bool:
        if a is b:
            return True
        if type(a) is not type(b):
            return False
        if isinstance(a, AppliedName):
            return str(a) == str(b) and same(a.template_source, b.template_source)
        if not isinstance(a, (ExprNode, list, tuple, dict)):
            return bool(a == b)
        if (id(a), id(b)) in seen:
            return True
        seen[id(a), id(b)] = (a, b)
        if isinstance(a, ExprNode):
            return all(same(getattr(a, name), getattr(b, name)) for name in _COMPARED_FIELDS)
        if isinstance(a, dict):
            return a.keys() == b.keys() and all(same(v, b[k]) for k, v in a.items())
        return len(a) == len(b) and all(map(same, a, b))

    return same(current, image)


class SavedCalls:
    """The references of one component's expressions, for a save that writes the
    definitions ``registry`` with it. ``canonical`` gives a raw JSON value as a
    save writes it."""

    def __init__(
        self, registry: dict[str, Any], enums: dict[str, Any], canonical: Callable[[Any], Any]
    ) -> None:
        self._registry = registry
        self._enums = enums
        self._canonical = canonical
        # By the reference's id; each entry holds the reference, its expansion
        # and the reference to write.
        self._images: dict[int, tuple[Any, Any, Any]] = {}

    def of(self, current: Expr, source: dict[str, Any] | None) -> dict[str, Any] | None:
        """The reference to write for ``current``, which was expanded from
        ``source``; ``None`` when it no longer is that expansion."""
        if source is None:
            return None
        if id(source) not in self._images:
            self._images[id(source)] = (source, *self._expand(source))
        _, image, written = self._images[id(source)]
        # A serialized literal holder may already have folded 3.0 to 3.
        if isinstance(image, float) and type(current) is int:
            image = self._canonical(image)
        if written is None or not _same_expansion(current, image):
            return None
        return self._canonical(written)

    def _expand(self, source: dict[str, Any]) -> tuple[Any, Any]:
        """``source`` expanded as the load does it, and lowered; both ``None``
        when it does not expand against the registry."""
        from .enums import _lower_expr, lower_enum_ops_for_file
        from .lower_expression_templates import (
            ExpressionTemplateError,
            _expand_all,
            marking_template_origins,
        )
        from .parse import _parse_expression

        try:
            with marking_template_origins():
                image = _parse_expression(_expand_all(source, self._registry, ""), {})
        except ExpressionTemplateError:
            return None, None
        if self._enums:
            # The load lowers enums after it expands (esm-spec §9.3), so those
            # of a binding are still in the reference.
            image = _lower_expr(image, self._enums, {})
            source = lower_enum_ops_for_file({"enums": self._enums}, source)
        return image, source


_SAVED_CALLS: ContextVar[SavedCalls | None] = ContextVar("_SAVED_CALLS", default=None)


@contextmanager
def saving_calls(calls: SavedCalls | None) -> Iterator[None]:
    """While active, expressions are serialized with the references ``calls``
    finds unchanged. Without it they are serialized as they stand."""
    token = _SAVED_CALLS.set(calls)
    try:
        yield
    finally:
        _SAVED_CALLS.reset(token)


def saved_call(current: Expr, source: dict[str, Any] | None) -> dict[str, Any] | None:
    """The reference to write for ``current`` in the save in progress, if any."""
    calls = _SAVED_CALLS.get()
    return None if calls is None else calls.of(current, source)


def restore_literals(holder: Any, sources: dict[str, dict[str, Any]] | None) -> None:
    """Write, in the serialized ``holder``, the reference of each literal of
    ``sources`` (by JSON pointer from ``holder``, without the leading ``/``) that
    is still there."""
    for position, source in (sources or {}).items():
        *path, last = (s.replace("~1", "/").replace("~0", "~") for s in position.split("/"))
        at = holder
        try:
            for step in path:
                at = at[int(step) if isinstance(at, list) else step]
            key = int(last) if isinstance(at, list) else last
            value = at[key]
        except (KeyError, IndexError, ValueError, TypeError):
            continue  # An edit removed the place.
        if isinstance(value, (int, float)):
            call = saved_call(value, source)
            if call is not None:
                at[key] = call


def component_calls(file: EsmFile, canonical: Callable[[Any], Any]) -> dict[str, SavedCalls]:
    """The :class:`SavedCalls` of each component ``file`` keeps definitions for,
    keyed as ``file.component_templates``."""
    return {
        key: SavedCalls(block, file.enums or {}, canonical)
        for key, block in file.component_templates.items()
    }
