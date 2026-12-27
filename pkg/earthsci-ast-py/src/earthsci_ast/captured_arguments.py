"""Where the arguments of a call land in the body of the called definition
(esm-spec §9.6.3 constraint 5, "Captured arguments").

Substitution puts an argument where the body spells the parameter. When a loop
is around the parameter there, and the argument reads a name that the loop
binds, the expansion reads the loop index. What a definition's expansion puts
around each of its parameters is computed once, without expanding anything.
"""

from __future__ import annotations

from collections.abc import Collection
from typing import Any

from .json_walk import APPLY_OP, _is_object
from .lower_expression_templates import _tpl_binders, _tpl_children, _tpl_join_names

#: The definition whose body reads a parameter inside a loop, and the parameter.
_Origin = tuple[str, str]

#: The loops around an expression, each with the parameter that brought the
#: expression into it, or ``None`` for a loop of the body the expression is in.
_Around = dict[str, "_Origin | None"]


class _Landing:
    """What an expansion does with the names it is given: ``params`` — for each
    parameter it reads, the loops around it; ``names`` — the names it reads that
    are no parameter and that no loop in it binds; ``captured`` — the names its
    own calls pass into a loop of that name; ``loop_params`` — the parameters
    that name a loop."""

    __slots__ = ("params", "always", "names", "captured", "loop_params")

    def __init__(self) -> None:
        self.params: dict[str, dict[str, _Origin]] = {}
        # Intersection across reads, alongside the union in params.
        self.always: dict[str, set[str]] = {}
        self.names: set[str] = set()
        self.captured: dict[str, _Origin] = {}
        self.loop_params: set[str] = set()


class CapturedArguments:
    """Finds the captured arguments of the calls that ``definitions``, the
    registry of a component, resolves."""

    def __init__(self, definitions: dict[str, Any]) -> None:
        self._definitions = definitions
        self._landings: dict[tuple[str, tuple[tuple[str, str], ...]], _Landing] = {}

    def find(
        self, call: dict, bound: frozenset[str], declared: Collection[str]
    ) -> tuple[str, str, str] | None:
        """The first name of ``declared`` that the reference ``call``, or a call
        in the body it names, passes into a loop of that name, with the
        definition and the parameter that is read there. ``call`` stands inside
        loops over ``bound``, whose names are loop indices."""
        callee = self.callee(call, {})
        captured = callee.captured
        if any(not loops.keys().isdisjoint(declared) for loops in callee.params.values()):
            out = _Landing()
            _LandingWalk(self, "", {}, out).walk(call, bound, frozenset(), {})
            captured = out.captured
        name = min((n for n in captured if n in declared), default=None)
        return None if name is None else (name, *captured[name])

    def callee(self, call: dict, loop_names: dict[str, str]) -> _Landing:
        """The :class:`_Landing` of what the reference ``call`` names. The call
        stands in a body whose parameters give loops the names ``loop_names``."""
        name = call["name"]
        generic = self._landing(name, ())
        if not generic.loop_params:
            return generic
        given = call.get("bindings") or {}
        named = ((p, given.get(p)) for p in sorted(generic.loop_params))
        return self._landing(
            name, tuple((p, loop_names.get(v, v)) for p, v in named if isinstance(v, str))
        )

    def loops_named_by(self, call: dict, param: str, loop_names: dict[str, str]) -> frozenset[str]:
        """The names, as ``call`` spells them, that it gives by other parameters
        to loops around ``param``, and that no loop of the body itself has there.
        In the argument for ``param`` such a name is the index of that loop."""
        generic = self._landing(call["name"], ())
        loops = generic.params.get(param, {}).keys()
        own = loops - generic.loop_params
        bindings = call.get("bindings") or {}
        named = (bindings.get(p) for p in loops & generic.loop_params)
        return frozenset(v for v in named if isinstance(v, str) and loop_names.get(v, v) not in own)

    def _landing(self, name: str, loop_names: tuple[tuple[str, str], ...]) -> _Landing:
        """The :class:`_Landing` of the definition ``name`` for a call that binds
        ``loop_names`` to the parameters which name its loops. Computed once."""
        out = self._landings.get((name, loop_names))
        if out is None:
            out = self._landings[name, loop_names] = _Landing()
            decl = self._definitions.get(name, {})
            params = {p: p for p in decl.get("params", ())} | dict(loop_names)
            walk = _LandingWalk(self, name, params, out).walk
            walk(decl.get("body"), frozenset(), frozenset(), {})
        return out


