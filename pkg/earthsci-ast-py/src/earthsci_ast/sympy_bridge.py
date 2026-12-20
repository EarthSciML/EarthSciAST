"""SymPy bridge for the Python simulation tier.

Bridges ESM AST expressions to SymPy and compiles them to NumPy callables
via :func:`sympy.lambdify`. This module owns:

* :func:`_flat_to_sympy_rhs` / :func:`_observed_to_sympy_value_exprs` —
  build per-state / per-observed SymPy expressions from a
  :class:`FlattenedSystem` with scalar algebraic-equation elimination.
* :class:`_CompiledRhs` and :func:`_compile_flat_rhs` — the lambdify +
  CSE compile that dominates ``solve()`` wall time on large mechanisms.
* :class:`_EsmNumPyPrinter`, :func:`_boolean_aware_cse` and :func:`_lambdify`
  — the NumPy code printer every lambdify in this tier goes through, which
  fixes SymPy's float-valued printing of BOOLEAN-valued ``Piecewise``/``ITE``
  (esm issue #192). Numeric selections keep SymPy's own printing untouched.

The ESM ``Expr`` → SymPy converter itself (:func:`_expr_to_sympy`), the
NaN-safe abs placeholder (:class:`_ess_numeric_abs`, esm-5gk), and
:class:`SimulationError` live in :mod:`.expression` — the single shared
converter for both the public ``to_sympy`` API and this simulation tier —
and are re-imported here so existing ``sympy_bridge`` imports keep working.

``simulation.py`` imports from this module and handles the SciPy
``solve_ivp`` wiring, event handling, and array-op interpreter path.
"""

from __future__ import annotations

import pickle
from dataclasses import dataclass, field, fields
from io import BytesIO
from typing import Any, Callable

import numpy as np
import sympy as sp
from sympy.logic.boolalg import Boolean
from sympy.printing.numpy import NumPyPrinter

from . import special_functions
from .error_handling import ErrorCode
from .esm_types import ExprNode

# _ess_numeric_abs is re-exported for existing importers (tests, simulation
# diagnostics) even though this module only references it by name inside
# _LAMBDIFY_MODULES.
from .expression import (  # noqa: F401
    SimulationError,
    UnsupportedConstructError,
    _ess_numeric_abs,
    _ess_pow,
    _expr_to_sympy,
)
from .flatten import FlattenedSystem
from .numpy_interpreter import _apply_div, _apply_pow

# Module-mapping handed to every :func:`_lambdify` call in this tier (which is
# every lambdify in it — there are no bare ``sp.lambdify`` call sites left).
# The opaque placeholders ``_expr_to_sympy`` emits resolve here:
# ``_ess_numeric_abs`` to ``numpy.abs`` and ``_ess_loggamma`` (ln|Γ|) to the
# binding's log-gamma. numpy has no ``gamma`` / ``erf`` / ``erfc``, and
# ``polygamma`` is what SymPy writes for the derivative of ``gamma`` /
# ``loggamma``; all of them resolve to :mod:`.special_functions` (the standard
# library on scalars, scipy or the standard library elementwise on arrays;
# polygamma needs scipy).
_LAMBDIFY_MODULES = [
    {
        "_ess_numeric_abs": np.abs,
        "_ess_div": _apply_div,
        "_ess_pow": _apply_pow,
        "_ess_loggamma": special_functions.loggamma,
        "gamma": special_functions.gamma,
        "erf": special_functions.erf,
        "erfc": special_functions.erfc,
        "polygamma": special_functions.polygamma,
        "digamma": special_functions.digamma,
    },
    "numpy",
]


def _unbalanced(detail: str) -> SimulationError:
    """An ``equation_count_mismatch`` refusal (esm-spec §4.9.4) as an exception.

    The ``code`` attribute is what tells a caller that this is a DIAGNOSTIC the
    binding decided to emit, not an accident of lowering: ``problem`` tolerates
    a state-free document whose body the SymPy tier cannot lower, and must not
    swallow a refusal along with it.
    """
    error = SimulationError(f"{ErrorCode.EQUATION_COUNT_MISMATCH.value}: {detail}")
    error.code = ErrorCode.EQUATION_COUNT_MISMATCH.value
    return error


def _is_boolean_atom(value: Any) -> bool:
    """True when ``value`` is boolean-valued *by construction*.

    Relationals (``a < b``), ``And``/``Or``/``Not``/``Xor``, ``ITE`` and the
    ``BooleanTrue``/``BooleanFalse`` singletons all subclass
    :class:`~sympy.logic.boolalg.Boolean` WITHOUT subclassing
    :class:`~sympy.core.expr.Expr`.

    The ``not isinstance(value, sp.Expr)`` half is load-bearing:
    :class:`~sympy.core.symbol.Symbol` (and :class:`~sympy.core.symbol.Dummy`,
    which is what ``lambdify(dummify=True)`` and CSE hand back) subclass BOTH,
    so a bare ``isinstance(value, Boolean)`` test is true of every ORDINARY
    NUMERIC VARIABLE. Using that alone would classify the everyday
    ``ifelse(c, x, y)`` — branch values are two plain symbols — as boolean.
    """
    return isinstance(value, Boolean) and not isinstance(value, sp.Expr)


