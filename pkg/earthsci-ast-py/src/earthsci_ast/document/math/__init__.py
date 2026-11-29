"""The math surfaces: LaTeX (Markdown documents) and Typst math.

Port of ``formal/Esm/Document/Math/``. One token representation
(:mod:`.token`) serves both surfaces; :func:`.printer.print_toks` writes an
expression's tokens under a symbol table, each surface renders and lexes its own
spelling, and :func:`.parser.parse_toks` reads the tokens of either surface back.

============== ===============================================================
Python         Lean
============== ===============================================================
``expr``       ``Expr.lean``
``token``      ``Token.lean``
``surface``    ``Surface.lean``
``printer``    ``Print.lean``
``parser``     ``Parse.lean``, ``parseToks`` of ``Induct.lean``, ``need``
``latex``      ``Latex.lean``
``typst``      ``Typst.lean``
``units``      ``Units/Typeset.lean``
============== ===============================================================

An expression never reads as ``null``, so the readers here return the expression
or ``None``.
"""

from __future__ import annotations

from typing import Any

from . import latex, typst
from . import token as K
from .expr import EMPTY_SYM, Sym
from .parser import parse_toks
from ..value import Obj, jbeq
from .printer import Ctx, pa, print_toks

__all__ = [
    "EMPTY_SYM",
    "Sym",
    "parse_latex",
    "parse_typst",
    "print_latex",
    "print_latex_eqn",
    "print_typst",
    "print_typst_eqn",
    "print_latex_body",
    "parse_latex_body",
    "print_typst_body",
    "parse_typst_body",
]


def print_latex(s: Sym, e: Any) -> str:
    """``Math.printLatex``: an expression (an ``==`` at its top is a comparison)."""
    return latex.render(pa(Ctx(K.LATEX, s), 1, e))


def print_latex_eqn(s: Sym, e: Any) -> str:
    """``Math.printLatexEqn``: an equation's expression, ``==(lhs, rhs)``, in its
    defining form when it has one."""
    return latex.render(print_toks(K.LATEX, s, e))


def parse_latex(s: Sym, text: str) -> Any:
    """``Math.parseLatex``: the expression, or ``None``."""
    toks = latex.lex(text)
    if toks is None:
        return None
    r = parse_toks(K.LATEX, s, toks)
    return None if r is None else r[0]


def print_typst(s: Sym, e: Any) -> str:
    """``Math.printTypst``: an expression (an ``==`` at its top is a comparison)."""
    return typst.render(pa(Ctx(K.TYPST, s), 1, e))


def print_typst_eqn(s: Sym, e: Any) -> str:
    """``Math.printTypstEqn``: an equation's expression, ``==(lhs, rhs)``, in its
    defining form when it has one."""
    return typst.render(print_toks(K.TYPST, s, e))


def parse_typst(s: Sym, text: str) -> Any:
    """``Math.parseTypst``: the expression, or ``None``."""
    toks = typst.lex(text)
    if toks is None:
        return None
    r = parse_toks(K.TYPST, s, toks)
    return None if r is None else r[0]


# ## A template body (RoundTripTypst.lean / RoundTripLatex.lean, "A template body")


def _replace_first(pat: str, rep: str, s: str):
    """``Math.replaceFirst``."""
    i = s.find(pat)
    return None if i < 0 else s[:i] + rep + s[i + len(pat) :]


def _def_eq(b: Any) -> Any:
    """``Math.defEq``: the stand-in equation ``y = b``."""
    return Obj([("args", ["y", b]), ("op", "==")])


def _def_body(j: Any) -> Any:
    """``Math.defBody``: the body of a stand-in equation ``y = b``."""
    if type(j) is Obj and len(j) == 2 and j[0][0] == "args" and j[1] == ("op", "=="):
        a = j[0][1]
        if type(a) is list and len(a) == 2 and type(a[0]) is str and a[0] == "y":
            return a[1]
    return None


def _def_text(print_eqn, rep: str, s: Sym, b: Any):
    t = print_eqn(s, _def_eq(b))
    if not t.startswith("y_"):
        return None
    return _replace_first(" = ", " " + rep + " ", t[1:])


def _parse_body(parse, rep: str, s: Sym, text: str) -> Any:
    v = parse(s, text)
    if v is not None:
        return v
    if not text.startswith("_"):
        return None
    e = _replace_first(" " + rep + " ", " = ", text)
    if e is None:
        return None
    return _def_body(parse(s, "y" + e))


def _print_body(print_, print_eqn, parse, rep: str, s: Sym, b: Any) -> str:
    t = _def_text(print_eqn, rep, s, b)
    if t is not None and jbeq(_parse_body(parse, rep, s, t), b):
        return t
    return print_(s, b)


def print_typst_body(s: Sym, b: Any) -> str:
    """``Math.printTypstBody``: a template body, in the defining form
    (``_s := …, s ∈ S``) when it has one that reads back."""
    return _print_body(print_typst, print_typst_eqn, parse_typst, ":=", s, b)


def parse_typst_body(s: Sym, text: str) -> Any:
    """``Math.parseTypstBody``: a template body, an expression or the defining form."""
    return _parse_body(parse_typst, ":=", s, text)


def print_latex_body(s: Sym, b: Any) -> str:
    """``Math.printLatexBody``: a template body, in the defining form
    (``_{s} \\coloneqq …``) when it has one that reads back."""
    return _print_body(print_latex, print_latex_eqn, parse_latex, "\\coloneqq", s, b)


def parse_latex_body(s: Sym, text: str) -> Any:
    """``Math.parseLatexBody``."""
    return _parse_body(parse_latex, "\\coloneqq", s, text)
