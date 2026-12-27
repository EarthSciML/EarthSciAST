//! The simplification document pass (esm-libraries-spec §2.5.14,
//! "Simplification").
//!
//! The pass rewrites expression trees by a fixed table of rules, every one of
//! which is exact: at every input the rewritten expression evaluates to the
//! bits the expression as written evaluates to, except that a NaN may come
//! out with another sign or payload. The rules remove double negations, move
//! negations out of products, quotients, comparisons and `ifelse` branches
//! (never out of a sum, where `(-a) - b` is `+0` and `-(a + b)` is `-0` at
//! `a = -b`), turn a sum of a negation into a difference, drop
//! multiplications and divisions by one and subtractions of `+0`, fold two
//! literals when binary64 computes the result without rounding, and decide an
//! `ifelse` whose condition is a literal, is repeated in a branch, or stands
//! between equal branches, in scalar FAQ positions.
//!
//! The pass runs on the flattened system a build compiles
//! ([`simplify_flattened`]), after power lowering, through
//! [`crate::document_passes`]. [`simplify_expressions`] is the same rewrite
//! over a document's JSON, which the conformance corpus
//! (`tests/conformance/simplification/`) pins.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::Expr;
use crate::flatten::FlattenedSystem;
use crate::lower_expression_templates::{definition_defines, is_reference_only};
use crate::types::{AffectEquation, DiscreteEventTrigger, Equation, ExpressionNode};

/// A numeric literal: an integer or a float, compared by value.
#[derive(Clone, Copy, Debug)]
enum Lit {
    Int(i64),
    Float(f64),
}

impl Lit {
    fn value(self) -> f64 {
        match self {
            Lit::Int(i) => i as f64,
            Lit::Float(x) => x,
        }
    }

    fn is(self, v: f64) -> bool {
        self.value() == v
    }

    /// `-0`, which only a float literal can be.
    fn is_neg_zero(self) -> bool {
        matches!(self, Lit::Float(x) if x == 0.0 && x.is_sign_negative())
    }

    fn negated(self) -> Lit {
        match self {
            Lit::Int(i) => i.checked_neg().map_or(Lit::Float(-(i as f64)), Lit::Int),
            Lit::Float(x) => Lit::Float(-x),
        }
    }
}

fn binary32(x: f64) -> bool {
    (x as f32) as f64 == x
}

/// The exact fold of the literals `a` and `b` under `op` (esm-libraries-spec
/// §2.5.14, "Simplification"): both finite binary32 values, and the binary64
/// result exact, finite and not `-0`; an integer when both are integers and
/// `op` is not `/`.
fn exact_fold(op: &str, a: Lit, b: Lit) -> Option<Lit> {
    let (fa, fb) = (a.value(), b.value());
    if !(fa.is_finite() && fb.is_finite() && binary32(fa) && binary32(fb)) {
        return None;
    }
    let (r, exact) = match op {
        "+" | "-" => {
            let fb = if op == "-" { -fb } else { fb };
            // TwoSum: the rounding error of `fa + fb`, exactly.
            let s = fa + fb;
            let bb = s - fa;
            let err = (fa - (s - bb)) + (fb - bb);
            (s, err == 0.0)
        }
        "*" => {
            // Two binary32 significands multiply into at most 48 bits and
            // never underflow binary64, so the fused remainder is exact.
            let p = fa * fb;
            (p, fa.mul_add(fb, -p) == 0.0)
        }
        "/" => {
            if fb == 0.0 {
                return None;
            }
            let q = fa / fb;
            (q, q.mul_add(fb, -fa) == 0.0)
        }
        _ => return None,
    };
    if !exact || !r.is_finite() || (r == 0.0 && r.is_sign_negative()) {
        return None;
    }
    if let (Lit::Int(_), Lit::Int(_)) = (a, b)
        && op != "/"
        && r.fract() == 0.0
        && r.abs() < 9.223_372_036_854_776e18
    {
        return Some(Lit::Int(r as i64));
    }
    Some(Lit::Float(r))
}

fn mirror(op: &str) -> Option<&'static str> {
    Some(match op {
        "==" => "==",
        "!=" => "!=",
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        _ => return None,
    })
}

/// The operators an expression's value path runs through (esm-spec §4.3.4:
/// `broadcast`'s scalar operators, and `ifelse`).
fn elementwise(op: &str) -> bool {
    crate::op_registry::is_scalar_operator(op)
}

/// The function [`Tree::map_operands`] applies to each child: the child, its
/// field and its position in that field.
type OperandMapper<'a, E> = dyn FnMut(&E, &str, usize) -> E + 'a;

/// Where an operand sits, for the rules whose result depends on its parent.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Site {
    Plain,
    /// An `index`'s base or a binding: its computed-array category decides
    /// out-of-extent reads, so it never becomes a bare name or a `const`.
    GatherBase,
    /// The operand of `floor` or `ceil`: an integer subscript reads
    /// `floor(a / b)` as one rounded division and a bare quotient there must
    /// be exact, so a quotient stays a quotient, folds to a representable
    /// integer literal, or drops a divisor of literal 1.
    Rounded,
}

/// A walk's memo key: the node, whether it is on the value path, its site,
/// and its scope.
type MemoKey = (usize, bool, Site, usize);

