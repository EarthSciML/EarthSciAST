//! Typst documents: printing and parsing.
//!
//! Port of `formal/Esm/Document/Source/TypstDoc.lean`, composed exactly as the
//! Markdown documents ([`super::markdown_doc`]).

use std::cell::Cell;
use std::collections::HashSet;

use super::equation::{eq_expr, eq_sides};
use super::items::{
    BodyMemo, RItem, Spanned, ck_mx, cook_doc, cook_doc_blocks, cook_doc_blocks_indexed, items,
    mathify_doc, pr_mx, raw_doc, unitems, unitems_indexed,
};
use super::keys::Kvs;
use super::lines::decode_text;
use super::markdown_doc::{comment_ok, with_comment};
use super::multi_line::cook_rows;
use super::skeleton::{
    Caps, Doc, Eqn, Kind, MC, MR, Rxn, Tm, back_decl, decl_field, is_math_field, of_comp, of_doc,
    sorted_deep, to_doc,
};
use super::text::{pre, split_line, string};
use super::typst::{
    HEADER, Seg, arg_ok, args_first_t, is_block, item_ok, lex_spanned, line_end, name_typ,
    p_args_first, render, rxn_ok, tm_lex_t,
};
use crate::document::json::Json;
use crate::document::limits::{self, SourceError};
use crate::document::math::expr::name_ok;
use crate::document::math::token::Sf;
use crate::document::math::{
    Sym, parse_typst, parse_typst_body, print_typst, print_typst_body, print_typst_eqn, typst,
};
use crate::document::strings::bare_key;
use crate::document::typst_dict;

/// `Typ.typOf`: an equation's Typst math under the symbol table `s`.
pub fn typ_of(s: &Sym, e: &Eqn) -> Vec<char> {
    print_typst_eqn(s, &eq_expr(e)).chars().collect()
}

/// `Typ.prT`: its `_comment` as a `//` comment line, then the equation.
pub fn pr_t(s: &Sym, e: &Eqn) -> String {
    let mut out = String::new();
    if let Some(c) = &e.comment {
        out.push_str("// ");
        out.push_str(c);
        out.push('\n');
    }
    out.extend(typ_of(s, e));
    out
}

/// `Typ.oneT`: one equation, or several rows separated by `\` with `&`
/// alignment.
pub fn one_t(s: &Sym, c: Option<String>, body: &[char]) -> Option<Vec<Eqn>> {
    match parse_typst(s, &string(body)).and_then(eq_sides) {
        Some((l, r)) => Some(vec![Eqn {
            comment: c,
            lhs: l,
            rhs: r,
        }]),
        None => typst::lex(body)
            .and_then(|ts| cook_rows(Sf::Typst, s, false, &ts))
            .map(|es| with_comment(c, es)),
    }
}

/// `Typ.ckT`: read the math text of a display equation.
pub fn ck_t(s: &Sym, raw: &str) -> Option<Vec<Eqn>> {
    let cs: Vec<char> = raw.chars().collect();
    match cs.as_slice() {
        ['/', '/', ' ', r @ ..] => {
            let (c, rest) = split_line(r);
            one_t(s, Some(string(c)), rest)
        }
        _ => one_t(s, None, &cs),
    }
}

/// `Typ.ckTx`.
pub fn ck_tx(s: &Sym, m: &MR) -> Option<Vec<MC>> {
    ck_mx(
        &ck_t,
        &|s, raw| parse_typst(s, raw),
        &|s, raw| parse_typst_body(s, raw),
        s,
        m,
    )
}

/// `Typ.capsT`: the Typst container's predicates.
pub struct CapsT<'a> {
    /// The template-body printer (a [`BodyMemo`] during a print).
    pub body: &'a dyn Fn(&Sym, &Json) -> String,
}

impl Caps for CapsT<'_> {
    fn front_key(&self, k: &str) -> bool {
        bare_key(typst_dict::reserved, k)
    }

    fn desc(&self, _s: &str) -> bool {
        true
    }

    fn comp_name(&self, _n: &str) -> bool {
        true
    }

    fn decl_name(&self, n: &str) -> bool {
        name_ok(n) && !name_typ(n).contains(&'$')
    }

    fn attr(&self, a: &(String, Json)) -> bool {
        bare_key(typst_dict::reserved, &a.0)
    }

    fn eqn(&self, s: &Sym, e: &Eqn) -> bool {
        let t = typ_of(s, e);
        let p: Vec<char> = pr_t(s, e).chars().collect();
        comment_ok(&e.comment)
            && !t.contains(&'$')
            && !pre(&['/', '/'], &t)
            && tm_lex_t(&p).is_none()
    }

    fn rxn(&self, s: &Sym, x: &Rxn<Json>) -> bool {
        rxn_ok(&Rxn {
            id: x.id.clone(),
            subs: x.subs.clone(),
            prods: x.prods.clone(),
            rate: print_typst(s, &x.rate),
            attrs: x.attrs.clone(),
        })
    }

    fn plot(&self, a: &[(String, Json)]) -> bool {
        a.iter().all(arg_ok)
    }

    fn tm(&self, s: &Sym, t: &Tm<Json>) -> bool {
        item_ok(&RItem::Tm(Tm {
            name: t.name.clone(),
            params: t.params.clone(),
            lhs: t.lhs.as_ref().map(|j| {
                print_typst(
                    &Sym {
                        names: s.names.clone(),
                        templates: vec![],
                    },
                    j,
                )
            }),
            body: if t.lhs.is_none() {
                (self.body)(s, &t.body)
            } else {
                print_typst(s, &t.body)
            },
            attrs: t.attrs.clone(),
        }))
    }
}