class _EsmNumPyPrinter(NumPyPrinter):
    """NumPy code printer that keeps BOOLEAN-valued selections boolean.

    SymPy's :class:`~sympy.printing.numpy.NumPyPrinter` lowers every
    ``Piecewise`` — and every ``ITE``, which it first rewrites to a
    ``Piecewise`` — to ``numpy.select(conds, vals, default=numpy.nan)``.
    ``numpy.select`` with a ``nan`` default always returns a FLOAT array, so a
    selection whose branch values are themselves booleans comes back as
    ``0.0``/``1.0`` instead of ``False``/``True``. Feeding that float back in
    as the condition of an enclosing ``select`` is what raises

        invalid entry 0 in condlist: should be boolean ndarray

    Such boolean-valued selections are routine in ESM models: ``ifelse``
    lowers to ``Piecewise``, and a relational over an ``ifelse`` result —
    ``ifelse(ζ <= 1, …)`` where ``ζ`` is itself an ``ifelse`` — folds at
    construction time into ``Piecewise((a <= 1, c), (b <= 1, True))``, which
    SymPy canonicalizes to ``ITE`` when it lands in a condition slot.

    Without CSE this stays invisible: the enclosing ``_print_Piecewise``
    special-cases a condition containing ``ITE`` and routes it through
    ``simplify_logic``, which emits ``logical_and``/``logical_or``. With
    ``cse=True`` the shared ``ITE`` is hoisted into its own temporary
    (``x19 = …``), so it is printed on its own — never as a condition — and
    the ``simplify_logic`` escape hatch never fires. That is why the failure
    in issue #192 is CSE-only, and why the fix belongs in the printer rather
    than in the CSE step: a boolean selection printed in ANY position must
    stay boolean.

    Only a selection this printer can PROVE is boolean is rerouted; everything
    else falls through to ``super()``, so numeric ``Piecewise`` printing —
    including its ``default=nan`` "undefined outside the conditions" sentinel
    and its float promotion — is untouched. The boolean form keeps
    ``numpy.select``'s flat shape (one call, not one per branch, so a wide
    selection cannot blow CPython's 200-level parenthesis-nesting limit) and
    only swaps the default: ``nan`` has no boolean counterpart, so an
    unmatched boolean selection is ``False``. ESM's ``ifelse`` always emits a
    ``(value, True)`` tail, so that arm is unreachable from a model artifact.

    ``boolean_symbols`` carries the CSE temporaries whose definitions were
    themselves boolean; see :func:`_boolean_aware_cse`. Without it, a boolean
    selection ALL of whose branches were hoisted — ``ITE(e > 0, x0, x1)`` — is
    indistinguishable from a numeric one by inspection alone.
    """

    def __init__(self, settings: dict[str, Any] | None = None) -> None:
        super().__init__(settings)
        #: CSE replacement symbols known to hold a boolean value.
        self.boolean_symbols: set[sp.Symbol] = set()

    def _print_Pow(self, expr: sp.Pow, rational: bool = False) -> str:
        # SymPy represents sqrt as a rational half power. Keep NumPy's sqrt
        # lowering, which preserves the sign of a zero operand.
        if expr.exp == sp.S.Half:
            return super()._print_Pow(expr, rational=rational)
        if expr.exp == -sp.S.Half:
            root = self._print(sp.Pow(expr.base, sp.S.Half, evaluate=False))
            return f"_ess_div(1.0, {root})"
        exponent = expr.exp
        # Like NumPyPrinter, avoid a negative integer power of a NumPy integer.
        if exponent.is_integer and exponent.is_negative:
            exponent = exponent.evalf()
        return f"_ess_pow({self._print(expr.base)}, {self._print(exponent)})"

    def _print_Mul(self, expr: sp.Mul) -> str:
        # SymPy prints a reciprocal factor as division, bypassing _print_Pow.
        # The power-lowering pass also introduces such factors via 1/x.
        numerator, denominator = sp.fraction(expr, exact=True)
        if denominator != 1:
            return f"_ess_div({self._print(numerator)}, {self._print(denominator)})"
        return super()._print_Mul(expr)

    def _print__ess_pow(self, expr: _ess_pow) -> str:
        base, exponent = expr.args
        return f"_ess_pow({self._print(base)}, {self._print(exponent.evalf())})"

    def _value_kind(self, value: Any) -> bool | None:
        """``True`` boolean, ``False`` numeric, ``None`` undetermined."""
        if _is_boolean_atom(value):
            return True
        if isinstance(value, sp.Symbol):
            # A CSE temporary is boolean only if its definition was; an
            # untracked symbol is a model variable, which is always numeric
            # under ESM's type system but is left undetermined so that a
            # single relational sibling still decides the selection.
            return True if value in self.boolean_symbols else None
        if isinstance(value, sp.Piecewise):
            return self.is_boolean_selection(arg.expr for arg in value.args)
        return False

    def is_boolean_selection(self, values: Any) -> bool:
        """True when these branch values make up a boolean-valued selection.

        Requires at least one PROVABLY boolean branch and no provably numeric
        one. All-undetermined (every branch a plain symbol) is the everyday
        numeric ``ifelse(c, x, y)``, so it must answer False.
        """
        found_boolean = False
        for value in values:
            kind = self._value_kind(value)
            if kind is False:
                return False
            if kind is True:
                found_boolean = True
        return found_boolean

    def _print_ITE(self, expr: Any) -> str:
        cond, if_true, if_false = expr.args
        if not self.is_boolean_selection((if_true, if_false)):
            return super()._print_ITE(expr)
        # Two total branches, so ``numpy.where`` needs no default and keeps the
        # branches' dtype.
        return "{}({}, {}, {})".format(
            self._module_format(self._module + ".where"),
            self._print(cond),
            self._print(if_true),
            self._print(if_false),
        )

    def _print_Piecewise(self, expr: Any) -> str:
        if not self.is_boolean_selection(arg.expr for arg in expr.args):
            return super()._print_Piecewise(expr)
        # Mirrors super()'s shape exactly but for ``default``: an ITE-bearing
        # condition still goes through ``simplify_logic``, matching the numeric
        # path so the two cannot drift.
        conds = "[{}]".format(
            ",".join(
                self._print(sp.simplify_logic(arg.cond))
                if arg.cond.has(sp.ITE)
                else self._print(arg.cond)
                for arg in expr.args
            )
        )
        values = "[{}]".format(",".join(self._print(arg.expr) for arg in expr.args))
        return "{}({}, {}, default=False)".format(
            self._module_format(self._module + ".select"), conds, values
        )


