"""
The math surfaces: LaTeX (Markdown documents) and Typst math.

Port of `formal/Esm/Document/Math/` (Rust `document::math`). One token type
(`MToken.Tok`) serves both surfaces; [`print`](@ref) writes an expression's
tokens under a symbol table, each surface renders and lexes its own spelling
(`MLatex`, `MTypst`), and [`parse_toks`](@ref) reads the tokens of either
surface back.

| Julia | Lean |
|---|---|
| `MExpr` | `Expr.lean` |
| `MToken` | `Token.lean` |
| `MSurface` | `Surface.lean` |
| `MPrint` | `Print.lean` |
| `MParse` | `Parse.lean`, `parseToks` of `Induct.lean`, `need` of `RoundTrip.lean` |
| `MLatex` | `Latex.lean` |
| `MTypst` | `Typst.lean` |
| `MUnits` | `Units/Typeset.lean` |
"""
module DMath

using ..DJson
using ..MToken: Sf, SF_LATEX, SF_TYPST, Tok
using ..MExpr: Sym
using ..MPrint: esc_t, raw_b, unesc_t
import ..MPrint, ..MParse, ..MLatex, ..MTypst

"""`Math.print` (Print.lean): the tokens of an expression under the symbol
table `s`."""
print(sf::Sf, s::Sym, e) = MPrint.print(sf, s, e)

"""`Math.parseToks` (Induct.lean): read a token list back under the symbol table
`s` (`nothing` when it does not read)."""
parse_toks(sf::Sf, s::Sym, toks::AbstractVector{<:Tok}) = MParse.parse_toks(sf, s, toks)

"""`Math.printLatex` (RoundTripLatex.lean): an expression (an `==` at its top is a
comparison, as in an event's condition, and prints as any expression does)."""
print_latex(s::Sym, e)::String = String(MLatex.render(MPrint.pa(MPrint.Ctx(SF_LATEX, s), 1, e)))

"""`Math.printLatexEqn` (RoundTripLatex.lean): an equation's expression,
`==(lhs, rhs)` (`Source.eqExpr`), in its defining form when it has one."""
print_latex_eqn(s::Sym, e)::String = String(MLatex.render(print(SF_LATEX, s, e)))

"""`Math.parseLatex` (RoundTripLatex.lean)."""
function parse_latex(s::Sym, text)
    toks = MLatex.lex(chars(text))
    toks === nothing && return nothing
    return parse_toks(SF_LATEX, s, toks)
end

"""`Math.printTypst` (RoundTripTypst.lean): an expression (an `==` at its top is a
comparison, as in an event's condition, and prints as any expression does)."""
print_typst(s::Sym, e)::String = String(MTypst.render(MPrint.pa(MPrint.Ctx(SF_TYPST, s), 1, e)))

"""`Math.printTypstEqn` (RoundTripTypst.lean): an equation's expression,
`==(lhs, rhs)` (`Source.eqExpr`), in its defining form when it has one."""
print_typst_eqn(s::Sym, e)::String = String(MTypst.render(print(SF_TYPST, s, e)))

"""`Math.parseTypst` (RoundTripTypst.lean)."""
function parse_typst(s::Sym, text)
    toks = MTypst.lex(chars(text))
    toks === nothing && return nothing
    return parse_toks(SF_TYPST, s, toks)
end

# ## A template body (RoundTripTypst.lean / RoundTripLatex.lean, "A template body")
#
# A template's body prints in the defining form when it is a `faq` with output
# indices that has one (`_s := …, s ∈ S` after the template's head), otherwise as
# any expression; the printer writes the defining form only when the reader gives
# the body back.

"""`Math.replaceFirst`: replace the first occurrence of `pat` by `rep`
(`nothing` when `pat` does not occur)."""
function replace_first(pat::AbstractString, rep::AbstractString, s::AbstractString)
    r = findfirst(pat, s)
    r === nothing && return nothing
    return string(s[1:prevind(s, first(r))], rep, s[nextind(s, last(r)):end])
end

"""`Math.defEq`: the stand-in equation `y = b` a template body is printed
through."""
def_eq(b) = JObj(Kvs(["args" => JArr(Any["y", b]), "op" => "=="]))

"""`Math.defBody`: the body of a stand-in equation `y = b` (`nothing` otherwise)."""
function def_body(j)
    j isa JObj || return nothing
    kvs = j.kvs
    length(kvs) == 2 || return nothing
    (kvs[1].first == "args" && kvs[2].first == "op") || return nothing
    (kvs[2].second isa String && kvs[2].second == "==") || return nothing
    a = kvs[1].second
    (a isa JArr && length(a.xs) == 2) || return nothing
    (a.xs[1] isa String && a.xs[1] == "y") || return nothing
    return a.xs[2]
end

# The defining-form text of a body: the defining form of `y = b` without the `y`,
# with `rep` for the first ` = `.
function def_text(print_eqn, rep::AbstractString, s::Sym, b)
    t = print_eqn(s, def_eq(b))
    startswith(t, "y_") || return nothing
    return replace_first(" = ", " " * rep * " ", t[2:end])
end

function parse_body(parse, rep::AbstractString, s::Sym, text)
    v = parse(s, text)
    v === nothing || return v
    t = String(chars(text))
    startswith(t, "_") || return nothing
    e = replace_first(" " * rep * " ", " = ", t)
    e === nothing && return nothing
    return def_body(parse(s, "y" * e))
end

function print_body(print_, print_eqn, parse, rep::AbstractString, s::Sym, b)
    t = def_text(print_eqn, rep, s, b)
    if t !== nothing
        v = parse_body(parse, rep, s, t)
        v !== nothing && MPrint.jbeq(v, b) && return t
    end
    return print_(s, b)
end

"""`Math.printTypstBody` (RoundTripTypst.lean): a template body, in the defining
form (`_s := …, s ∈ S`) when it has one that reads back."""
print_typst_body(s::Sym, b)::String = print_body(print_typst, print_typst_eqn, parse_typst, ":=", s, b)

"""`Math.parseTypstBody` (RoundTripTypst.lean): a template body, an expression or
the defining form."""
parse_typst_body(s::Sym, text) = parse_body(parse_typst, ":=", s, text)

"""`Math.printLatexBody` (RoundTripLatex.lean): a template body, in the defining
form (`_{s} \\coloneqq …`) when it has one that reads back."""
print_latex_body(s::Sym, b)::String =
    print_body(print_latex, print_latex_eqn, parse_latex, "\\coloneqq", s, b)

"""`Math.parseLatexBody` (RoundTripLatex.lean)."""
parse_latex_body(s::Sym, text) = parse_body(parse_latex, "\\coloneqq", s, text)

end # module DMath