/// How the rules read and build the nodes of one representation.
trait Tree {
    type E: Clone;
    fn op(e: &Self::E) -> Option<&str>;
    fn args(e: &Self::E) -> &[Self::E];
    fn plain(e: &Self::E) -> bool;
    fn make(op: &str, args: Vec<Self::E>) -> Self::E;
    fn literal(e: &Self::E) -> Option<Lit>;
    fn from_literal(l: Lit) -> Self::E;
    fn has_id(e: &Self::E, recurse: &mut dyn FnMut(&Self::E) -> bool) -> bool;
    fn equal(a: &Self::E, b: &Self::E) -> bool;
    /// A key under which a walk of `e` is memoized (shared sub-trees).
    fn memo_key(e: &Self::E) -> Option<usize>;
    /// `e` with `f(child, field, position)` applied to every child expression.
    fn map_operands(e: &Self::E, f: &mut OperandMapper<'_, Self::E>) -> Self::E;
    /// The name `e` is, when it is a bare name.
    fn name(e: &Self::E) -> Option<&str>;
    /// The names node `e` binds for its subtree: a `faq` or `makearray` loop
    /// symbol (`output_idx`, a `ranges` key) and an `integral`'s integration
    /// variable.
    fn binds(e: &Self::E) -> Vec<String>;
}

struct Simplifier<T: Tree> {
    fired: usize,
    /// Per node and value-path flag: the node (kept alive so its address is
    /// not reused) and its result.
    memo: HashMap<MemoKey, (T::E, T::E)>,
    ids: HashMap<usize, (T::E, bool)>,
    faults: HashMap<usize, (T::E, bool)>,
    /// The loop symbols and integration variables enclosing nodes bind around
    /// the node being simplified (each one number), as an index into `scopes`.
    scope: usize,
    scopes: Vec<BTreeSet<String>>,
    scope_ids: HashMap<BTreeSet<String>, usize>,
    /// Per node and scope: the node and whether it is one number.
    scalars: HashMap<(usize, usize), (T::E, bool)>,
}

impl<T: Tree> Simplifier<T> {
    fn new() -> Self {
        Simplifier {
            fired: 0,
            memo: HashMap::new(),
            ids: HashMap::new(),
            faults: HashMap::new(),
            scope: 0,
            scopes: vec![BTreeSet::new()],
            scope_ids: HashMap::from([(BTreeSet::new(), 0)]),
            scalars: HashMap::new(),
        }
    }

    /// The scope `names` adds to the current one.
    fn scope_with(&mut self, names: Vec<String>) -> usize {
        if names.iter().all(|n| self.scopes[self.scope].contains(n)) {
            return self.scope;
        }
        let mut set = self.scopes[self.scope].clone();
        set.extend(names);
        if let Some(&id) = self.scope_ids.get(&set) {
            return id;
        }
        let id = self.scopes.len();
        self.scopes.push(set.clone());
        self.scope_ids.insert(set, id);
        id
    }

    fn walk(&mut self, e: &T::E, vp: bool) -> T::E {
        self.walk_operand(e, vp, Site::Plain)
    }

    fn walk_operand(&mut self, e: &T::E, vp: bool, site: Site) -> T::E {
        let Some(op) = T::op(e) else {
            return e.clone();
        };
        let key = T::memo_key(e).map(|k| (k, vp, site, self.scope));
        if let Some(k) = key
            && let Some((_, out)) = self.memo.get(&k)
        {
            return out.clone();
        }
        let outer = self.scope;
        let inner = self.scope_with(T::binds(e));
        let mapped = T::map_operands(e, &mut |c, field, position| {
            let scalar = (op == "faq" && matches!(field, "expr" | "filter"))
                || (!vp && elementwise(op) && field == "args");
            let site = if (op == "index" && field == "args" && position == 0) || field == "bindings"
            {
                Site::GatherBase
            } else if matches!(op, "floor" | "ceil") && field == "args" {
                Site::Rounded
            } else {
                Site::Plain
            };
            self.scope = inner;
            let out = self.walk_operand(c, !scalar, site);
            self.scope = outer;
            out
        });
        let out = self.at(mapped, vp, site);
        if let Some(k) = key {
            self.memo.insert(k, (e.clone(), out.clone()));
        }
        out
    }

    /// The rules at `e`, whose operands are simplified, until none applies.
    fn at(&mut self, mut e: T::E, vp: bool, site: Site) -> T::E {
        while T::plain(&e) {
            let fired = self.fired;
            match self.rule(&e, vp) {
                Some(ref r)
                    if (site == Site::GatherBase
                        && T::op(&e) != Some("const")
                        && matches!(T::op(r), None | Some("const")))
                        || (site == Site::Rounded
                            && T::op(&e) == Some("/")
                            && T::op(r) != Some("/")
                            && !Self::unit_divisor(&e)
                            && !Self::rounded_fold(&e, r)) =>
                {
                    self.fired = fired;
                    break;
                }
                Some(r) => {
                    self.fired += 1;
                    e = r;
                }
                None => break,
            }
        }
        e
    }

    /// A computed dividend over literal 1, which is the dividend exactly.
    fn unit_divisor(e: &T::E) -> bool {
        matches!(T::args(e), [a, b] if T::literal(a).is_none()
            && T::literal(b).is_some_and(|b| b.value() == 1.0))
    }

    /// A binary64 fold must preserve the original literal operands' precision
    /// here because a subscript can evaluate them as exact integers.
    fn rounded_fold(e: &T::E, r: &T::E) -> bool {
        // [-2^63, 2^63): the signed 64-bit integers, both ends exact in binary64.
        const I64_RANGE: std::ops::Range<f64> =
            -9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0;
        T::literal(r).is_some_and(|r| I64_RANGE.contains(&r.value()) && r.value().fract() == 0.0)
            && T::args(e).iter().all(|arg| match T::literal(arg) {
                Some(Lit::Int(i)) => (i as f64) as i128 == i as i128,
                Some(Lit::Float(x)) => I64_RANGE.contains(&x),
                None => false,
            })
    }