def _boolean_aware_cse(printer: _EsmNumPyPrinter) -> Callable:
    """A :func:`sympy.lambdify` ``cse`` hook that classifies its temporaries.

    ``lambdify(cse=True)`` hoists shared subexpressions into ``x0 = …``
    assignments, each printed on its own. A hoisted BOOLEAN subexpression that
    is then referenced only by symbol leaves the printer no way to tell a
    boolean selection from a numeric one — ``ITE(e > 0, x0, x1)`` looks exactly
    like ``ifelse(c, x, y)``. Passing this callable instead of ``cse=True``
    (both are accepted, and it runs before any printing) lets the printer learn
    which temporaries are boolean. :func:`sympy.cse` returns its replacements
    in topological order, so each definition is classified with every
    temporary it can reference already classified.
    """

    def run(exprs: Any) -> Any:
        # ``list=False`` matches what lambdify's own ``cse=True`` branch does,
        # so a list of expressions is not re-wrapped.
        replacements, reduced = sp.cse(exprs, list=False)
        for symbol, replacement in replacements:
            if printer.is_boolean_selection((replacement,)):
                printer.boolean_symbols.add(symbol)
        return replacements, reduced

    return run


def _lambdify(
    args: Any,
    expr: Any,
    modules: Any,
    cse: bool = False,
) -> Callable:
    """:func:`sympy.lambdify` pinned to :class:`_EsmNumPyPrinter`.

    ``lambdify`` only builds its own printer when none is passed, so the
    printer settings it would have chosen for a NumPy module list are
    reproduced here: unqualified names (the generated module does
    ``from numpy import *``), inline printing, and unknown functions — the
    ``_ess_numeric_abs`` placeholder this tier injects through its module
    dict — printed as bare calls.

    The printer is built per call rather than shared: it accumulates the
    boolean CSE temporaries of the expression it is printing, which are
    meaningless to any other call.
    """
    printer = _EsmNumPyPrinter(
        {
            "fully_qualified_modules": False,
            "inline": True,
            "allow_unknown_functions": True,
        }
    )
    cse_arg: Any = _boolean_aware_cse(printer) if cse else False
    # Every symbol becomes a private name before printing. A model variable
    # may share its name with a function the printer writes bare (esm-spec
    # §4.1: op names and variable names are distinct namespaces), and lambdify
    # binds each symbol's NAME in the generated module's namespace, over the
    # module functions: a parameter `gamma` beside `gamma(x)`, or `exp` beside
    # `exp(x)`, would otherwise call the parameter. ``dummify`` alone renames
    # only the parameters, not those namespace entries.
    symbols: set[sp.Symbol] = set()
    _collect_symbols(args, symbols)
    _collect_symbols(expr, symbols)
    private = {s: sp.Dummy() for s in symbols}
    return sp.lambdify(
        _rename_symbols(args, private),
        _rename_symbols(expr, private),
        modules=modules,
        printer=printer,
        cse=cse_arg,
    )


def _collect_symbols(obj: Any, out: set[sp.Symbol]) -> None:
    """Add the symbols of a lambdify argument or expression (nested lists and
    tuples of SymPy objects) to ``out``."""
    if isinstance(obj, (list, tuple)):
        for item in obj:
            _collect_symbols(item, out)
    elif isinstance(obj, sp.Symbol):
        out.add(obj)
    elif isinstance(obj, sp.Basic) or hasattr(obj, "free_symbols"):
        out.update(s for s in obj.free_symbols if isinstance(s, sp.Symbol))


def _rename_symbols(obj: Any, private: dict[sp.Symbol, sp.Symbol]) -> Any:
    """``obj`` with every symbol replaced by its private name."""
    if isinstance(obj, (list, tuple)):
        return type(obj)(_rename_symbols(item, private) for item in obj)
    if hasattr(obj, "xreplace"):
        return obj.xreplace(private)
    return obj


