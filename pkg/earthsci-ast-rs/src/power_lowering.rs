//! The power-lowering document pass (esm-libraries-spec §2.5.14, "Power
//! lowering").
//!
//! A `^` node whose exponent is a numeric literal `c` with `2c` an integer and
//! `1 <= |2c| <= 8` (so `c` is one of ±1/2, ±1, ±3/2, …, ±4) is replaced by
//! multiplications, a division, a square root and an absolute value, in one
//! fixed form per exponent. Every operation of the form is correctly rounded
//! in IEEE 754, and an n-ary `*` is the left fold of its operands (esm-spec
//! §4.2), so every backend that evaluates the rewritten tree computes the same
//! bits: the tape, the native compiler of every binding, the interpreter and
//! the XLA emitter. Where the general `pow` was used before, the result moves
//! in the last bits.
//!
//! The form, with `m = |c|`, `n = floor(m)`, `r = x` when `c > 0` and
//! `r = 1/x` when `c < 0`, and `P` the product of `n` copies of `r`
//! (`r` itself when `n = 1`):
//!
//! | `c` | rewritten |
//! |---|---|
//! | integer, `c > 0` | `P` |
//! | integer, `c < 0` | `P` over `r = 1/x` |
//! | `n + 1/2`, `c > 0` | `abs(P * sqrt(x))`, or `abs(sqrt(x))` when `n = 0` |
//! | `-(n + 1/2)` | `abs(P / sqrt(x))`, or `abs(1 / sqrt(x))` when `n = 0` |
//!
//! The base is repeated as written: the expression language has no way to name
//! a value inside an expression, and an operator reference in the base stays a
//! reference. In this binding the copies are one shared tree
//! ([`Expr::Operator`] holds an `Arc`), and the tape's value numbering lowers
//! it once.
//!
//! The pass runs on the flattened system a build compiles ([`lower_flattened`]),
//! at the build-owned flattening sites. Public flattening preserves powers.
//! Programs built from a Problem inherit its switches.
//! [`lower_powers`] is the same rewrite over a document's JSON, which the
//! conformance corpus (`tests/conformance/power_lowering/`) pins.

use std::cell::Cell;

use serde_json::Value;

use crate::Expr;
use crate::flatten::FlattenedSystem;
use crate::types::{AffectEquation, DiscreteEventTrigger, Equation, ExpressionNode};

/// The largest `|2c|` the pass rewrites: `|c| <= 4`. Above it a product of
/// copies collects more rounding than `pow` (about one half unit in the last
/// place per multiplication), and no exponent above 3 is written in the
/// models this pass was measured on.
const MAX_TWICE_EXPONENT: f64 = 8.0;

/// How the pass spells `x ^ c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Form {
    /// `c < 0`: the integer part is a product of `1/x`, and the half power
    /// divides.
    reciprocal: bool,
    /// `floor(|c|)`, 0 to 4.
    n: u32,
    /// `|c| - n` is one half.
    half: bool,
}

/// The form of `x ^ c`, or `None` when the pass leaves the power to `pow`.
fn form(c: f64) -> Option<Form> {
    let twice = 2.0 * c;
    if !twice.is_finite() || twice.fract() != 0.0 || twice == 0.0 {
        return None;
    }
    if twice.abs() > MAX_TWICE_EXPONENT {
        return None;
    }
    let m = c.abs();
    Some(Form {
        reciprocal: c < 0.0,
        n: m.trunc() as u32,
        half: m.fract() != 0.0,
    })
}

/// Whether the pass rewrites a power with the literal exponent `c`.
pub fn lowers_exponent(c: f64) -> bool {
    form(c).is_some()
}

/// Build the rewritten tree of `x ^ c` for `form` from a node constructor
/// `op(name, operands)`, the literal one, and a scalar const node for one.
fn build<E: Clone>(
    x: &E,
    f: Form,
    op: &impl Fn(&str, Vec<E>) -> E,
    one: &impl Fn() -> E,
    const_one: &impl Fn() -> E,
    is_const_array: impl FnOnce(&E) -> bool,
) -> E {
    if f.n == 1 && !f.reciprocal && !f.half && is_const_array(x) {
        // Canonicalization retains the const node as a product operand.
        return op("*", vec![x.clone(), const_one()]);
    }
    let r = if f.reciprocal {
        op("/", vec![one(), x.clone()])
    } else {
        x.clone()
    };
    let integer_part = match f.n {
        0 => None,
        1 => Some(r),
        n => Some(op("*", vec![r; n as usize])),
    };
    if !f.half {
        return integer_part.expect("an exponent of at least one half with no half part");
    }
    let root = op("sqrt", vec![x.clone()]);
    let joined = match (integer_part, f.reciprocal) {
        (None, false) => root,
        (None, true) => op("/", vec![one(), root]),
        (Some(p), false) => op("*", vec![p, root]),
        (Some(p), true) => op("/", vec![p, root]),
    };
    op("abs", vec![joined])
}