    /// A node a rule builds, simplified.
    fn node(&mut self, op: &str, args: Vec<T::E>, vp: bool) -> T::E {
        self.at(T::make(op, args), vp, Site::Plain)
    }

    fn neg(&mut self, x: T::E, vp: bool) -> T::E {
        self.node("-", vec![x], vp)
    }

    fn is_neg(e: &T::E) -> bool {
        T::plain(e) && T::op(e) == Some("-") && T::args(e).len() == 1
    }

    fn operand(e: &T::E) -> T::E {
        T::args(e)[0].clone()
    }

    /// The first rule of the table that applies at `e`.
    fn rule(&mut self, e: &T::E, vp: bool) -> Option<T::E> {
        let op = T::op(e)?;
        let a = T::args(e);
        match (op, a.len()) {
            ("-", 1) => Self::negation(&a[0]),
            ("+" | "-", n) if n >= 2 => self.sum(op == "+", a, vp),
            ("+" | "*", 1) => Some(a[0].clone()),
            ("*", n) if n >= 2 => self.product(a, vp),
            ("/", 2) => self.quotient(a, vp),
            (cmp, 2) if mirror(cmp).is_some() => Self::comparison(cmp, a),
            ("abs", 1) if Self::is_neg(&a[0]) => Some(T::make("abs", vec![Self::operand(&a[0])])),
            ("ifelse", 3) => self.ifelse(a, vp),
            _ => None,
        }
    }

    /// Rule 1.
    fn negation(x: &T::E) -> Option<T::E> {
        if Self::is_neg(x) {
            return Some(Self::operand(x));
        }
        match T::literal(x) {
            Some(l) if !l.is(0.0) => Some(T::from_literal(l.negated())),
            _ => None,
        }
    }

    /// The terms of rule 2 written back: absorbing negations when `absorb`,
    /// with whether anything changed and how many negation nodes they lost.
    fn sum_terms(terms: &[(i32, T::E)], absorb: bool) -> (Vec<(i32, T::E)>, bool, usize) {
        let mut changed = false;
        let mut absorbed = 0;
        let mut ts = vec![terms[0].clone()];
        for (s, x) in &terms[1..] {
            let (mut s, mut x) = (*s, x.clone());
            if absorb && Self::is_neg(&x) {
                s = -s;
                x = Self::operand(&x);
                changed = true;
                absorbed += 1;
            }
            if let Some(l) = T::literal(&x)
                && l.is(0.0)
                && (s < 0) != l.is_neg_zero()
            {
                // x - (+0), x + (-0)
                changed = true;
                continue;
            }
            ts.push((s, x));
        }
        let mut acc = T::literal(&ts[0].1);
        let mut i = 1;
        while i < ts.len() {
            let (Some(l0), Some(l1)) = (acc, T::literal(&ts[i].1)) else {
                break;
            };
            let Some(f) = exact_fold(if ts[i].0 > 0 { "+" } else { "-" }, l0, l1) else {
                break;
            };
            acc = Some(f);
            i += 1;
        }
        if i > 1 {
            ts.splice(..i, [(1, T::from_literal(acc.expect("folded prefix")))]);
            changed = true;
        }
        if absorb && ts.len() >= 2 && Self::is_neg(&ts[0].1) && ts[1].0 > 0 {
            // (-y) + b is b - y: IEEE addition is commutative.
            let first = (-1, Self::operand(&ts[0].1));
            ts[0] = ts[1].clone();
            ts[1] = first;
            changed = true;
            absorbed += 1;
        }
        (ts, changed, absorbed)
    }

    /// Rule 2.
    fn sum(&mut self, plus: bool, a: &[T::E], vp: bool) -> Option<T::E> {
        let sign = if plus { 1 } else { -1 };
        let terms: Vec<(i32, T::E)> = std::iter::once((1, a[0].clone()))
            .chain(a[1..].iter().map(|x| (sign, x.clone())))
            .collect();
        // The operator nodes of the chain: one per run of equal signs.
        let runs = |ts: &[(i32, T::E)]| {
            (1..ts.len())
                .filter(|&i| i == 1 || ts[i].0 != ts[i - 1].0)
                .count()
        };
        let (mut ts, changed, absorbed) = Self::sum_terms(&terms, true);
        if !changed || runs(&ts) > 1 + absorbed {
            let (kept, changed, _) = Self::sum_terms(&terms, false);
            if !changed {
                return None;
            }
            ts = kept;
        }
        Some(self.chain(ts, vp))
    }

    /// The left fold of signed terms as a chain of runs. The first term's
    /// sign is always `+`.
    fn chain(&mut self, ts: Vec<(i32, T::E)>, vp: bool) -> T::E {
        let mut it = ts.into_iter().peekable();
        let (_, mut acc) = it.next().expect("a sum keeps its first term");
        while let Some((s, x)) = it.next() {
            let mut run = vec![acc, x];
            while let Some((s2, _)) = it.peek() {
                if *s2 != s {
                    break;
                }
                run.push(it.next().expect("peeked").1);
            }
            acc = self.node(if s > 0 { "+" } else { "-" }, run, vp);
        }
        acc
    }