def _topo_sort(names: list[str], deps: dict[str, list[str]], label: str) -> list[str]:
    """Depth-first topological sort (leaves first) of ``names`` by ``deps``.

    Detects cycles (including self-reference) and raises with the offending
    chain so authors can fix the model; ``label`` names the equation class in
    the diagnostic ("algebraic" / "observed").
    """
    sorted_out: list[str] = []
    visited: set[str] = set()
    in_progress: set[str] = set()

    def _visit(name: str, path: list[str]) -> None:
        if name in visited:
            return
        if name in in_progress:
            cycle = path[path.index(name) :] + [name]
            raise SimulationError(f"Cyclic {label} equations detected: " + " -> ".join(cycle))
        in_progress.add(name)
        for dep in deps[name]:
            _visit(dep, path + [name])
        in_progress.discard(name)
        visited.add(name)
        sorted_out.append(name)

    for n in names:
        _visit(n, [])
    return sorted_out


def _flat_to_sympy_rhs(
    flat: FlattenedSystem,
) -> tuple[
    list[str],
    list[str],
    dict[str, sp.Symbol],
    list[sp.Expr],
    list[str],
    dict[str, sp.Expr],
    list[str],
    dict[str, list[str]],
]:
    """Build the SymPy ODE RHS expressions from a FlattenedSystem.

    Performs scalar algebraic-equation classification as part of construction:
    equations of the form ``v = <body>`` (where ``v`` is a state variable that
    has no corresponding ``D(v, t) = …`` differential equation) are treated as
    observed/algebraic. Eager substitution of each algebraic body into the
    others and into the differential RHS is intentionally NOT performed (see the
    Returns note and ``_compile_flat_rhs``): the bodies are kept in their
    original unexpanded form, topologically sorted by their inter-dependence,
    and evaluated sequentially at runtime. Substituting eagerly would grow the
    expression trees combinatorially for models with many ``Piecewise``
    algebraic bodies. This is the scalar analogue of MTK's
    ``structural_simplify`` and is required for models like ``diameter_growth``
    where ``A`` and ``I_D`` are algebraically defined alongside an ODE for
    ``D_p``.

    Parameter values are NOT inlined — parameter symbols remain free in
    ``rhs_exprs`` and ``algebraic_value_exprs`` so the symbolic form (and
    its lambdified counterpart) can be cached and reused across multiple
    EsmProblem builds with different parameter bindings. The caller passes
    parameter values to the lambdified function as runtime arguments
    (see :func:`_compile_flat_rhs`).

    Returns
    -------
    state_names:
        Dot-namespaced state variable names in the order they appear in the
        result vector.
    parameter_names:
        Dot-namespaced parameter names in the order their symbols appear in
        the lambdified function's parameter argument slots.
    symbol_map:
        Mapping from namespaced variable name to SymPy symbol (for use by
        event functions and parameter binding).
    rhs_exprs:
        Per-state SymPy expression for ``dy_i/dt``. Differential states get
        their (algebraic-substituted) derivative; algebraic-only states get
        ``0`` — the integrator does not advance them, and their values are
        recovered at output time by evaluating ``algebraic_value_exprs``.
    algebraic_state_names:
        Subset of ``state_names`` whose values are determined algebraically
        rather than by integration.
    algebraic_value_exprs:
        Per-algebraic-state SymPy expression for the variable's value in
        its *original unexpanded form* — may reference other algebraic-state
        symbols and free parameter symbols.  Eager substitution (alg-into-alg
        and alg-into-diff) is intentionally omitted; the caller is responsible
        for evaluating algebraic states in topological order at runtime.
    sorted_alg:
        Topological ordering of ``algebraic_state_names`` (leaves first).
    alg_deps:
        Per-algebraic-state list of direct algebraic-state dependencies.

    Observed variables (``flat.observed_variables``) are not handled here
    — see :func:`_observed_to_sympy_value_exprs` for the parallel pass that
    builds their value expressions from the same equation list.

    Raises
    ------
    SimulationError
        If the algebraic equations form a cycle (including self-reference).
    """
    state_names = list(flat.state_variables.keys())
    parameter_names = list(flat.parameters.keys())

    symbol_map: dict[str, sp.Symbol] = {}
    for name in state_names + parameter_names:
        symbol_map[name] = sp.Symbol(name)

    # Classify equations: differential (D(var, t) = …) vs algebraic (var = …).
    diff_rhs: dict[str, sp.Expr] = {}
    alg_rhs: dict[str, sp.Expr] = {}
    # Bare-variable LHSs already seen. A SECOND equation on the same name is the
    # same-system DAE shape (`K_w ~ K_w_298` alongside `K_w ~ [H+][OH-]`) — the
    # alias-elimination case below. Tracked separately from `alg_rhs` because in
    # esm 1.0.0 the first such equation makes the name an OBSERVED unknown, so
    # flatten files it under `observed_variables` and it never reaches `alg_rhs`;
    # keying the duplicate test off `alg_rhs` alone silently dropped the
    # constraint and left the unbound algebraic unknown frozen at its default.
    first_bare_rhs: dict[str, sp.Expr] = {}
    for eq in flat.equations:
        lhs = eq.lhs
        if isinstance(lhs, ExprNode) and lhs.op == "D" and lhs.args:
            inner = lhs.args[0]
            if isinstance(inner, str) and inner in flat.state_variables:
                diff_rhs[inner] = _expr_to_sympy(eq.rhs, dict(symbol_map))
                continue
        if isinstance(lhs, str) and (lhs in flat.state_variables or lhs in flat.observed_variables):
            rhs_sym = _expr_to_sympy(eq.rhs, dict(symbol_map))
            duplicate = lhs in first_bare_rhs
            if not duplicate:
                first_bare_rhs[lhs] = rhs_sym
            if duplicate:
                # Same-system DAE: a previous equation already defines this
                # variable. Treat ``lhs = rhs_sym`` as an algebraic constraint
                # on a different unbound state variable that appears in the
                # RHS. This is the scalar analogue of MTK's alias-elimination
                # pass and is required for equilibrium models that author
                # K = f(T) alongside K = product([H+], [OH-]).
                free_states = []
                seen_states: set[str] = set()
                for s in rhs_sym.free_symbols:
                    nm = str(s)
                    if (
                        nm in flat.state_variables
                        and nm not in alg_rhs
                        and nm not in diff_rhs
                        and nm != lhs
                        and nm not in seen_states
                    ):
                        free_states.append(s)
                        seen_states.add(nm)
                if len(free_states) >= 1:
                    target = free_states[0]
                    target_name = str(target)
                    try:
                        # What stands on the left of the constraint depends
                        # on what the duplicated name IS. A state carries its own
                        # symbol into the compiled algebraic function, so the
                        # symbol is enough. An OBSERVED (which is what 1.0.0
                        # makes the first bare-LHS definition) does NOT: the
                        # algebraic function's arguments are states and
                        # parameters only, so leaving its symbol in the solution
                        # would leave it unbound and the recovered value zero.
                        # Substituting its FIRST definition instead resolves the
                        # constraint entirely in terms the function is given --
                        # `K_w ~ K_w_298` then `K_w ~ [H+][OH-]` solves to
                        # `[OH-] = K_w_298 / [H+]`, which is what the DAE means.
                        lhs_expr = (
                            symbol_map[lhs]
                            if lhs in flat.state_variables and lhs in symbol_map
                            else first_bare_rhs[lhs]
                        )
                        # The solver can invert Pow. Leave powers independent
                        # of the target wrapped so the solution can still
                        # evaluate them with IEEE semantics.
                        constraint = sp.Eq(lhs_expr, rhs_sym).replace(
                            lambda term, target=target: (
                                isinstance(term, _ess_pow) and term.has(target)
                            ),
                            lambda power: sp.Pow(*power.args),
                        )
                        solutions = sp.solve(constraint, target)
                    except Exception as exc:
                        # sp.solve's failure surface is wide (NotImplementedError,
                        # PolynomialError, GeneratorsNeeded, …), so the catch stays
                        # broad. What it does with the failure does not: the
                        # constraint is one the document declares, and a run without
                        # it leaves `target_name` at its initial value and reports
                        # that as the answer. esm-libraries-spec §2.5.2 makes an
                        # unlowerable construct a construction error, so the build
                        # is refused instead (esm-spec §9.6.6).
                        raise UnsupportedConstructError(
                            "algebraic constraint",
                            f"`{lhs} ~ {rhs_sym}`, which cannot be solved for "
                            f"`{target_name}` ({type(exc).__name__}: {exc}),",
                            "Python scalar interpreter",
                        ) from exc
                    if solutions:
                        alg_rhs[target_name] = sp.sympify(solutions[0])
                        continue
                    # `sp.solve` succeeded and found nothing: the constraint has no
                    # solution for the unknown it was to determine. Refused for the
                    # same reason the exception above is.
                    raise UnsupportedConstructError(
                        "algebraic constraint",
                        f"`{lhs} ~ {rhs_sym}`, which has no solution for `{target_name}`,",
                        "Python scalar interpreter",
                    )
                # No unbound state variable on the RHS: every name the constraint
                # mentions is already determined elsewhere, so this equation binds
                # nothing and the system carries one more equation than it has
                # unknowns for (esm-spec §4.9.4). Dropping it runs a model the
                # document does not describe — either the duplicate is redundant,
                # in which case it belongs out of the file, or it contradicts the
                # first definition, in which case no answer here is right.
                raise _unbalanced(
                    f"`{lhs} ~ {rhs_sym}` redefines `{lhs}`, which an earlier equation "
                    f"already defines, and binds no other unknown, so there is nothing "
                    f"left for it to determine (esm-spec §4.9.4); remove the duplicate "
                    f"definition, or name on its right-hand side the unknown it is "
                    f"meant to constrain"
                )
            if lhs in flat.state_variables:
                alg_rhs[lhs] = rhs_sym
            # An OBSERVED LHS is handled by `_observed_to_sympy_value_exprs`,
            # which builds its value expression from the same equation; it is
            # not a state to solve for, so it contributes no algebraic row here.
            continue
        # Other LHS shapes (e.g. array ops) are handled by the NumPy path.

    # A state carrying BOTH a derivative equation and an algebraic one binds one
    # unknown with two equations, which esm-spec §4.9.4 counts as unbalanced.
    # `esm_problem` refuses such a document at its front door
    # (`_assert_no_doubly_defined_state`) for every pathway; this is the same
    # refusal for a hand-built FlattenedSystem that reaches the SymPy compile
    # directly, where dropping one of the two would integrate a model the system
    # does not describe.
    doubly_defined = sorted(set(alg_rhs) & set(diff_rhs))
    if doubly_defined:
        name = doubly_defined[0]
        raise _unbalanced(
            f"unknown {name!r} is defined both by a derivative equation and by the "
            f"algebraic equation `{name} ~ {alg_rhs[name]}`; esm-spec §4.9.4 counts "
            f"an equation whichever form its LHS takes, so one of the two must go"
        )

    algebraic_state_names = [n for n in state_names if n in alg_rhs]

    # Topologically sort algebraic vars by their direct dependence on each
    # other. Detect cycles (including self-reference) and raise with the
    # offending chain so authors can fix the model.
    alg_deps: dict[str, list[str]] = {}
    alg_set = set(algebraic_state_names)
    for n in algebraic_state_names:
        free = getattr(alg_rhs[n], "free_symbols", set()) or set()
        alg_deps[n] = [str(s) for s in free if str(s) in alg_set]

    sorted_alg = _topo_sort(algebraic_state_names, alg_deps, "algebraic")

    # Eager alg-into-alg and alg-into-diff substitutions are intentionally
    # omitted.  For models with many Piecewise algebraic bodies (e.g.
    # heat_momentum_fluxes.esm, 78 algebraic states) those substitutions cause
    # expression-tree sizes to grow combinatorially, making compile time exceed
    # CI limits (>30 min without CSE).  Instead we keep alg_rhs in its
    # original unexpanded form and build per-state lambdified functions that
    # evaluate algebraic states sequentially at runtime (see _compile_flat_rhs).

    rhs_exprs: list[sp.Expr] = []
    for name in state_names:
        if name in diff_rhs:
            rhs_exprs.append(diff_rhs[name])
        else:
            # Algebraic states and unassigned states get a zero derivative.
            # Algebraic states are recovered at output time from alg_rhs.
            rhs_exprs.append(sp.Float(0))

    return (
        state_names,
        parameter_names,
        symbol_map,
        rhs_exprs,
        algebraic_state_names,
        alg_rhs,
        sorted_alg,
        alg_deps,
    )