/// `Typ.headerT`.
pub fn header_t(front: &[(String, Json)]) -> Vec<char> {
    let mut out: Vec<char> = HEADER.chars().collect();
    args_first_t(front, &mut out);
    out.extend([')', '\n']);
    out
}

/// `Typ.canonSegs`: each construct after a blank line.
pub fn canon_segs(its: Vec<RItem>) -> Vec<Seg> {
    let mut out = Vec::new();
    for it in its {
        let block = is_block(&it);
        out.push(Seg::Prose(vec!['\n']));
        out.push(Seg::Item(it));
        if !block {
            out.push(Seg::Prose(vec!['\n']));
        }
    }
    out
}

/// `Typ.printTyp`: print a document as Typst.
pub fn print_typ(d: &Json) -> String {
    let memo = BodyMemo::new(print_typst_body);
    let body = |s: &Sym, j: &Json| memo.print(s, j);
    let doc = to_doc(&CapsT { body: &body }, d);
    let mut out = header_t(&doc.front);
    out.extend(render(&canon_segs(items(&mathify_doc(
        &|s, j| print_typst(s, j),
        &|_| true,
        raw_doc(
            &|s, m| pr_mx(&pr_t, &|s, j| print_typst(s, j), &body, s, m),
            &doc,
        ),
    )))));
    string(&out)
}

/// `Typ.lexDoc`: read the header and the constructs.
pub fn lex_doc(s: &[char]) -> Option<(Kvs, Vec<RItem>)> {
    lex_doc_spanned(s).map(|(kvs, its)| (kvs, its.into_iter().map(|(it, _)| it).collect()))
}

/// [`lex_doc`], with where in `s` each construct is written (not in Lean).
pub fn lex_doc_spanned(s: &[char]) -> Option<(Kvs, Vec<Spanned>)> {
    limits::with_tracked_source(s, || {
        let expected = HEADER.chars().count();
        let prefix = HEADER.chars().zip(s).take_while(|(a, b)| a == *b).count();
        if prefix != expected {
            limits::source_refused(
                &s[prefix..],
                "expected the ESM Typst import and document header",
            );
            return None;
        }
        let (front, r) = p_args_first(&s[expected..])?;
        let r1 = line_end(r)?;
        limits::source_accepted();
        let base = s.len() - r1.len();
        lex_spanned(true, r1).map(|its| {
            let its = its
                .into_iter()
                .map(|(it, at)| (it, at.start + base..at.end + base))
                .collect();
            (front, its)
        })
    })
}

/// `Typ.parseTyp`: read a Typst document, after `decodeText`.
pub fn parse_typ(s: &str) -> Option<Json> {
    let cs: Vec<char> = s.chars().collect();
    let decoded = decode_text(&cs);
    crate::document::limits::track_source(&decoded);
    let (front, its) = lex_doc(&decoded)?;
    parse_items_t(front, its)
}

/// `Typ.parseItemsT`.
pub fn parse_items_t(front: Kvs, its: Vec<RItem>) -> Option<Json> {
    let r = unitems(front, its)?;
    let r = cook_doc_blocks(&|s, raw| parse_typst(s, raw), r)?;
    let d = cook_doc(&ck_tx, &r)?;
    of_doc(&d)
}