    /// Rule 4.
    fn product(&mut self, a: &[T::E], vp: bool) -> Option<T::E> {
        let mut out: Vec<T::E> = Vec::with_capacity(a.len());
        let mut negs = 0usize;
        let mut changed = false;
        for x in a {
            let x = if Self::is_neg(x) {
                negs += 1;
                Self::operand(x)
            } else {
                x.clone()
            };
            if let Some(l) = T::literal(&x)
                && (l.is(1.0) || l.is(-1.0))
            {
                negs += usize::from(l.is(-1.0));
                changed = true;
                continue;
            }
            out.push(x);
        }
        let mut acc = out.first().and_then(T::literal);
        let mut i = 1;
        while i < out.len() {
            let (Some(l0), Some(l1)) = (acc, T::literal(&out[i])) else {
                break;
            };
            let Some(f) = exact_fold("*", l0, l1) else {
                break;
            };
            acc = Some(f);
            i += 1;
        }
        if i > 1 {
            out.splice(..i, [T::from_literal(acc.expect("folded prefix"))]);
            changed = true;
        }
        if negs == 0 && !changed {
            return None;
        }
        let r = match out.len() {
            0 => T::from_literal(Lit::Int(1)),
            1 => out.pop().expect("one operand"),
            _ => self.node("*", out, vp),
        };
        Some(if negs % 2 == 1 { self.neg(r, vp) } else { r })
    }

    /// Rule 5.
    fn quotient(&mut self, a: &[T::E], vp: bool) -> Option<T::E> {
        let mut negs = 0;
        let mut strip = |e: &T::E| {
            if Self::is_neg(e) {
                negs += 1;
                Self::operand(e)
            } else {
                e.clone()
            }
        };
        let (x, y) = (strip(&a[0]), strip(&a[1]));
        let (lx, ly) = (T::literal(&x), T::literal(&y));
        let r = if ly.is_some_and(|l| l.is(1.0)) {
            x
        } else if let (Some(lx), Some(ly)) = (lx, ly)
            && let Some(f) = exact_fold("/", lx, ly)
        {
            T::from_literal(f)
        } else if negs == 0 {
            return None;
        } else {
            self.node("/", vec![x, y], vp)
        };
        Some(if negs % 2 == 1 { self.neg(r, vp) } else { r })
    }

    /// Rule 6.
    fn comparison(op: &str, a: &[T::E]) -> Option<T::E> {
        let m = mirror(op)?;
        let (x, y) = (&a[0], &a[1]);
        let negate = |l: Lit| T::from_literal(if l.is(0.0) { l } else { l.negated() });
        if Self::is_neg(x) && Self::is_neg(y) {
            return Some(T::make(m, vec![Self::operand(x), Self::operand(y)]));
        }
        if Self::is_neg(x)
            && let Some(l) = T::literal(y)
        {
            return Some(T::make(m, vec![Self::operand(x), negate(l)]));
        }
        if let Some(l) = T::literal(x)
            && Self::is_neg(y)
        {
            return Some(T::make(m, vec![negate(l), Self::operand(y)]));
        }
        None
    }

    /// The value of a condition known as written.
    fn truth(c: &T::E) -> Option<bool> {
        if let Some(l) = T::literal(c) {
            return binary32(l.value()).then_some(!l.is(0.0));
        }
        if !T::plain(c) {
            return None;
        }
        let op = T::op(c)?;
        let a = T::args(c);
        if (op == "true" || op == "false") && a.is_empty() {
            return Some(op == "true");
        }
        if a.len() != 2 {
            return None;
        }
        let (Some(x), Some(y)) = (T::literal(&a[0]), T::literal(&a[1])) else {
            return None;
        };
        let (x, y) = (x.value(), y.value());
        if !binary32(x) || !binary32(y) {
            return None;
        }
        Some(match op {
            "==" => x == y,
            "!=" => x != y,
            "<" => x < y,
            "<=" => x <= y,
            ">" => x > y,
            ">=" => x >= y,
            _ => return None,
        })
    }

    fn has_id(&mut self, e: &T::E) -> bool {
        let key = T::memo_key(e);
        if let Some(hit) = key.and_then(|k| self.ids.get(&k)) {
            return hit.1;
        }
        let result = T::has_id(e, &mut |c| self.has_id(c));
        if let Some(k) = key {
            self.ids.insert(k, (e.clone(), result));
        }
        result
    }

    fn fault_free(&mut self, e: &T::E) -> bool {
        let Some(op) = T::op(e) else {
            return true;
        };
        let key = T::memo_key(e);
        if let Some(hit) = key.and_then(|k| self.faults.get(&k)) {
            return hit.1;
        }
        let result = T::plain(e)
            && (elementwise(op) || op == "true" || op == "false")
            && T::args(e).iter().all(|c| self.fault_free(c));
        if let Some(k) = key {
            self.faults.insert(k, (e.clone(), result));
        }
        result
    }

    /// Whether `e` is one number wherever it is evaluated: a literal, a name
    /// an enclosing node binds as a loop symbol or integration variable, or an
    /// elementwise operator, `true` or `false` over such operands alone.
    fn scalar(&mut self, e: &T::E) -> bool {
        if T::literal(e).is_some() {
            return true;
        }
        if let Some(name) = T::name(e) {
            return self.scopes[self.scope].contains(name);
        }
        if !T::plain(e) {
            return false;
        }
        let Some(op) = T::op(e) else {
            return false;
        };
        let key = T::memo_key(e).map(|k| (k, self.scope));
        if let Some(hit) = key.and_then(|k| self.scalars.get(&k)) {
            return hit.1;
        }
        let args = T::args(e);
        let result = (matches!(op, "true" | "false") && args.is_empty())
            || (elementwise(op) && !args.is_empty() && args.iter().all(|x| self.scalar(x)));
        if let Some(k) = key {
            self.scalars.insert(k, (e.clone(), result));
        }
        result
    }