def _observed_to_sympy_value_exprs(
    flat: FlattenedSystem,
    symbol_map: dict[str, sp.Symbol],
) -> tuple[list[str], dict[str, sp.Expr]]:
    """Build SymPy value expressions for ``flat.observed_variables``.

    Mirrors the algebraic-state pass in :func:`_flat_to_sympy_rhs`: equations
    whose LHS is an observed variable are collected and topologically sorted by
    their dependence on each other.  Observed-into-observed substitution is
    applied so each body depends on differential states, parameters, and
    algebraic-state symbols (but NOT on other observed symbols).  Eager
    alg-into-observed substitution is intentionally omitted to avoid the same
    expression-tree explosion described in :func:`_flat_to_sympy_rhs`; the
    caller resolves algebraic-state values at runtime before evaluating
    observed bodies.

    This is a separate function from :func:`_flat_to_sympy_rhs` to keep the
    latter's tuple-return shape stable for external callers.

    Returns
    -------
    observed_names:
        Observed variables that have an algebraic body, in input order.
    observed_value_exprs:
        Per-observed SymPy expression for the variable's value.  Each
        expression depends on differential-state symbols, free parameter
        symbols, and algebraic-state symbols (the alg→obs substitution is
        intentionally skipped; alg values are resolved at runtime).
    """
    observed_names_all = list(flat.observed_variables.keys())
    if not observed_names_all:
        return [], {}

    # Extend the symbol map with observed-variable symbols so substitution
    # between observed bodies works without name collisions.
    sym_map = dict(symbol_map)
    for name in observed_names_all:
        if name not in sym_map:
            sym_map[name] = sp.Symbol(name)

    obs_rhs: dict[str, sp.Expr] = {}
    for eq in flat.equations:
        lhs = eq.lhs
        if isinstance(lhs, str) and lhs in flat.observed_variables:
            obs_rhs[lhs] = _expr_to_sympy(eq.rhs, dict(sym_map))

    observed_with_eq = [n for n in observed_names_all if n in obs_rhs]
    if not observed_with_eq:
        return [], {}

    # Topologically sort observed vars by their direct dependence on each
    # other; detect cycles (including self-reference).
    obs_deps: dict[str, list[str]] = {}
    obs_set = set(observed_with_eq)
    for n in observed_with_eq:
        free = getattr(obs_rhs[n], "free_symbols", set()) or set()
        obs_deps[n] = [str(s) for s in free if str(s) in obs_set]

    sorted_obs = _topo_sort(observed_with_eq, obs_deps, "observed")

    for n in sorted_obs:
        # Fold earlier observed bodies into later ones so each obs_rhs[n]
        # references only diff states, params, and alg-state symbols.
        # The alg-into-obs substitution is intentionally omitted (see
        # _flat_to_sympy_rhs for rationale); alg values are resolved at
        # runtime via the sequential closure in _compile_flat_rhs.
        deps_subs = {sym_map[d]: obs_rhs[d] for d in obs_deps[n]}
        if deps_subs:
            obs_rhs[n] = obs_rhs[n].subs(deps_subs, simultaneous=False)

    return observed_with_eq, obs_rhs


