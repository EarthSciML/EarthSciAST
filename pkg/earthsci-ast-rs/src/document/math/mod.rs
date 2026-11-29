//! The math surfaces: LaTeX (Markdown documents) and Typst math.
//!
//! Port of `formal/Esm/Document/Math/`. One token type ([`token::Tok`]) serves
//! both surfaces; [`print()`] writes an expression's tokens under a symbol table,
//! [`print_latex`] / [`print_typst`] render an expression and
//! [`print_latex_eqn`] / [`print_typst_eqn`] an equation (in its defining form
//! when it has one), each surface renders and lexes its own spelling, and [`parse_toks`] reads
//! the tokens of either surface back.
//!
//! | Rust | Lean |
//! |---|---|
//! | [`expr`] | `Expr.lean` |
//! | [`token`] | `Token.lean` |
//! | [`surface`] | `Surface.lean` |
//! | [`print`](mod@print) | `Print.lean` |
//! | [`parse`] | `Parse.lean`, `parseToks` of `Induct.lean`, `need` of `RoundTrip.lean` |
//! | [`latex`] | `Latex.lean` |
//! | [`typst`] | `Typst.lean` |
//! | [`units`] | `Units/Typeset.lean` |
//!
//! The other Lean files under `Math/` (View, Levels, Names, Faq, Main, the
//! `Cases*`, `Lex*` and `Tok*` files, …) hold the round-trip proofs and the
//! predicates they are stated with; they have no executable definitions the
//! printer or the parser use. `HandWritten.lean`'s checks are unit tests in
//! [`tests`].

pub mod expr;
pub mod latex;
pub mod parse;
pub mod print;
pub mod surface;
pub mod token;
pub mod typst;
pub mod units;

#[cfg(test)]
mod tests;

pub use expr::Sym;
pub use print::{esc_t, raw_b, unesc_t};
use token::{Sf, Tok};

use crate::document::json::Json;

/// `Math.print` (Print.lean): the tokens of an expression under the symbol
/// table `s`.
pub fn print(sf: Sf, s: &Sym, e: &Json) -> Vec<Tok> {
    print::print(sf, s, e)
}

/// `Math.parseToks` (Induct.lean): read a token list back under the symbol
/// table `s`.
pub fn parse_toks(sf: Sf, s: &Sym, toks: &[Tok]) -> Option<Json> {
    parse::parse_toks(sf, s, toks)
}

/// `Math.printLatex` (RoundTripLatex.lean): the LaTeX of an expression (an
/// `==` at its top is a comparison and prints as any expression does).
pub fn print_latex(s: &Sym, e: &Json) -> String {
    latex::render(&print::pa(print::Ctx { sf: Sf::Latex, s }, 1, e))
        .into_iter()
        .collect()
}

/// `Math.printLatexEqn` (RoundTripLatex.lean): the LaTeX of an equation's
/// expression, `==(lhs, rhs)`, in its defining form when it has one
/// ([`print()`]).
pub fn print_latex_eqn(s: &Sym, e: &Json) -> String {
    latex::render(&print(Sf::Latex, s, e)).into_iter().collect()
}

/// `Math.parseLatex` (RoundTripLatex.lean).
pub fn parse_latex(s: &Sym, text: &str) -> Option<Json> {
    let cs: Vec<char> = text.chars().collect();
    latex::lex(&cs).and_then(|toks| parse_toks(Sf::Latex, s, &toks))
}

/// `Math.printTypst` (RoundTripTypst.lean): the Typst math of an expression
/// (an `==` at its top is a comparison, as in an event's condition, and prints
/// as any expression does).
pub fn print_typst(s: &Sym, e: &Json) -> String {
    typst::render(&print::pa(print::Ctx { sf: Sf::Typst, s }, 1, e))
        .into_iter()
        .collect()
}

/// `Math.printTypstEqn` (RoundTripTypst.lean): the Typst math of an equation's
/// expression, `==(lhs, rhs)` (`Source.eqExpr`), an equation `x = faq` with
/// output indices in its defining form `x_s = …, s ∈ S` when it has one
/// ([`print()`]).
pub fn print_typst_eqn(s: &Sym, e: &Json) -> String {
    typst::render(&print(Sf::Typst, s, e)).into_iter().collect()
}

/// `Math.parseTypst` (RoundTripTypst.lean).
pub fn parse_typst(s: &Sym, text: &str) -> Option<Json> {
    let cs: Vec<char> = text.chars().collect();
    typst::lex(&cs).and_then(|toks| parse_toks(Sf::Typst, s, &toks))
}