class _LandingWalk:
    """Fills ``out`` from the body of ``definition``, whose parameters are
    ``params``, each with the name it gives a loop; or from a call in a field of
    a component, which has no parameters.

    ``bound`` holds the names of the loops around an expression where it is
    written, and ``indices`` the names that are a loop's index there: those of the
    parameters that name one, and those the call gives a loop. ``around`` holds
    the loops that are around the expression in the expansion: those same loops,
    and those of the definitions it is passed to."""

    def __init__(
        self, arguments: CapturedArguments, definition: str, params: dict[str, str], out: _Landing
    ) -> None:
        self.arguments = arguments
        self.definition = definition
        self.params = params
        self.out = out

    def walk(
        self,
        x: Any,
        bound: frozenset[str],
        indices: frozenset[str],
        around: _Around,
        always: frozenset[str] = frozenset(),
        mixed: frozenset[str] = frozenset(),
    ) -> None:
        if isinstance(x, str):
            if x in indices:
                return
            if x not in self.params:
                self._name(x, bound, {} if x in mixed else around)
            else:
                self.out.always.setdefault(x, set(always)).intersection_update(always)
                lands = self.out.params.setdefault(x, {})
                for loop, origin in around.items():
                    if x in mixed and loop == self.params[x]:
                        continue
                    lands.setdefault(loop, origin or (self.definition, x))
        elif not _is_object(x):
            return
        elif x.get("op") == APPLY_OP:
            self._call(x, bound, indices, around, always, mixed)
        elif x.get("op") != "enum":  # its `args` name an enum and a member
            symbols = _tpl_binders(x)
            if symbols:
                # A `ranges` key is no substitution site (esm-spec §9.6.1).
                keys = set(x["ranges"]) if _is_object(x.get("ranges")) else set()
                own = (symbols - (keys - set(x.get("output_idx") or ()))) & self.params.keys()
                self.out.loop_params |= own
                loops = keys | (symbols - own) | {self.params[p] for p in own}
                bound, indices = bound | loops, indices | own
                always = always | loops
                around = {**around, **dict.fromkeys(loops)}
            for child in (*_tpl_join_names(x), *_tpl_children(x)):
                self.walk(child, bound, indices, around, always, mixed)

    def _name(self, name: str, bound: frozenset[str], around: _Around) -> None:
        """Read ``name``, which is no parameter of this body."""
        if name in bound:
            return
        self.out.names.add(name)
        origin = around.get(name)
        if origin is not None:
            self.out.captured.setdefault(name, origin)

    def _call(
        self,
        x: dict,
        bound: frozenset[str],
        indices: frozenset[str],
        around: _Around,
        always: frozenset[str],
        mixed: frozenset[str],
    ) -> None:
        callee = self.arguments.callee(x, self.params)
        for name in callee.names:
            self._name(name, bound, around)
        for name, origin in callee.captured.items():
            self.out.captured.setdefault(name, origin)
        for param, given in (x.get("bindings") or {}).items():
            if param in callee.loop_params and isinstance(given, str) and given in self.params:
                self.out.loop_params.add(given)
            # The expansion does not hold an argument the called body does not read.
            if param in callee.params:
                named = self.arguments.loops_named_by(x, param, self.params)
                certain = callee.always[param]
                lands = callee.params[param]
                # Only reads inside every occurrence of a named loop disappear.
                # A mixed read survives, exempt from this loop alone.
                partial = {v for v in named if self.params.get(v, v) not in certain}
                exempt = {v for v in mixed if self.params.get(v, v) not in lands}
                exempt.update(
                    v for v in partial if self.params.get(v, v) not in around or v in mixed
                )
                self.walk(
                    given,
                    bound,
                    indices | (named - partial),
                    {**lands, **around},
                    always | certain,
                    frozenset(exempt),
                )