    /// Rules 8 to 12.
    fn ifelse(&mut self, a: &[T::E], vp: bool) -> Option<T::E> {
        let (c, x, y) = (&a[0], &a[1], &a[2]);
        if T::plain(c) && T::op(c) == Some("not") && T::args(c).len() == 1 {
            return Some(T::make(
                "ifelse",
                vec![T::args(c)[0].clone(), y.clone(), x.clone()],
            ));
        }
        // Rules 9 to 11 drop operands: in a scalar FAQ position, or where the
        // conditional is one number whatever it keeps.
        if !vp || (self.scalar(c) && self.scalar(x) && self.scalar(y)) {
            if let Some(truth) = Self::truth(c)
                && !self.has_id(if truth { y } else { x })
            {
                return Some(if truth { x.clone() } else { y.clone() });
            }
            for k in [1usize, 2] {
                let b = &a[k];
                if T::plain(b) && T::op(b) == Some("ifelse") && T::args(b).len() == 3 {
                    let inner = T::args(b);
                    if T::equal(&inner[0], c)
                        && !self.has_id(&inner[0])
                        && !self.has_id(&inner[3 - k])
                    {
                        let mut out = a.to_vec();
                        out[k] = inner[k].clone();
                        return Some(T::make("ifelse", out));
                    }
                }
            }
            if T::equal(x, y) && self.fault_free(c) && !self.has_id(y) {
                return Some(x.clone());
            }
        }
        if Self::is_neg(x) && Self::is_neg(y) {
            let inner = self.node(
                "ifelse",
                vec![c.clone(), Self::operand(x), Self::operand(y)],
                vp,
            );
            return Some(self.neg(inner, vp));
        }
        None
    }
}

// ---- the typed tree ----

struct Typed;

/// No field but `op` and `args`, load provenance included. The destructuring
/// makes a new field a compile error here until its role is decided.
fn typed_plain(node: &ExpressionNode) -> bool {
    let ExpressionNode {
        op: _,
        args: _,
        wrt,
        dim,
        int_var,
        lower,
        upper,
        expr,
        output_idx,
        ranges,
        reduce,
        semiring,
        join,
        filter,
        regions,
        values,
        shape,
        perm,
        axis,
        broadcast_fn,
        name,
        value,
        units,
        id,
        bindings,
        distinct,
        key,
        expect_cadence,
        attrs,
        template_origin,
        template_argument,
    } = node;
    wrt.is_none()
        && dim.is_none()
        && int_var.is_none()
        && lower.is_none()
        && upper.is_none()
        && expr.is_none()
        && output_idx.is_none()
        && ranges.is_none()
        && reduce.is_none()
        && semiring.is_none()
        && join.is_none()
        && filter.is_none()
        && regions.is_none()
        && values.is_none()
        && shape.is_none()
        && perm.is_none()
        && axis.is_none()
        && broadcast_fn.is_none()
        && name.is_none()
        && value.is_none()
        && units.is_none()
        && id.is_none()
        && bindings.is_none()
        && distinct.is_none()
        && key.is_none()
        && expect_cadence.is_none()
        && attrs.is_none()
        && template_origin.is_none()
        && template_argument.is_none()
}

fn same_expr(x: &Expr, y: &Expr) -> bool {
    match (x, y) {
        (Expr::Operator(p), Expr::Operator(q)) => Arc::ptr_eq(p, q),
        (Expr::Number(a), Expr::Number(b)) => a.to_bits() == b.to_bits(),
        _ => x == y,
    }
}

impl Tree for Typed {
    type E = Expr;

    fn op(e: &Expr) -> Option<&str> {
        match e {
            Expr::Operator(n) => Some(n.op.as_str()),
            _ => None,
        }
    }

    fn args(e: &Expr) -> &[Expr] {
        match e {
            Expr::Operator(n) => &n.args,
            _ => &[],
        }
    }

    fn plain(e: &Expr) -> bool {
        matches!(e, Expr::Operator(n) if typed_plain(n))
    }

    fn make(op: &str, args: Vec<Expr>) -> Expr {
        Expr::operator(ExpressionNode {
            op: op.to_string(),
            args,
            ..Default::default()
        })
    }

    fn literal(e: &Expr) -> Option<Lit> {
        match e {
            Expr::Integer(i) => Some(Lit::Int(*i)),
            Expr::Number(x) => Some(Lit::Float(*x)),
            _ => None,
        }
    }

    fn from_literal(l: Lit) -> Expr {
        match l {
            Lit::Int(i) => Expr::Integer(i),
            Lit::Float(x) => Expr::Number(x),
        }
    }

    fn has_id(e: &Expr, recurse: &mut dyn FnMut(&Expr) -> bool) -> bool {
        let Expr::Operator(node) = e else {
            return false;
        };
        node.id.is_some() || node.any_child(&mut |c| recurse(c))
    }

    fn equal(a: &Expr, b: &Expr) -> bool {
        crate::intern::exact_expr_eq(a, b)
    }

    fn memo_key(e: &Expr) -> Option<usize> {
        match e {
            Expr::Operator(n) => Some(Arc::as_ptr(n) as usize),
            _ => None,
        }
    }

    fn name(e: &Expr) -> Option<&str> {
        match e {
            Expr::Variable(v) => Some(v),
            _ => None,
        }
    }

    fn binds(e: &Expr) -> Vec<String> {
        match e {
            Expr::Operator(n) => node_binds(n),
            _ => Vec::new(),
        }
    }