// ## A template body (RoundTripTypst.lean / RoundTripLatex.lean, "A template body")

/// `Math.replaceFirst` (Print.lean): replace the first occurrence of `pat` by
/// `rep`.
pub fn replace_first(pat: &str, rep: &str, s: &str) -> Option<String> {
    s.find(pat)
        .map(|i| format!("{}{}{}", &s[..i], rep, &s[i + pat.len()..]))
}

/// `Math.defEq` (Print.lean): the stand-in equation `y = b` a template body is
/// printed through. A template whose body is a `faq` with output indices is
/// written in the defining form, `f(u)_s := …, s ∈ S`: the defining form of
/// `y = b` with the template's head for `y` and `:=` for `=`.
pub fn def_eq(b: &Json) -> Json {
    Json::Obj(vec![
        (
            "args".to_string(),
            Json::Arr(vec![Json::Str("y".to_string()), b.clone()]),
        ),
        ("op".to_string(), Json::Str("==".to_string())),
    ])
}

/// `Math.defBody` (Print.lean): the body of a stand-in equation `y = b`.
pub fn def_body(j: &Json) -> Option<Json> {
    match j {
        Json::Obj(kvs) => match kvs.as_slice() {
            [(ka, Json::Arr(xs)), (ko, Json::Str(o))]
                if ka == "args" && ko == "op" && o == "==" =>
            {
                match xs.as_slice() {
                    [Json::Str(y), b] if y == "y" => Some(b.clone()),
                    _ => None,
                }
            }
            _ => None,
        },
        _ => None,
    }
}

/// The defining-form text of a template body: the stand-in equation's text
/// with its leading `y` dropped and the first ` = ` replaced by ` rep `.
fn def_text(print_eqn: fn(&Sym, &Json) -> String, rep: &str, s: &Sym, b: &Json) -> Option<String> {
    let t = print_eqn(s, &def_eq(b));
    let r = t.strip_prefix('y')?;
    if !r.starts_with('_') {
        return None;
    }
    replace_first(" = ", &format!(" {rep} "), r)
}

/// A template body read back: an expression, or the defining form.
fn parse_body(
    parse: fn(&Sym, &str) -> Option<Json>,
    rep: &str,
    s: &Sym,
    text: &str,
) -> Option<Json> {
    if let Some(v) = parse(s, text) {
        return Some(v);
    }
    if !text.starts_with('_') {
        return None;
    }
    let e = replace_first(&format!(" {rep} "), " = ", text)?;
    def_body(&parse(s, &format!("y{e}"))?)
}

/// A template body, in the defining form when it has one that reads back,
/// otherwise as any expression.
fn print_body(
    print_: fn(&Sym, &Json) -> String,
    print_eqn: fn(&Sym, &Json) -> String,
    parse: fn(&Sym, &str) -> Option<Json>,
    rep: &str,
    s: &Sym,
    b: &Json,
) -> String {
    if let Some(t) = def_text(print_eqn, rep, s, b)
        && parse_body(parse, rep, s, &t).is_some_and(|v| print::jbeq(&v, b))
    {
        return t;
    }
    print_(s, b)
}

/// `Math.printTypstBody` (RoundTripTypst.lean): a template body, in the
/// defining form (`_s := …, s ∈ S`) when it has one that reads back.
pub fn print_typst_body(s: &Sym, b: &Json) -> String {
    print_body(print_typst, print_typst_eqn, parse_typst, ":=", s, b)
}

/// `Math.parseTypstBody` (RoundTripTypst.lean): a template body, an expression
/// or the defining form.
pub fn parse_typst_body(s: &Sym, text: &str) -> Option<Json> {
    parse_body(parse_typst, ":=", s, text)
}

/// `Math.printLatexBody` (RoundTripLatex.lean): a template body, in the
/// defining form (`_{s} \coloneqq …`) when it has one that reads back.
pub fn print_latex_body(s: &Sym, b: &Json) -> String {
    print_body(
        print_latex,
        print_latex_eqn,
        parse_latex,
        "\\coloneqq",
        s,
        b,
    )
}

/// `Math.parseLatexBody` (RoundTripLatex.lean).
pub fn parse_latex_body(s: &Sym, text: &str) -> Option<Json> {
    parse_body(parse_latex, "\\coloneqq", s, text)
}