@dataclass
class _CompiledRhs:
    """Cached, parametric RHS for a FlattenedSystem.

    Both ``rhs_vector_func`` and ``algebraic_vector_func`` are produced by
    :func:`sympy.lambdify` with ``cse=True``, sharing CSE across the full
    state vector instead of one lambdify-per-expression. Each function takes
    state symbols followed by parameter symbols (in the orders given by
    ``state_names`` / ``parameter_names``) so a single compile is reusable
    across EsmProblem builds with different parameter bindings.
    """

    state_names: list[str]
    parameter_names: list[str]
    symbol_map: dict[str, sp.Symbol]
    algebraic_state_names: list[str]
    rhs_vector_func: Callable | None
    algebraic_vector_func: Callable | None
    observed_names: list[str] = field(default_factory=list)
    observed_vector_func: Callable | None = None
    _signature: bytes | None = field(default=None, repr=False, compare=False)


_EXPR_FIELDS = frozenset(f.name for f in fields(ExprNode))


def _reduce_rhs_expr(node: ExprNode) -> tuple:
    # The NumPy interpreter attaches compiled closures to expression nodes.
    # Only the declared AST fields contribute to the SymPy cache signature.
    state = {name: value for name, value in vars(node).items() if name in _EXPR_FIELDS}
    return ExprNode, (node.op,), state


