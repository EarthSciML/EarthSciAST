"""Equal expression subtrees of a document as one object, and one scan of it.

A planner writes an expression out in full, so a document can repeat a few
hundred distinct subtrees tens of thousands of times. :func:`share_expressions`
gives every group of equal expression nodes one ``dict``. The passes that visit
a node object once, as they must over a template expansion (which splices bodies
by reference), then cost in proportion to the distinct nodes.

Sharing is for a tree nobody edits: writing to one occurrence writes to all of
them. The public loaders hand their tree to the caller and so never share.
:func:`~earthsci_ast.problem.esm_problem` keeps the document it loads to itself
and loads it under :func:`sharing_expressions`.
"""

from __future__ import annotations

import contextlib
import copy
from collections.abc import Iterator
from contextvars import ContextVar
from dataclasses import dataclass, field
from typing import Any

__all__ = [
    "Vocabulary",
    "share_expressions",
    "sharing_expressions",
    "sharing_is_on",
    "vocabulary",
]

_SHARING: ContextVar[bool] = ContextVar("sharing_expressions", default=False)


@contextlib.contextmanager
def sharing_expressions() -> Iterator[None]:
    """While active, a load shares the equal expression subtrees of every
    document it reads, in the raw JSON and in the typed tree, and a flatten
    names a shared subtree's variables once, in one shared result."""
    token = _SHARING.set(True)
    try:
        yield
    finally:
        _SHARING.reset(token)


def sharing_is_on() -> bool:
    """Whether a :func:`sharing_expressions` block is active."""
    return _SHARING.get()


def share_expressions(document: Any) -> Any:
    """A copy of a JSON value in which equal expression nodes (objects whose
    ``op`` is a string), with everything inside them, are one object.

    Equal means the same JSON text: the same keys in the same order, and numbers
    of the same type and value. The containers outside expression nodes are
    copied one for one, since a load edits some of them in place. A node with an
    ``id``, and so every node around it, stays an object of its own: an ``id``
    names one node, and a second node with the same one is an error that a
    reference check has to see.
    """
    # The one copy of each distinct container met inside an expression node, by
    # what it holds: its keys, and for each item a string itself, the id of a
    # container's own one copy, or the type and value of any other scalar. The
    # table keeps the copies alive, so an id names one object throughout.
    copies: dict[tuple, Any] = {}
    # The copy of each input container already met: the input may share too.
    done: dict[int, Any] = {}
    # Copies that stand for one input object only, kept alive for their ids.
    own: list[Any] = []

    def identity(x: Any) -> Any:
        if x is None or isinstance(x, str):
            return x
        if isinstance(x, float):
            # ``repr`` tells -0.0 from 0.0, and a NaN is equal to a NaN here.
            return (x.__class__, x if x and x == x else repr(x))
        if isinstance(x, (bool, int)):
            return (x.__class__, x)
        return id(x)

    def shared(x: Any) -> Any:
        cls = x.__class__
        if cls is not dict and cls is not list:
            if x is None or isinstance(x, (str, int, float)):
                return x
            own.append(copy.deepcopy(x))
            return own[-1]
        found = done.get(id(x))
        if found is None:
            if cls is dict:
                values = [shared(v) for v in x.values()]
                key = (dict, *x, *map(identity, values))
                if "id" in x:
                    found = dict(zip(x, values))
                    own.append(found)
                else:
                    found = copies.get(key)
                    if found is None:
                        found = copies[key] = dict(zip(x, values))
            else:
                found = [shared(v) for v in x]
                found = copies.setdefault((list, *map(identity, found)), found)
            done[id(x)] = found
        return found

    def fresh(x: Any) -> Any:
        if isinstance(x, dict):
            if isinstance(x.get("op"), str):
                return shared(x)
            return {k: fresh(v) for k, v in x.items()}
        if isinstance(x, list):
            return [fresh(v) for v in x]
        return shared(x)

    return fresh(document)


@dataclass
class Vocabulary:
    """What a document spells anywhere in it, so that a pass looking for one
    spelling can be skipped when the document does not have it."""

    #: Every string ``op`` of an object.
    ops: set[str] = field(default_factory=set)
    #: Every object key.
    keys: set[str] = field(default_factory=set)
    #: Whether some ``D`` has a ``wrt`` other than ``"t"``.
    derivative_off_time: bool = False
    broadcasts_neg: bool = False


def vocabulary(document: Any) -> Vocabulary:
    """One walk of a JSON value, visiting an object that occurs again once."""
    found = Vocabulary()
    ops, keys = found.ops, found.keys
    seen: set[int] = set()
    stack = [document]
    while stack:
        node = stack.pop()
        if isinstance(node, dict):
            if id(node) in seen:
                continue
            seen.add(id(node))
            keys.update(node)
            op = node.get("op")
            if isinstance(op, str):
                ops.add(op)
                if op == "broadcast" and node.get("fn") == "neg":
                    found.broadcasts_neg = True
                if op == "D" and node.get("wrt") not in (None, "t"):
                    found.derivative_off_time = True
            stack.extend(v for v in node.values() if isinstance(v, (dict, list)))
        elif isinstance(node, list):
            stack.extend(v for v in node if isinstance(v, (dict, list)))
    return found