/// The literal value of an exponent operand, if it is a numeric literal.
fn literal(e: &Expr) -> Option<f64> {
    match e {
        Expr::Integer(i) => Some(*i as f64),
        Expr::Number(v) => Some(*v),
        _ => None,
    }
}

fn typed_op(op: &str, args: Vec<Expr>) -> Expr {
    Expr::operator(ExpressionNode {
        op: op.to_string(),
        args,
        ..Default::default()
    })
}

/// Whether the replacement uses the base in more than one position.
fn repeats_base(f: Form) -> bool {
    f.n > 1 || (f.half && f.n > 0)
}

fn has_id(e: &Expr) -> bool {
    let Expr::Operator(node) = e else {
        return false;
    };
    let mut found = node.id.is_some();
    node.for_each_child(&mut |c| found = found || has_id(c));
    found
}

fn json_has_id(v: &Value) -> bool {
    match v {
        Value::Object(map) => {
            (map.contains_key("op") && map.contains_key("id")) || map.values().any(json_has_id)
        }
        Value::Array(items) => items.iter().any(json_has_id),
        _ => false,
    }
}

/// `e` with every power the pass rewrites rewritten, innermost first, and
/// the number of powers rewritten added to `fired`.
pub(crate) fn lower_expr(e: &Expr, fired: &mut usize) -> Expr {
    let Expr::Operator(node) = e else {
        return e.clone();
    };
    if !contains_power(e) {
        return e.clone();
    }
    let mapped = node.map_children(&mut |child| lower_expr(child, fired));
    if mapped.op == "^"
        && mapped.id.is_none()
        && mapped.expect_cadence.is_none()
        && let [base, exponent] = mapped.args.as_slice()
        && let Some(f) = literal(exponent).and_then(form)
        && (!repeats_base(f) || !has_id(&node.args[0]))
    {
        *fired += 1;
        return build(
            base,
            f,
            &typed_op,
            &|| Expr::Integer(1),
            &|| {
                Expr::operator(ExpressionNode {
                    op: "const".into(),
                    value: Some(Value::from(1).into()),
                    ..ExpressionNode::default()
                })
            },
            |x| {
                matches!(x, Expr::Operator(node) if node.op == "const"
                && node.value.as_ref().is_some_and(|value| value.is_array()))
            },
        );
    }
    Expr::operator(mapped)
}

/// Whether `e` holds a `^` node anywhere: a tree without one is returned as
/// it is, sharing its allocation.
fn contains_power(e: &Expr) -> bool {
    let Expr::Operator(node) = e else {
        return false;
    };
    if node.op == "^" {
        return true;
    }
    let mut any = false;
    node.for_each_child(&mut |c| any = any || contains_power(c));
    any
}

/// The pass over a document's JSON (esm-libraries-spec §2.5.14, "Power
/// lowering"): every `^` node of `doc`, wherever it sits — an equation, an
/// event, an operator definition's body, a call's bindings — with a literal
/// exponent the pass rewrites, replaced by its rewritten form, innermost
/// first. Returns the rewritten document and how many powers it rewrote. The
/// input is not changed. A document with nothing to rewrite comes back equal
/// to its input.
pub fn lower_powers(doc: &Value) -> (Value, usize) {
    let mut fired = 0;
    let out = lower_json(doc, &mut fired);
    (out, fired)
}

fn lower_json(v: &Value, fired: &mut usize) -> Value {
    match v {
        Value::Object(map) => {
            let mapped: serde_json::Map<String, Value> = map
                .iter()
                .map(|(k, x)| (k.clone(), lower_json(x, fired)))
                .collect();
            if mapped.get("op").and_then(Value::as_str) == Some("^")
                && !mapped.contains_key("id")
                && !mapped.contains_key("expect_cadence")
                && let Some(Value::Array(args)) = mapped.get("args")
                && let [base, Value::Number(exponent)] = args.as_slice()
                && let Some(f) = exponent.as_f64().and_then(form)
                && (!repeats_base(f) || !json_has_id(&map["args"][0]))
            {
                *fired += 1;
                let op =
                    |name: &str, args: Vec<Value>| serde_json::json!({"op": name, "args": args});
                return build(
                    base,
                    f,
                    &op,
                    &|| Value::from(1),
                    &|| serde_json::json!({"op": "const", "args": [], "value": 1}),
                    |x| {
                        x.get("op").and_then(Value::as_str) == Some("const")
                            && x.get("value").is_some_and(Value::is_array)
                    },
                );
            }
            Value::Object(mapped)
        }
        Value::Array(items) => Value::Array(items.iter().map(|x| lower_json(x, fired)).collect()),
        other => other.clone(),
    }
}