    fn map_operands(e: &Expr, f: &mut OperandMapper<'_, Expr>) -> Expr {
        let Expr::Operator(node) = e else {
            return e.clone();
        };
        let mut out = (**node).clone();
        let mut changed = false;
        let mut map = |child: &mut Expr, field: &str, position| {
            let new = f(child, field, position);
            changed |= !same_expr(&new, child);
            *child = new;
        };
        for (i, child) in out.args.iter_mut().enumerate() {
            map(child, "args", i);
        }
        for (field, child) in [("expr", &mut out.expr), ("filter", &mut out.filter)] {
            if let Some(child) = child {
                map(child, field, 0);
            }
        }
        let (args, expr, filter, mut bindings) = (
            std::mem::take(&mut out.args),
            out.expr.take(),
            out.filter.take(),
            out.bindings.take(),
        );
        if let Some(bindings) = bindings.as_mut() {
            let mut names: Vec<_> = bindings.keys().cloned().collect();
            names.sort_unstable();
            for name in names {
                map(
                    bindings.get_mut(&name).expect("known binding"),
                    "bindings",
                    0,
                );
            }
        }
        out.for_each_child_mut(&mut |c| map(c, "", 0));
        if !changed {
            return e.clone();
        }
        out.args = args;
        out.expr = expr;
        out.filter = filter;
        out.bindings = bindings;
        Expr::operator(out)
    }
}

/// The names `n` binds for its subtree ([`Tree::binds`]).
fn node_binds(n: &ExpressionNode) -> Vec<String> {
    n.output_idx
        .iter()
        .flatten()
        .chain(n.ranges.iter().flat_map(|r| r.keys()))
        .chain(n.int_var.iter())
        .cloned()
        .collect()
}

// ---- the JSON tree ----

struct Json;

fn json_literal(v: &Value) -> Option<Lit> {
    let Value::Number(n) = v else {
        return None;
    };
    match n.as_i64() {
        Some(i) => Some(Lit::Int(i)),
        None => n.as_f64().map(Lit::Float),
    }
}

impl Tree for Json {
    type E = Value;

    fn op(e: &Value) -> Option<&str> {
        match e {
            Value::Object(map) => map.get("op").and_then(Value::as_str),
            _ => None,
        }
    }

    fn args(e: &Value) -> &[Value] {
        match e.get("args") {
            Some(Value::Array(a)) => a,
            _ => &[],
        }
    }

    fn plain(e: &Value) -> bool {
        let Value::Object(map) = e else {
            return false;
        };
        Self::op(e).is_some()
            && map.keys().all(|k| k == "op" || k == "args")
            && map.get("args").is_none_or(Value::is_array)
    }

    fn make(op: &str, args: Vec<Value>) -> Value {
        let mut map = Map::new();
        map.insert("op".into(), Value::from(op));
        map.insert("args".into(), Value::Array(args));
        Value::Object(map)
    }

    fn literal(e: &Value) -> Option<Lit> {
        json_literal(e)
    }

    fn from_literal(l: Lit) -> Value {
        match l {
            Lit::Int(i) => Value::from(i),
            Lit::Float(x) => Value::from(x),
        }
    }

    fn has_id(e: &Value, _: &mut dyn FnMut(&Value) -> bool) -> bool {
        fn contains_id(e: &Value) -> bool {
            match e {
                Value::Object(map) => {
                    (map.contains_key("op") && map.contains_key("id"))
                        || map.values().any(contains_id)
                }
                Value::Array(items) => items.iter().any(contains_id),
                _ => false,
            }
        }
        contains_id(e)
    }

    /// The same JSON value, distinguishing the signs of zero.
    fn equal(a: &Value, b: &Value) -> bool {
        match (json_literal(a), json_literal(b)) {
            (Some(Lit::Int(i)), Some(Lit::Int(j))) => return i == j,
            (Some(x), Some(y)) => return x.value().to_bits() == y.value().to_bits(),
            (None, None) => {}
            _ => return false,
        }
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len()
                    && x.iter()
                        .all(|(k, v)| y.get(k).is_some_and(|w| Self::equal(v, w)))
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(v, w)| Self::equal(v, w))
            }
            _ => a == b,
        }
    }

    fn memo_key(_: &Value) -> Option<usize> {
        None
    }

    fn name(e: &Value) -> Option<&str> {
        e.as_str()
    }

    fn binds(e: &Value) -> Vec<String> {
        let names = |v: Option<&Value>| -> Vec<String> {
            match v {
                Some(Value::Array(xs)) => xs
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect(),
                Some(Value::Object(m)) => m.keys().cloned().collect(),
                Some(Value::String(s)) => vec![s.clone()],
                _ => Vec::new(),
            }
        };
        let mut out = names(e.get("output_idx"));
        out.extend(names(e.get("ranges")));
        if Self::op(e) == Some("integral") {
            out.extend(names(e.get("var")));
        }
        out
    }

    fn map_operands(e: &Value, f: &mut OperandMapper<'_, Value>) -> Value {
        let Some(map) = e.as_object() else {
            return e.clone();
        };
        Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let out = match v {
                        Value::Array(items) if matches!(k.as_str(), "args" | "values") => {
                            Value::Array(
                                items
                                    .iter()
                                    .enumerate()
                                    .map(|(i, child)| f(child, k, i))
                                    .collect(),
                            )
                        }
                        Value::Object(bindings) if k == "bindings" => Value::Object(
                            bindings
                                .iter()
                                .map(|(name, child)| (name.clone(), f(child, k, 0)))
                                .collect(),
                        ),
                        _ if matches!(
                            k.as_str(),
                            "expr" | "filter" | "lower" | "upper" | "key"
                        ) =>
                        {
                            f(v, k, 0)
                        }
                        _ => v.clone(),
                    };
                    (k.clone(), out)
                })
                .collect(),
        )
    }
}

fn name_map(key: &str) -> bool {
    crate::canonicalize::DOCUMENT_MAP_KEYS.contains(&key) || key == "expression_templates"
}

fn opaque(key: &str) -> bool {
    crate::canonicalize::DOCUMENT_FREE_KEYS.contains(&key)
}