def _rhs_signature(flat: FlattenedSystem) -> bytes:
    # Capture the ordered inputs to both SymPy lowering walks. Pickle preserves
    # shared subtrees introduced by power lowering without expanding them.
    buffer = BytesIO()
    pickler = pickle.Pickler(buffer, protocol=pickle.HIGHEST_PROTOCOL)
    pickler.dispatch_table = {ExprNode: _reduce_rhs_expr}
    pickler.dump(
        (
            tuple(flat.state_variables),
            tuple(flat.parameters),
            tuple(flat.observed_variables),
            [(eq.lhs, eq.rhs) for eq in flat.equations],
        )
    )
    return buffer.getvalue()


def _compile_flat_rhs(
    flat: FlattenedSystem, cse: bool = True, *, cache_owner: FlattenedSystem | None = None
) -> _CompiledRhs:
    """Compile (and cache) the RHS of a FlattenedSystem to numpy callables.

    The compile step (`_flat_to_sympy_rhs` + vector ``sp.lambdify`` with
    ``cse=True``) dominates solve()'s wall time on large mechanisms
    (geoschem_fullchem: ~395 s flatten-to-sympy + ~99 s lambdify). The
    result depends only on the symbolic structure of ``flat`` — parameter
    values are runtime arguments — so we cache it as an attribute on the
    FlattenedSystem object. Repeat builds on the same ``flat``
    (e.g. an 8-plot scenario sharing one parsed model) hit the cache and
    pay near-zero compile cost.

    Parameters
    ----------
    flat:
        The flattened system to compile.
    cse:
        Forwarded to :func:`sympy.lambdify` for the rhs / algebraic / observed
        functions. ``True`` (default) shares common subexpressions across the
        full vector, which is the production setting and dominates solve()
        cost-wise. ``False`` disables CSE — useful for diagnostics that need
        to bypass SymPy's construction-time canonical rewrites (e.g. the
        ``cse=False`` non-finite-derivative regression captured by esm-5gk).
        Compiles for ``cse=True`` and ``cse=False`` are cached independently
        so flipping the flag does not invalidate the other.
    cache_owner:
        The original flattened system when document passes built a working
        copy. Cache reuse is checked against the equations actually compiled.

    Notes
    -----
    Cache entries must carry the signature captured at compile time. Callers
    that used to pre-populate the cache manually can use this function to
    build and store a signed entry for the AST they compile.

    Systems with zero state variables are supported when at least one
    observed variable has an algebraic body — ``rhs_vector_func`` is then
    ``None`` and only ``observed_vector_func`` is populated. solve()
    handles this case by skipping the integrator and sampling the observed
    bodies on a synthetic time grid (cloud_albedo.esm and friends, where
    every variable lands as an observed binding after MTK-style scalar
    elimination).
    """
    # cse=True keeps the legacy cache attribute name for external callers.
    cache_attr = "_simulate_compile_cache" if cse else "_simulate_compile_cache_no_cse"
    owner = flat if cache_owner is None else cache_owner
    signature = _rhs_signature(flat)
    cached = getattr(owner, cache_attr, None)
    if getattr(cached, "_signature", None) == signature:
        if owner is not flat:
            # A Problem rebuilt with remake() starts from this working AST.
            setattr(flat, cache_attr, cached)
        return cached

    (
        state_names,
        parameter_names,
        symbol_map,
        rhs_exprs,
        algebraic_state_names,
        algebraic_value_exprs,  # unexpanded per-alg bodies
        sorted_alg,
        alg_deps,
    ) = _flat_to_sympy_rhs(flat)

    observed_names, observed_value_exprs = _observed_to_sympy_value_exprs(flat, symbol_map)

    # Observed-symbol substitution: replace dotted-name observed symbols in
    # rhs_exprs (and alg bodies that may reference observed variables) with
    # their compact bodies.  With the sequential evaluation approach the
    # observed bodies still reference algebraic-state symbols — that is
    # intentional; alg values are resolved at runtime before each rhs/obs call.
    if observed_names:
        observed_subs = {sp.Symbol(name): observed_value_exprs[name] for name in observed_names}
        rhs_exprs = [expr.subs(observed_subs, simultaneous=False) for expr in rhs_exprs]
        # Also substitute into alg bodies to handle the rare case where an
        # algebraic state references an observed variable by its dotted name.
        algebraic_value_exprs = {
            k: v.subs(observed_subs, simultaneous=False) for k, v in algebraic_value_exprs.items()
        }

    state_symbols = [symbol_map[name] for name in state_names]
    param_symbols = [symbol_map[name] for name in parameter_names]
    all_args = state_symbols + param_symbols

    modules = _LAMBDIFY_MODULES

    # -------------------------------------------------------------------------
    # Algebraic states — sequential lambdified closures.
    #
    # Instead of eagerly substituting alg bodies into each other and into the
    # differential RHS (which causes combinatorial expression-tree growth for
    # models with Piecewise algebraic chains), we lambdify each alg body in its
    # original unexpanded form with all_args as the argument list.  At runtime
    # the sequential closure evaluates algebraic states in topological order,
    # updating args[alg_idx[n]] in-place so that later states pick up the
    # freshly-computed value of their algebraic dependencies.
    # -------------------------------------------------------------------------
    alg_idx: dict[str, int] = {n: state_names.index(n) for n in algebraic_state_names}

    if algebraic_state_names:
        alg_funcs: dict[str, Callable] = {}
        for n in sorted_alg:
            alg_funcs[n] = _lambdify(
                all_args,
                algebraic_value_exprs[n],
                modules=modules,
                cse=cse,
            )

        def algebraic_vector_func(
            *all_state_and_params: Any,
            _funcs: dict[str, Callable] = alg_funcs,
            _sorted: list[str] = sorted_alg,
            _idx: dict[str, int] = alg_idx,
            _names: list[str] = algebraic_state_names,
        ) -> list[Any]:
            args = list(all_state_and_params)
            for n in _sorted:
                args[_idx[n]] = _funcs[n](*args)
            return [args[_idx[n]] for n in _names]
    else:
        alg_funcs = {}
        algebraic_vector_func = None

    # -------------------------------------------------------------------------
    # Differential RHS — compact core function + sequential-alg wrapper.
    # -------------------------------------------------------------------------
    if state_names:
        rhs_core_func = _lambdify(all_args, rhs_exprs, modules=modules, cse=cse)
        if algebraic_state_names:

            def rhs_vector_func(
                *all_state_and_params: Any,
                _core: Callable = rhs_core_func,
                _funcs: dict[str, Callable] = alg_funcs,
                _sorted: list[str] = sorted_alg,
                _idx: dict[str, int] = alg_idx,
            ) -> Any:
                args = list(all_state_and_params)
                for n in _sorted:
                    args[_idx[n]] = _funcs[n](*args)
                return _core(*args)
        else:
            rhs_vector_func = rhs_core_func
    else:
        rhs_vector_func = None

    # -------------------------------------------------------------------------
    # Observed variables — compact core function + sequential-alg wrapper.
    # -------------------------------------------------------------------------
    if observed_names:
        obs_value_list = [observed_value_exprs[n] for n in observed_names]
        # Observed bodies may legitimately reference the independent
        # variable ``t`` (e.g. an analytical-solution observed in
        # python_scipy_integration.esm: ``c0 * exp(-k*t)``). State and
        # parameter symbols stay anonymous in ``rhs_vector_func`` /
        # ``algebraic_vector_func`` because the integrator never feeds
        # ``t`` into their bodies, but observed evaluation happens at the
        # output time grid where ``t`` is a real value the caller must be
        # able to bind. Plumbing ``t`` here keeps the runner generic
        # without per-equation dispatch.
        t_symbol = sp.Symbol("t")
        obs_core_func = _lambdify(
            [t_symbol, *all_args],
            obs_value_list,
            modules=modules,
            cse=cse,
        )
        if algebraic_state_names:

            def observed_vector_func(
                t: Any,
                *all_state_and_params: Any,
                _core: Callable = obs_core_func,
                _funcs: dict[str, Callable] = alg_funcs,
                _sorted: list[str] = sorted_alg,
                _idx: dict[str, int] = alg_idx,
            ) -> Any:
                args = list(all_state_and_params)
                for n in _sorted:
                    args[_idx[n]] = _funcs[n](*args)
                return _core(t, *args)
        else:
            observed_vector_func = obs_core_func
    else:
        observed_vector_func = None

    compiled = _CompiledRhs(
        state_names=state_names,
        parameter_names=parameter_names,
        symbol_map=symbol_map,
        algebraic_state_names=algebraic_state_names,
        rhs_vector_func=rhs_vector_func,
        algebraic_vector_func=algebraic_vector_func,
        observed_names=observed_names,
        observed_vector_func=observed_vector_func,
        _signature=signature,
    )
    try:
        setattr(flat, cache_attr, compiled)
        if owner is not flat:
            setattr(owner, cache_attr, compiled)
    except (AttributeError, TypeError):
        # FlattenedSystem instances are dataclasses without __slots__, so
        # attribute assignment normally succeeds. Fall back to no-cache if
        # a future variant disables it (e.g. frozen=True).
        pass
    return compiled