/// Rewrite every expression of `flat` and every body of its operator registry
/// (esm-libraries-spec §2.5.14, "Power lowering"). Returns how many powers it
/// rewrote.
pub(crate) fn lower_flattened(flat: &mut FlattenedSystem) -> usize {
    let mut fired = 0;
    let mut f = |e: &Expr| lower_expr(e, &mut fired);
    let equation = |eq: &mut Equation, f: &mut dyn FnMut(&Expr) -> Expr| {
        eq.lhs = f(&eq.lhs);
        eq.rhs = f(&eq.rhs);
    };
    for eq in &mut flat.equations {
        equation(eq, &mut f);
    }
    for eq in &mut flat.initialization_equations {
        equation(eq, &mut f);
    }
    // The contributions are the right-hand sides' terms: rewritten alike, and
    // not counted twice.
    let mut uncounted = 0;
    for contributions in &mut flat.equation_contributions {
        for c in contributions {
            c.expr = lower_expr(&c.expr, &mut uncounted);
        }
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
    for body in flat.template_registry.values_mut() {
        let (out, n) = lower_powers(body);
        if n > 0 {
            *body = out;
            fired += n;
        }
    }
    fired
}

thread_local! {
    /// Whether the document passes of the build open on this thread lower
    /// powers, and the most powers it rewrote in one flattened system (a
    /// build flattens its document more than once, and some of those systems
    /// are parts of the whole).
    static SCOPE: Cell<Option<bool>> = const { Cell::new(None) };
    static LAST_FIRED: Cell<usize> = const { Cell::new(0) };
}

/// A Problem build's document-pass settings and counts. Only build-owned
/// flattening sites consult this scope.
pub(crate) struct Scope {
    previous: Option<bool>,
    previous_fired: usize,
}

impl Scope {
    pub(crate) fn enter(switches: crate::passes::PassSwitches) -> Scope {
        let lower = switches.on(crate::passes::Pass::PowerLowering);
        Scope {
            previous: SCOPE.with(|s| s.replace(Some(lower))),
            previous_fired: LAST_FIRED.with(|c| c.replace(0)),
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        SCOPE.with(|s| s.set(self.previous));
        LAST_FIRED.with(|c| c.set(self.previous_fired));
    }
}

/// A copy of `flat`, a system a caller flattened, with the pass applied, when
/// the open build's scope asks for it and the system has a power to rewrite.
pub(crate) fn lowered_copy(flat: &FlattenedSystem) -> Option<FlattenedSystem> {
    if SCOPE.with(Cell::get) != Some(true) {
        return None;
    }
    let mut copy = flat.clone();
    let n = lower_flattened(&mut copy);
    LAST_FIRED.with(|c| c.set(c.get().max(n)));
    (n > 0).then_some(copy)
}

/// Flatten for a Problem build and apply its document pass before compiling.
/// `whole` says `file` is the whole document the build compiles, not one model
/// taken alone: only that system is held to the equation balance
/// ([`crate::flatten::note_deferred_balance`]).
pub(crate) fn flatten_for_build(
    file: &crate::EsmFile,
    whole: bool,
) -> Result<FlattenedSystem, crate::flatten::FlattenError> {
    let mut flat = crate::flatten::flatten(file)?;
    if whole {
        crate::flatten::note_deferred_balance(file, &flat);
    }
    if SCOPE.with(Cell::get) == Some(true) {
        let n = lower_flattened(&mut flat);
        LAST_FIRED.with(|c| c.set(c.get().max(n)));
    }
    Ok(flat)
}

/// How many powers the pass rewrote in the largest system flattened on this
/// thread since the scope opened.
pub(crate) fn last_fired() -> usize {
    LAST_FIRED.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn eval(e: &Expr, x: f64) -> f64 {
        let mut b = std::collections::HashMap::new();
        b.insert("x".to_string(), x);
        crate::evaluate(e, &b).unwrap()
    }

    fn pow_node(c: Value) -> Expr {
        serde_json::from_value(json!({"op": "^", "args": ["x", c]})).unwrap()
    }

    #[test]
    fn exponents_the_pass_rewrites() {
        let yes = [
            -4.0, -3.5, -3.0, -2.5, -2.0, -1.5, -1.0, -0.5, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0,
        ];
        for c in yes {
            assert!(lowers_exponent(c), "{c}");
        }
        for c in [
            0.0,
            -0.0,
            0.25,
            0.75,
            4.5,
            -4.5,
            5.0,
            1.0 / 3.0,
            f64::NAN,
            f64::INFINITY,
        ] {
            assert!(!lowers_exponent(c), "{c}");
        }
    }

    #[test]
    fn the_forms_are_the_specified_trees() {
        let cases = [
            (json!(2), json!({"op": "*", "args": ["x", "x"]})),
            (json!(3.0), json!({"op": "*", "args": ["x", "x", "x"]})),
            (json!(1), json!("x")),
            (json!(-1), json!({"op": "/", "args": [1, "x"]})),
            (
                json!(-2),
                json!({"op": "*", "args": [{"op": "/", "args": [1, "x"]}, {"op": "/", "args": [1, "x"]}]}),
            ),
            (
                json!(0.5),
                json!({"op": "abs", "args": [{"op": "sqrt", "args": ["x"]}]}),
            ),
            (
                json!(-0.5),
                json!({"op": "abs", "args": [{"op": "/", "args": [1, {"op": "sqrt", "args": ["x"]}]}]}),
            ),
            (
                json!(1.5),
                json!({"op": "abs", "args": [{"op": "*", "args": ["x", {"op": "sqrt", "args": ["x"]}]}]}),
            ),
            (
                json!(-1.5),
                json!({"op": "abs", "args": [{"op": "/", "args": [{"op": "/", "args": [1, "x"]}, {"op": "sqrt", "args": ["x"]}]}]}),
            ),
        ];
        for (c, want) in cases {
            let (got, n) = lower_powers(&json!({"op": "^", "args": ["x", c]}));
            assert_eq!(n, 1);
            assert_eq!(got, want, "x ^ {c}");
            let mut fired = 0;
            let typed = lower_expr(&pow_node(c.clone()), &mut fired);
            assert_eq!(fired, 1);
            assert_eq!(serde_json::to_value(&typed).unwrap(), want, "typed x ^ {c}");
        }
        // Not rewritten: a quarter, a symbolic exponent, an exponent past the bound.
        for c in [
            json!(0.25),
            json!("p"),
            json!(5),
            json!({"op": "-", "args": [2]}),
        ] {
            let doc = json!({"op": "^", "args": ["x", c]});
            assert_eq!(lower_powers(&doc), (doc.clone(), 0));
        }
    }

    #[test]
    fn nested_powers_are_rewritten_innermost_first() {
        let doc = json!({"op": "^", "args": [{"op": "^", "args": ["y", 2]}, 3]});
        let y2 = json!({"op": "*", "args": ["y", "y"]});
        assert_eq!(
            lower_powers(&doc),
            (json!({"op": "*", "args": [y2, y2, y2]}), 2)
        );
    }

    /// Units in the last place between `a` and `b`, in the binade of `b`.
    fn ulps(a: f64, b: f64) -> f64 {
        if a == b {
            return 0.0;
        }
        let e = b.abs().log2().floor();
        (a - b).abs() / 2f64.powf(e - 52.0)
    }

    #[test]
    fn the_forms_are_within_a_few_units_in_the_last_place_of_pow() {
        let exponents = [
            -4.0, -3.5, -3.0, -2.5, -2.0, -1.5, -1.0, -0.5, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0,
        ];
        // A deterministic spread of bases over 1e-30 .. 1e30.
        let mut state = 0x9e3779b97f4a7c15u64;
        for c in exponents {
            // 2 + ceil(|c|) units in the last place (esm-libraries-spec
            // §2.5.14, "Power lowering").
            let bound = 2.0 + f64::abs(c).ceil();
            let mut worst = 0.0f64;
            let e = pow_node(serde_json::Value::from(c));
            let mut fired = 0;
            let lowered = lower_expr(&e, &mut fired);
            for _ in 0..20_000 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let u = (state >> 11) as f64 / (1u64 << 53) as f64;
                let x = 10f64.powf(60.0 * u - 30.0);
                let got = eval(&lowered, x);
                let want = x.powf(c);
                worst = worst.max(ulps(got, want));
            }
            assert!(
                worst <= bound,
                "x^{c}: largest difference {worst} units in the last place"
            );
        }
    }

    #[test]
    fn special_values_agree_with_pow_except_minus_infinity_under_a_half_power() {
        let exponents = [
            -4.0, -3.5, -3.0, -2.5, -2.0, -1.5, -1.0, -0.5, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0,
        ];
        let bases = [
            0.0,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            -1.0,
            // A power of two: every rounding is exact, so the sign of a
            // negative base's integer power is compared bit for bit.
            -2.0,
            1.0,
        ];
        for c in exponents {
            let mut fired = 0;
            let lowered = lower_expr(&pow_node(serde_json::Value::from(c)), &mut fired);
            for x in bases {
                let got = eval(&lowered, x);
                let want = x.powf(c);
                if x == f64::NEG_INFINITY && c.fract() != 0.0 {
                    assert!(got.is_nan(), "(-inf) ^ {c}: {got}");
                    continue;
                }
                assert!(
                    (got.is_nan() && want.is_nan())
                        || (got == want && got.is_sign_negative() == want.is_sign_negative()),
                    "{x} ^ {c}: {got}, pow gives {want}"
                );
            }
        }
    }
}