fn scan_document<'a>(
    v: &'a Value,
    names: bool,
    roots: &mut Vec<&'a Value>,
    callable_names: &mut HashSet<String>,
) -> bool {
    match v {
        Value::Array(items) => items
            .iter()
            .any(|x| scan_document(x, false, roots, callable_names)),
        Value::Object(_) if !names && Json::op(v).is_some() => {
            roots.push(v);
            false
        }
        Value::Object(map) => map.iter().any(|(k, x)| {
            if !names {
                if opaque(k) {
                    return false;
                }
                match k.as_str() {
                    "match" if !x.is_null() => return true,
                    // A mount can supply definitions for load-time rewrites.
                    "models" | "reaction_systems" | "subsystems"
                        if x.as_object().is_some_and(|components| {
                            components
                                .values()
                                .any(|c| c.get("ref").is_some_and(Value::is_string))
                        }) =>
                    {
                        return true;
                    }
                    "operator_imports" | "expression_template_imports"
                        if x.as_array().is_some_and(|xs| !xs.is_empty())
                            || x.as_object().is_some_and(|xs| !xs.is_empty()) =>
                    {
                        return true;
                    }
                    "operators" | "expression_templates" => {
                        if let Some(defs) = x.as_object() {
                            for (name, decl) in defs {
                                if decl.is_object() && !is_reference_only(decl) {
                                    callable_names.insert(definition_defines(name, decl));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            scan_document(x, !names && name_map(k), roots, callable_names)
        }),
        _ => false,
    }
}

fn has_pending_call(v: &Value, callable_names: &HashSet<String>) -> bool {
    match v {
        Value::Array(items) => items.iter().any(|x| has_pending_call(x, callable_names)),
        Value::Object(map) => {
            Json::op(v).is_some_and(|op| callable_names.contains(op))
                || map.iter().any(|(key, child)| match key.as_str() {
                    "args" | "values" | "expr" | "filter" | "lower" | "upper" | "key"
                    | "regions" => has_pending_call(child, callable_names),
                    "bindings" => child.as_object().is_some_and(|bindings| {
                        bindings
                            .values()
                            .any(|x| has_pending_call(x, callable_names))
                    }),
                    _ => false,
                })
        }
        _ => false,
    }
}

/// Simplify resolved document JSON or a standalone expression and return the
/// rewritten value and rule count. Documents with unresolved component mounts,
/// match rules, operator imports, or pending calls by name are returned
/// unchanged to preserve load-time matching and substitution.
pub fn simplify_expressions(doc: &Value) -> (Value, usize) {
    let mut roots = Vec::new();
    let mut callable_names = HashSet::new();
    if scan_document(doc, false, &mut roots, &mut callable_names)
        || (!callable_names.is_empty()
            && roots.iter().any(|x| has_pending_call(x, &callable_names)))
    {
        return (doc.clone(), 0);
    }
    let mut s = Simplifier::<Json>::new();
    let out = simplify_json(doc, &mut s, false);
    (out, s.fired)
}

fn simplify_json(v: &Value, s: &mut Simplifier<Json>, names: bool) -> Value {
    match v {
        Value::Array(items) => {
            Value::Array(items.iter().map(|x| simplify_json(x, s, false)).collect())
        }
        Value::Object(_) if !names && Json::op(v).is_some() => s.walk(v, true),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, x)| {
                    let out = if !names && (k == "match" || opaque(k)) {
                        x.clone()
                    } else {
                        simplify_json(x, s, !names && name_map(k))
                    };
                    (k.clone(), out)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// One expression, simplified as an expression root (on its value path),
/// with the number of rule applications added to `fired`.
pub(crate) fn simplify_expr(e: &Expr, fired: &mut usize) -> Expr {
    let mut s = Simplifier::<Typed>::new();
    let out = s.walk(e, true);
    *fired += s.fired;
    out
}

/// Rewrite every expression of `flat` and every body of its operator registry
/// (esm-libraries-spec §2.5.14, "Simplification"). An equation whose
/// contribution list still folds to its right-hand side is rewritten
/// contribution by contribution and its right-hand side rebuilt from them, so
/// no rule acts across a contribution boundary; otherwise the right-hand side
/// is authoritative and is rewritten whole. Returns how many times a rule
/// applied.
pub(crate) fn simplify_flattened(flat: &mut FlattenedSystem) -> usize {
    let mut s = Simplifier::<Typed>::new();
    for i in 0..flat.equations.len() {
        let lifted = flat.equation_lifted.get(i).copied().unwrap_or(false);
        let eq = &flat.equations[i];
        let lhs = s.walk(&eq.lhs, true);
        let wrapper = crate::flatten::lift_wrapper(&eq.rhs, lifted);
        let body = wrapper
            .and_then(|node| node.expr.as_deref())
            .unwrap_or(&eq.rhs);
        let contributions = flat
            .equation_contributions
            .get(i)
            .filter(|cs| !cs.is_empty() && crate::flatten::fold_contributions(cs) == *body);
        let rhs = if let Some(cs) = contributions {
            // A lifted body is its `faq`'s scalar `expr`, in the scope of its
            // loop symbols.
            let vp = wrapper.is_none();
            let outer = s.scope;
            if let Some(node) = wrapper {
                s.scope = s.scope_with(node_binds(node));
            }
            let cs: Vec<_> = cs
                .iter()
                .map(|c| crate::flatten::Contribution {
                    expr: s.walk(&c.expr, vp),
                    origins: c.origins.clone(),
                })
                .collect();
            s.scope = outer;
            let rhs = crate::flatten::rebuild_body(
                wrapper.cloned(),
                crate::flatten::fold_contributions(&cs),
            );
            flat.equation_contributions[i] = cs;
            rhs
        } else {
            s.walk(&eq.rhs, true)
        };
        let eq = &mut flat.equations[i];
        eq.lhs = lhs;
        eq.rhs = rhs;
    }
    let mut f = |e: &Expr| s.walk(e, true);
    let equation = |eq: &mut Equation, f: &mut dyn FnMut(&Expr) -> Expr| {
        eq.lhs = f(&eq.lhs);
        eq.rhs = f(&eq.rhs);
    };
    for eq in &mut flat.initialization_equations {
        equation(eq, &mut f);
    }
    for (_, e) in flat.field_ics.iter_mut() {
        *e = f(e);
    }
    for e in flat.guesses.values_mut() {
        *e = f(e);
    }
    fn affects(a: &mut [AffectEquation], f: &mut dyn FnMut(&Expr) -> Expr) {
        for x in a {
            x.rhs = f(&x.rhs);
        }
    }
    for ev in &mut flat.continuous_events {
        for c in ev.conditions.iter_mut() {
            *c = f(c);
        }
        affects(&mut ev.affects, &mut f);
        if let Some(neg) = ev.affect_neg.as_mut() {
            affects(neg, &mut f);
        }
    }
    for ev in &mut flat.discrete_events {
        if let DiscreteEventTrigger::Condition { expression } = &mut ev.trigger {
            *expression = f(expression);
        }
        if let Some(a) = ev.affects.as_mut() {
            affects(a, &mut f);
        }
    }
    for var in flat
        .state_variables
        .values_mut()
        .chain(flat.parameters.values_mut())
        .chain(flat.observed_variables.values_mut())
        .chain(flat.algebraic_variables.values_mut())
        .chain(flat.brownian_parameters.values_mut())
        .chain(flat.discrete_parameters.values_mut())
    {
        var.for_each_expression_mut(&mut |e| *e = f(e));
        var.map_bound_references(&mut |e| f(e));
    }
    let mut fired = s.fired;
    for body in flat.template_registry.values_mut() {
        let mut js = Simplifier::<Json>::new();
        let out = simplify_json(body, &mut js, false);
        if js.fired > 0 {
            *body = out;
            fired += js.fired;
        }
    }
    fired
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn simplified(v: Value) -> Value {
        simplify_expressions(&v).0
    }

    fn neg(x: Value) -> Value {
        json!({"op": "-", "args": [x]})
    }

    #[test]
    fn exact_folds() {
        let f = |op, a, b| exact_fold(op, a, b).map(Lit::value);
        assert!(matches!(
            exact_fold("-", Lit::Int(7), Lit::Int(1)),
            Some(Lit::Int(6))
        ));
        assert!(matches!(
            exact_fold("/", Lit::Int(6), Lit::Int(4)),
            Some(Lit::Float(x)) if x == 1.5
        ));
        assert_eq!(f("/", Lit::Int(1), Lit::Int(3)), None);
        assert_eq!(f("+", Lit::Float(0.1), Lit::Float(0.2)), None);
        assert_eq!(f("/", Lit::Int(1), Lit::Int(0)), None);
        assert_eq!(f("-", Lit::Float(-0.0), Lit::Float(0.0)), None);
        assert_eq!(f("+", Lit::Float(0.5), Lit::Float(0.25)), Some(0.75));
        assert_eq!(f("*", Lit::Float(1e-300), Lit::Float(1e-300)), None);
        // 2^24 + 1 is not a binary32 value.
        assert_eq!(f("+", Lit::Int(16_777_217), Lit::Int(1)), None);
    }

    #[test]
    fn signs_and_sums() {
        assert_eq!(simplified(neg(neg(json!("x")))), json!("x"));
        assert_eq!(
            simplified(json!({"op": "+", "args": [neg(json!("a")), "b", "c"]})),
            json!({"op": "+", "args": [{"op": "-", "args": ["b", "a"]}, "c"]})
        );
        assert_eq!(
            simplified(json!({"op": "*", "args": [neg(json!("a")), "b", -1, 1]})),
            json!({"op": "*", "args": ["a", "b"]})
        );
        // (-a) + (-b): the first term's negation stays.
        assert_eq!(
            simplified(json!({"op": "+", "args": [neg(json!("a")), neg(json!("b"))]})),
            json!({"op": "-", "args": [neg(json!("a")), "b"]})
        );
        // Absorbing the negation would add a node: kept.
        let grows = json!({"op": "-", "args": ["a", "b", neg(json!("c")), "d"]});
        assert_eq!(simplify_expressions(&grows), (grows.clone(), 0));
        let keep = json!({"op": "+", "args": ["x", 0]});
        assert_eq!(simplify_expressions(&keep), (keep.clone(), 0));
        let keep = json!({"op": "-", "args": [neg(json!("a")), "b"]});
        assert_eq!(simplify_expressions(&keep), (keep.clone(), 0));
    }

    #[test]
    fn typed_and_json_agree() {
        let doc = json!({"op": "ifelse", "args": [
            {"op": "not", "args": [{"op": ">", "args": ["c", 0]}]},
            neg(json!({"op": "*", "args": [neg(json!("a")), "b"]})),
            {"op": "/", "args": [neg(json!("a")), 1]}
        ]});
        let (want, n) = simplify_expressions(&doc);
        let typed: Expr = serde_json::from_value(doc).unwrap();
        let mut fired = 0;
        let got = simplify_expr(&typed, &mut fired);
        assert_eq!(serde_json::to_value(&got).unwrap(), want);
        assert_eq!(fired, n);
    }
}