/// Locate a refusal after lexing, using the same assembly and math readers.
/// The plain reader only needs item spans when reporting an error.
fn diagnose_items(chars: &[char]) -> Option<SourceError> {
    let (front, items) = lex_doc_spanned(chars)?;
    let raw = match unitems_indexed(front, items.iter().map(|(it, _)| it.clone())) {
        Ok(raw) => raw,
        Err(i) => {
            let (item, span) = &items[i];
            let expected = if matches!(item, RItem::Desc(_)) {
                "expected at most one description per section"
            } else {
                "expected a `#model` or `#reaction-system` before this construct"
            };
            return Some(SourceError {
                at: span.start,
                expected,
            });
        }
    };
    let raw = match cook_doc_blocks_indexed(&parse_typst, raw) {
        Ok(raw) => raw,
        Err(i) => {
            let mut in_component = false;
            return items
                .iter()
                .filter(|(item, _)| match item {
                    RItem::Comp(..) => {
                        in_component = true;
                        false
                    }
                    RItem::Block(key, _) => !in_component || !is_math_field(key),
                    _ => false,
                })
                .nth(i)
                .map(|(_, span)| SourceError {
                    at: span.start,
                    expected: "expected a valid Typst math expression in this block",
                });
        }
    };
    let checked = Cell::new(0);
    let cooked = cook_doc(
        &|s, m| {
            let math = ck_tx(s, m)?;
            checked.set(checked.get() + 1);
            Some(math)
        },
        &raw,
    );
    let Some(cooked) = cooked else {
        return items
            .iter()
            .filter(|(it, _)| {
                matches!(
                    it,
                    RItem::Eqn(_) | RItem::Eqx(..) | RItem::Rxn(_) | RItem::Plot(_) | RItem::Tm(_)
                )
            })
            .nth(checked.get())
            .map(|(item, span)| SourceError {
                at: span.start,
                expected: match item {
                    RItem::Eqn(_) | RItem::Eqx(..) => "expected a valid ESM equation in Typst math",
                    RItem::Rxn(_) => "expected a valid rate expression in this reaction",
                    _ => "expected a valid ESM expression or operator definition in Typst math",
                },
            });
    };
    diagnose_assembly(&cooked, &items)
}

fn diagnose_assembly(doc: &Doc<MC>, items: &[Spanned]) -> Option<SourceError> {
    const KEY_ORDER: &str = "expected distinct dictionary keys in code-point order";
    let ordered_values = |kvs: &Kvs| kvs.iter().all(|(_, v)| sorted_deep(v));
    if !ordered_values(&doc.front) {
        return Some(SourceError {
            at: HEADER.chars().count(),
            expected: KEY_ORDER,
        });
    }

    let mut sections = HashSet::new();
    let mut blocks = HashSet::new();
    let mut declarations = HashSet::new();
    let mut operators = HashSet::new();
    let mut kind = None;
    for (it, span) in items {
        let expected = match it {
            RItem::Comp(k, n) => {
                if !sections.insert((*k == Kind::Model, n.as_str())) {
                    return Some(SourceError {
                        at: span.start,
                        expected: "expected a unique component name for this kind of section",
                    });
                }
                blocks.clear();
                declarations.clear();
                operators.clear();
                kind = Some(*k);
                continue;
            }
            RItem::Block(key, _) if !blocks.insert(key.as_str()) => {
                "expected at most one block for this field in the section"
            }
            RItem::Block(_, v) if !sorted_deep(v) => KEY_ORDER,
            RItem::Decl(d) => {
                let k = kind?;
                match decl_field(k, d.kind) {
                    Some(field) if !declarations.insert((field, d.name.as_str())) => {
                        "expected a unique declaration name in this field"
                    }
                    _ if back_decl(k, d).is_none() => {
                        "expected a declaration allowed in this section with valid attributes"
                    }
                    _ if !ordered_values(&d.attrs) => KEY_ORDER,
                    _ => continue,
                }
            }
            RItem::Tm(t) if !operators.insert(t.name.as_str()) => {
                "expected a unique operator name in this section"
            }
            RItem::Plot(attrs) if !ordered_values(attrs) => KEY_ORDER,
            RItem::Rxn(x) if !ordered_values(&x.attrs) => KEY_ORDER,
            RItem::Tm(t) if !ordered_values(&t.attrs) => KEY_ORDER,
            _ => continue,
        };
        return Some(SourceError {
            at: span.start,
            expected,
        });
    }

    items.iter().filter(|(it, _)| matches!(it, RItem::Comp(..)))
        .zip(&doc.comps)
        .find(|(_, c)| of_comp(c).is_none())
        .map(|((_, span), _)| SourceError {
            at: span.start,
            expected: "could not assemble this section; check for conflicting blocks and declarations",
        })
}

/// Render a one-based line and column in the author's text. Decoding strips
/// the optional BOM and normalizes CRLF without changing these coordinates.
pub fn refusal(text: &str, lex_error: Option<SourceError>) -> String {
    let chars = decode_text(&text.chars().collect::<Vec<_>>());
    let error = lex_error.or_else(|| limits::reading(|| diagnose_items(&chars)).0);
    let Some(error) = error else {
        return "could not assemble the ESM Typst document; check for conflicting or duplicate constructs".to_string();
    };
    let mut line = 1;
    let mut column = 1;
    for c in &chars[..error.at] {
        if *c == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    format!("line {line}, column {column}: {}", error.expected)
}
