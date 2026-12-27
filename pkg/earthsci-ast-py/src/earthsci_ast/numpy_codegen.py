"""Box-specialized source codegen for faq bodies (the Tier-1 codegen tier).

The compiled-closure tier (:func:`numpy_interpreter._compile_expr`) still pays,
on EVERY evaluation, for work that is a pure function of the node and its
static index box: one Python closure frame per AST node, a
:func:`_resolve_symbol` lookup per symbol OCCURRENCE, and — inside every
``index`` gather — the subscript arithmetic over the bound ranges plus the
float→intp conversion of the resulting index arrays. This module removes all
three for the whole-box vectorized paths by generating, ONCE per (node, box), a
flat Python function whose lines perform the numpy operations of the closure
tree in the identical order:

* the box's index symbols are baked in as the SAME broadcast arrays
  ``_bound_index_box`` binds, so every subexpression built purely from them
  (subscript arithmetic above all) is CONSTANT-FOLDED at codegen time — by
  evaluating the same compiled closure once — and an ``index`` gather over
  folded subscripts precomputes its 0-based intp index tuple outright
  (:func:`_gather_hoisted`);
* each remaining (state-dependent) node uses the same NumPy operations and
  ``_apply_*`` kernels as the closure tier. The emitter inlines the left folds
  for ``+``/``-``/``*`` and calls ``_apply_pow`` for powers so both tiers
  use the same IEEE special-value handling;
* a bare symbol resolves through :func:`_resolve_symbol` once per evaluation
  instead of once per occurrence. That is safe because ``ctx`` cannot change
  between the lines of one body evaluation — every construct that binds
  ``ctx.locals`` restores it — EXCEPT across a delegated ``eval_expr`` line
  (a geometry leaf may register a derived ring), so the occurrence-cache is
  invalidated at every delegation.

Anything the emitter does not lower — an op outside ``_COMPILED_OPS``, a
wrong-arity node — becomes a delegated ``eval_expr(node, ctx)`` line, exactly
like the closure tier's ``_compile_delegate``. Any failure ANYWHERE at codegen
time (including a constant subtree that raises) declines the WHOLE body:
:func:`compile_box_body` returns ``None`` and the caller falls back to the
compiled closure, which reproduces today's behaviour — including the error —
at evaluation time.

``compiler="interpreter"`` routes every body back to the compiled-closure tier
(checked at the call sites in :mod:`numpy_interpreter`), so the two tiers can be
diffed bitwise on any model by building the same document twice.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any, Callable

import numpy as np

from .esm_types import ExprNode
from .numpy_interpreter import (
    _CMP_UFUNCS,
    _COMPILED_OPS,
    _SCALAR_FUNCS,
    EvalContext,
    IndexOnScalarError,
    NumpyInterpreterError,
    _apply_atan2,
    _apply_bool_reduce,
    _apply_cmp,
    _apply_div,
    _apply_minmax,
    _apply_not,
    _apply_pow,
    _compile_expr,
    _computed_gather_base,
    _const_gather_name,
    _const_gather_subscripts,
    _free_names,
    _gather_index,
    _has_cell_conditional,
    _index_count_error,
    _reads_box,
    _resolve_symbol,
    eval_expr,
)

#: Safety cap on emitted statements per body; over it the body declines to
#: the closure tier (no semantic difference — codegen is purely an optimization).
_MAX_LINES = 20000


def _gather_hoisted(
    arr_val: Any,
    zi: tuple[np.ndarray, ...],
    const_name: str | None = None,
    boundaries: Mapping[str, Sequence[str]] | None = None,
    spans: tuple[tuple[int, int], ...] | None = None,
) -> np.ndarray:
    """The vectorized branch of :func:`_gather_index` with the 0-based intp
    index tuple ``zi`` precomputed at codegen time (every subscript was
    constant-folded, and at least one is an ndarray). Identical values and
    identical errors: ``zi`` was produced by the same rint → intp → −1
    conversion the per-call branch performs. ``spans`` holds the least and
    greatest entry of each of ``zi`` for the gather of a computed array, whose
    cells outside the array read 0."""
    if not isinstance(arr_val, np.ndarray):
        # _gather_index's scalar branch with a non-empty subscript list.
        raise IndexOnScalarError
    if const_name is not None:
        idxs = [z + 1 for z in zi]
        resolved = _const_gather_subscripts(arr_val, idxs, const_name, boundaries)
        if resolved is not idxs:
            zi = tuple(np.asarray(z, dtype=np.intp) - 1 for z in resolved)
    if len(zi) != arr_val.ndim:
        raise _index_count_error(len(zi), arr_val)
    if spans is not None and any(lo < 0 or hi >= n for (lo, hi), n in zip(spans, arr_val.shape)):
        return np.asarray(_gather_index(arr_val, [z + 1 for z in zi], zero_ghost=True))
    return arr_val[zi]


#: Names every generated function body may reference. Copied per function (the
#: constants join the copy), so one body's constants never leak into another's.
_BASE_NS: dict[str, Any] = {
    "np": np,
    "eval_expr": eval_expr,
    "_resolve_symbol": _resolve_symbol,
    "_gather_index": _gather_index,
    "_gather_hoisted": _gather_hoisted,
    "_const_gather_name": _const_gather_name,
    "_apply_div": _apply_div,
    "_apply_pow": _apply_pow,
    "_apply_atan2": _apply_atan2,
    "_apply_cmp": _apply_cmp,
    "_apply_bool_reduce": _apply_bool_reduce,
    "_apply_not": _apply_not,
    "_apply_minmax": _apply_minmax,
    "_reads_box": _reads_box,
}


class _Decline(Exception):
    """Internal: abort codegen; the caller falls back to the closure tier."""


class _Emitter:
    """One body's code emission state: the generated lines, the exec namespace
    (helpers + interned constants + delegated nodes), the per-symbol occurrence
    cache, and the fold context whose ``locals`` are the baked box bindings."""

    def __init__(self, env: dict[str, np.ndarray]) -> None:
        self.env = env
        self.lines: list[str] = []
        self.ns: dict[str, Any] = dict(_BASE_NS)
        self.n = 0
        self.sym_vars: dict[str, str] = {}
        self.const_names: dict[int, str] = {}
        self.static_memo: dict[int, bool] = {}
        #: The names the bases of the emitted gathers read.
        self.base_names: set[str] = set()
        # Constant folding evaluates the SAME compiled closures the interpreter
        # runs, once, against a context whose only content is the box binding —
        # a static subtree by construction touches nothing else.
        self.fold_ctx = EvalContext(
            state_layout={},
            state_shapes={},
            param_values={},
            observed_values={},
            y=np.empty(0),
            t=0.0,
            locals=dict(env),
        )

    def fresh(self, prefix: str) -> str:
        self.n += 1
        return f"{prefix}{self.n}"

    def intern(self, value: Any) -> str:
        """Bind ``value`` into the namespace under a stable name (per object)."""
        name = self.const_names.get(id(value))
        if name is None:
            name = self.fresh("c")
            self.ns[name] = value
            self.const_names[id(value)] = name
        return name

    def line(self, text: str) -> None:
        if len(self.lines) >= _MAX_LINES:
            raise _Decline
        self.lines.append(text)

    def ref(self, part: tuple[str, Any]) -> str:
        kind, v = part
        return v if kind == "dyn" else self.intern(v)

    def is_static(self, expr: Any) -> bool:
        """True iff ``expr`` is a pure function of the baked box bindings — a
        literal, a box symbol, or a lowerable op over static children — so its
        value is the same on every evaluation and may be folded once."""
        if isinstance(expr, str):
            return expr in self.env
        if isinstance(expr, (bool, int, float)):
            return True
        if not isinstance(expr, ExprNode):
            return False
        got = self.static_memo.get(id(expr))
        if got is not None:
            return got
        ok = expr.op in _COMPILED_OPS and all(self.is_static(a) for a in (expr.args or []))
        self.static_memo[id(expr)] = ok
        return ok

    def release(self, *parts: tuple[str, Any] | None, inline: bool = True) -> None:
        """Drop one-use temporaries after their last use. Symbol locals may
        be reused and constants belong to the function namespace. The fold's
        existing cleanup lines still count toward the codegen cap."""
        names = [
            part[1]
            for part in parts
            if part is not None and part[0] == "dyn" and part[1].startswith(("t", "d"))
        ]
        if inline:
            if names:
                self.lines[-1] += f"; del {', '.join(names)}"
        else:
            for name in names:
                self.line(f"del {name}")

    def delegate(self, node: Any) -> str:
        var = self.fresh("d")
        self.line(f"{var} = eval_expr({self.intern(node)}, ctx)")
        # eval_expr may register state on ctx that a bare symbol resolves
        # through (a geometry leaf's derived ring), so the per-symbol
        # occurrence cache must not cross a delegated line.
        self.sym_vars.clear()
        return var

    def emit(self, expr: Any) -> tuple[str, Any]:
        """Emit code evaluating ``expr``; returns ``("const", value)`` for a
        folded subtree or ``("dyn", varname)`` for an emitted line. Child
        emission order is the closure tier's evaluation order (depth-first,
        left-to-right), so delegated side effects interleave identically."""
        if isinstance(expr, str):
            v = self.env.get(expr)
            if v is not None:
                return ("const", v)
            var = self.sym_vars.get(expr)
            if var is None:
                var = self.fresh("s")
                self.line(f"{var} = _resolve_symbol({expr!r}, ctx)")
                self.sym_vars[expr] = var
            return ("dyn", var)
        if isinstance(expr, bool):
            return ("const", float(expr))
        if isinstance(expr, (int, float)):
            return ("const", float(expr))
        if not isinstance(expr, ExprNode):
            # Unknown leaf: the closure tier delegates it so eval_expr raises
            # its error; reproduce that per call.
            return ("dyn", self.delegate(expr))
        if self.is_static(expr):
            # Fold with the same evaluator used by the closure tier. A bad
            # index, value or domain can still be legal in an untaken branch;
            # leave those checks to evaluation at the original call site.
            evaluate = _compile_expr(expr)
            try:
                return ("const", evaluate(self.fold_ctx))
            except (NumpyInterpreterError, ArithmeticError, IndexError, ValueError) as error:
                raise _Decline from error
        # Keep branch evaluation inside the closure so it can bind only the
        # selected box cells before evaluating an arm.
        if expr.share_operands or expr.op == "ifelse":
            var = self.fresh("t")
            self.line(f"{var} = {self.intern(_compile_expr(expr))}(ctx)")
            self.sym_vars.clear()
            return ("dyn", var)
        op = expr.op
        if op not in _COMPILED_OPS:
            return ("dyn", self.delegate(expr))
        args = expr.args or []

        # Every branch below mirrors the corresponding _build_compiled_node
        # branch; wrong-arity nodes delegate so eval_expr raises the identical
        # error. All-static nodes were folded above, so at least one child of
        # each emitted node is dynamic.
        if op == "index":
            if not args:
                return ("dyn", self.delegate(expr))
            base = args[0]
            base_names = _free_names(base)
            if len(args) > 1 and (
                not base_names.isdisjoint(self.env)
                or _has_cell_conditional(base)
                or (isinstance(base, ExprNode) and base.op == "faq")
            ):
                # The compiled gather selects a conditional cell, closes an
                # indexed FAQ over captured loop axes, and moves the subscripts
                # of any other base that reads a box symbol to the arrays in it.
                var = self.fresh("t")
                self.line(f"{var} = {self.intern(_compile_expr(expr))}(ctx)")
                self.sym_vars.clear()
                return ("dyn", var)
            if len(args) > 1:
                self.base_names |= base_names
            arr = self.emit(args[0])
            subs = [self.emit(a) for a in args[1:]]
            var = self.fresh("t")
            # Resolved per call like the closure tier: whether a NAMED base is a
            # const array is a property of the context that runs the body.
            cname = f"_const_gather_name({self.intern(args[0])}, ctx)"
            zero_ghost = _computed_gather_base(base)
            if not subs:
                self.line(f"{var} = _gather_index({self.ref(arr)}, [])")
            elif all(k == "const" for k, _ in subs):
                vals = [v for _, v in subs]
                if any(isinstance(x, np.ndarray) for x in vals):
                    # Hoist the vectorized branch's conversion: the same
                    # rint → intp → in-place −1 _gather_index performs, once.
                    zi = []
                    for i in vals:
                        if not (isinstance(i, np.ndarray) and i.dtype == np.float64):
                            i = np.asarray(i, dtype=float)
                        z = np.rint(i).astype(np.intp)
                        z -= 1
                        zi.append(z)
                    spans = None
                    if zero_ghost and all(z.size for z in zi):
                        spans = tuple((int(z.min()), int(z.max())) for z in zi)
                    self.line(
                        f"{var} = _gather_hoisted({self.ref(arr)}, "
                        f"{self.intern(tuple(zi))}, {cname}, ctx.const_array_boundaries, {spans})"
                    )
                else:
                    # All-scalar constant subscripts: the scalar branch (with
                    # its partial-index semantics) is cheap; keep it verbatim.
                    self.line(
                        f"{var} = _gather_index({self.ref(arr)}, "
                        f"{self.intern(list(vals))}, {cname}, ctx.const_array_boundaries, "
                        f"{zero_ghost})"
                    )
            else:
                items = ", ".join(self.ref(p) for p in subs)
                self.line(
                    f"{var} = _gather_index({self.ref(arr)}, [{items}], "
                    f"{cname}, ctx.const_array_boundaries, {zero_ghost})"
                )
            self.release(arr, *subs)
            return ("dyn", var)

        if op in _SCALAR_FUNCS:
            if len(args) != 1:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            var = self.fresh("t")
            self.line(f"{var} = {self.intern(_SCALAR_FUNCS[op])}({self.ref(a)})")
            self.release(a)
            return ("dyn", var)

        if op in _CMP_UFUNCS:
            if len(args) != 2:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            b = self.emit(args[1])
            var = self.fresh("t")
            self.line(
                f"{var} = _apply_cmp({self.ref(a)}, {self.ref(b)}, {self.intern(_CMP_UFUNCS[op])})"
            )
            self.release(a, b)
            return ("dyn", var)

        if op in ("+", "*", "-") and args:
            # The left fold as it goes (as the closure tier's `_fold_*`):
            # each later operand is emitted, combined into the accumulator in
            # written order, and released, so only the accumulator and one
            # operand are live whatever the arity.
            first = self.emit(args[0])
            var = self.fresh("t")
            if len(args) == 1:
                self.line(f"{var} = {'-' if op == '-' else ''}{self.ref(first)}")
                self.release(first, inline=False)
                return ("dyn", var)
            acc = self.ref(first)
            for a in args[1:]:
                part = self.emit(a)
                self.line(f"{var} = {acc} {op} {self.ref(part)}")
                self.release(first, part, inline=False)
                first = None
                acc = var
            return ("dyn", var)

        if op == "neg":
            if len(args) != 1:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            var = self.fresh("t")
            self.line(f"{var} = -{self.ref(a)}")
            self.release(a)
            return ("dyn", var)

        if op == "/":
            if len(args) != 2:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            b = self.emit(args[1])
            var = self.fresh("t")
            self.line(f"{var} = _apply_div({self.ref(a)}, {self.ref(b)})")
            self.release(a, b)
            return ("dyn", var)

        if op in ("^", "**", "pow"):
            if len(args) != 2:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            b = self.emit(args[1])
            var = self.fresh("t")
            self.line(f"{var} = _apply_pow({self.ref(a)}, {self.ref(b)})")
            self.release(a, b)
            return ("dyn", var)

        if op == "atan2":
            if len(args) != 2:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            b = self.emit(args[1])
            var = self.fresh("t")
            self.line(f"{var} = _apply_atan2({self.ref(a)}, {self.ref(b)})")
            self.release(a, b)
            return ("dyn", var)

        if op in ("and", "or"):
            if len(args) < 2:
                return ("dyn", self.delegate(expr))
            uf = np.logical_and if op == "and" else np.logical_or
            parts = [self.emit(a) for a in args]
            var = self.fresh("t")
            items = ", ".join(self.ref(p) for p in parts)
            self.line(f"{var} = _apply_bool_reduce([{items}], {self.intern(uf)})")
            self.release(*parts)
            return ("dyn", var)

        if op == "not":
            if len(args) != 1:
                return ("dyn", self.delegate(expr))
            a = self.emit(args[0])
            var = self.fresh("t")
            self.line(f"{var} = _apply_not({self.ref(a)})")
            self.release(a)
            return ("dyn", var)

        if op in ("min", "max"):
            uf = np.minimum if op == "min" else np.maximum
            parts = [self.emit(a) for a in args]
            var = self.fresh("t")
            items = ", ".join(self.ref(p) for p in parts)
            self.line(f"{var} = _apply_minmax([{items}], {self.intern(uf)})")
            self.release(*parts)
            return ("dyn", var)

        # "true"/"false" (no args) are static and folded above; anything else
        # in _COMPILED_OPS that reaches here delegates, like the closure tier's
        # unreachable fallback.
        return ("dyn", self.delegate(expr))


def compile_box_body(
    body: Any, static_env: dict[str, np.ndarray]
) -> Callable[[EvalContext], Any] | None:
    """Generate the flat evaluator for ``body`` under the baked box bindings
    ``static_env`` (symbol → the exact broadcast ndarray the caller binds into
    ``ctx.locals``). Returns ``None`` to decline — the caller must fall back to
    ``_compile_expr(body)``, which reproduces today's behaviour exactly."""
    try:
        em = _Emitter(static_env)
        kind, ref = em.emit(body)
        if kind == "const":
            if isinstance(ref, np.ndarray):
                const_arr = ref
                # Fresh copy per evaluation: the interpreter computes a fresh
                # array each call, so the result must not alias the fold.
                return lambda ctx: const_arr.copy()
            const_val = ref
            return lambda ctx: const_val
        lines = em.lines
        if em.base_names:
            # An enclosing box may have bound a name some gather reads its base
            # from; only the compiled closure reads such a base cell by cell.
            em.ns["_base_names"] = frozenset(em.base_names)
            em.ns["_closure"] = _compile_expr(body)
            lines = ["if _reads_box(_base_names, ctx): return _closure(ctx)", *lines]
        src = "def _boxfn(ctx):\n" + "".join(f"    {ln}\n" for ln in lines) + f"    return {ref}\n"
        code = compile(src, "<ess-numpy-codegen>", "exec")
        exec(code, em.ns)
        return em.ns["_boxfn"]
    except _Decline:
        return None
