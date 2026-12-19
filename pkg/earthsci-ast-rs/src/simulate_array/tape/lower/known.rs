//! What the build knows of an expression over a box: the shared analysis of
//! the `static_select` and `sparse_contraction` passes.
//!
//! [`TapeBuilder::known_over_box`] evaluates, while the program is built, an
//! expression that reads only what is fixed when the program is built: a
//! literal, a loop symbol of the box (its index along its axis), a bound
//! contraction index, and an observed whose value the build knows (an array
//! written in the document, a shaped parameter the build bakes because it is
//! not a run-time input, or an observed it can fold from those). A state, the
//! time, a parameter, a forcing input or a run-time array parameter is not
//! known, and neither is anything computed from one: the answer is then
//! `None`, and the passes leave the expression to the general lowering.
//!
//! The values are computed with the executor's own kernels
//! ([`binary_kernel_of`], [`unary_kernel_of`]), so a value known here is the
//! value the program would compute, bit for bit. A read outside its array, an
//! operator this analysis does not follow, or a box larger than
//! [`KNOWN_MAX_ELEMS`] is `None`: the analysis only ever declines.

use super::*;
use crate::simulate_array::eval::{BinCode, UnCode, binary_kernel_of, unary_kernel_of};

/// The largest box the analysis evaluates.
pub(super) const KNOWN_MAX_ELEMS: usize = 1 << 20;

/// A value the build knows over a box: one value for every element, or the
/// values row-major over the box.
#[derive(Clone, Debug)]
pub(super) enum KnownBox {
    One(f64),
    Each(Arc<Vec<f64>>),
}

impl KnownBox {
    /// The value of element `k`.
    #[inline]
    pub(super) fn at(&self, k: usize) -> f64 {
        match self {
            KnownBox::One(x) => *x,
            KnownBox::Each(v) => v[k],
        }
    }

    /// Every element's value, `n` of them.
    pub(super) fn values(&self, n: usize) -> Vec<f64> {
        match self {
            KnownBox::One(x) => vec![*x; n],
            KnownBox::Each(v) => v.to_vec(),
        }
    }
}

impl TapeBuilder<'_> {
    /// The value of `e` over `bx` when the build knows it (module docs).
    pub(super) fn known_over_box(&self, e: &Expr, bx: &LBox) -> Option<KnownBox> {
        if bx.tuple != 0 || crate::precision::is_f32() {
            return None;
        }
        let n: usize = bx.shape.iter().product();
        if n > KNOWN_MAX_ELEMS {
            return None;
        }
        self.known_rec(e, bx, n)
    }

    fn known_rec(&self, e: &Expr, bx: &LBox, n: usize) -> Option<KnownBox> {
        match e {
            Expr::Number(x) => Some(KnownBox::One(crate::precision::round(*x))),
            Expr::Integer(x) => Some(KnownBox::One(crate::precision::round(*x as f64))),
            Expr::Variable(name) => self.known_var(name, bx, n),
            Expr::Operator(node) => self.known_op(node, bx, n),
        }
    }

    fn known_var(&self, name: &str, bx: &LBox, n: usize) -> Option<KnownBox> {
        if let Some(v) = bx.cbind(name) {
            return Some(KnownBox::One(v as f64));
        }
        if let Some(a) = bx.syms.iter().position(|s| s == name) {
            // The index along axis `a`, row-major over the box.
            let inner: usize = bx.shape[a + 1..].iter().product();
            let len = bx.shape[a];
            let lo = bx.lo[a];
            let v: Vec<f64> = (0..n)
                .map(|k| (lo + ((k / inner) % len) as i64) as f64)
                .collect();
            return Some(KnownBox::Each(Arc::new(v)));
        }
        if self
            .rule
            .sweep
            .as_ref()
            .is_some_and(|sw| sw.binds.iter().any(|(b, _)| b == name) || sw.var == name)
        {
            return None;
        }
        if self.state_read_ix(name).is_some() {
            return None;
        }
        match self.known_array(name)? {
            (shape, _, vals) if shape.is_empty() => Some(KnownBox::One(vals[0])),
            _ => None,
        }
    }

    /// An observed's value as the build knows it: its shape, origin and
    /// row-major values (a scalar has an empty shape and one value).
    pub(super) fn known_array(&self, name: &str) -> Option<(DimU, DimI, Arc<Vec<f64>>)> {
        match self.obs_defined.get(name)? {
            ObsVal::Taped(LV::Lit(x)) => Some((DimU::new(), DimI::new(), Arc::new(vec![*x]))),
            ObsVal::Taped(LV::Arr(s)) => {
                let d = &self.tables.slots[*s as usize];
                let (shape, origin) = (d.shape.clone(), d.origin.clone());
                let vals = match self.known_values(*s) {
                    Some(v) => v,
                    None => {
                        let (sh, v) = self.fold_const_observed(name)?;
                        if sh != shape {
                            return None;
                        }
                        v
                    }
                };
                (vals.len() == shape.iter().product::<usize>()).then_some((shape, origin, vals))
            }
            _ => None,
        }
    }

    fn known_op(&self, node: &ExpressionNode, bx: &LBox, n: usize) -> Option<KnownBox> {
        if node.expr.is_some() {
            return None;
        }
        let op = node.op.as_str();
        let args = &node.args;
        match op {
            "index" => self.known_index(node, bx, n),
            "ifelse" if args.len() == 3 => {
                let c = self.known_rec(&args[0], bx, n)?;
                // A uniform condition: only the operand it takes, as the
                // lowering does.
                if let KnownBox::One(c) = c {
                    return self.known_rec(&args[if c != 0.0 { 1 } else { 2 }], bx, n);
                }
                let a = self.known_rec(&args[1], bx, n)?;
                let b = self.known_rec(&args[2], bx, n)?;
                Some(KnownBox::Each(Arc::new(
                    (0..n)
                        .map(|k| if c.at(k) != 0.0 { a.at(k) } else { b.at(k) })
                        .collect(),
                )))
            }
            "-" if args.len() == 1 => {
                let a = self.known_rec(&args[0], bx, n)?;
                Some(map1(&a, n, |x| -x))
            }
            _ => {
                let bin = BinCode::of(op);
                if !matches!(bin, BinCode::Unknown | BinCode::Pow | BinCode::Atan2)
                    && !args.is_empty()
                {
                    let k = binary_kernel_of(bin);
                    let mut acc = self.known_rec(&args[0], bx, n)?;
                    if args.len() == 1 {
                        return None;
                    }
                    for a in &args[1..] {
                        let b = self.known_rec(a, bx, n)?;
                        acc = map2(&acc, &b, n, k);
                    }
                    return Some(acc);
                }
                let un = UnCode::of(op);
                if !matches!(un, UnCode::Unknown) && args.len() == 1 {
                    let k = unary_kernel_of(un);
                    let a = self.known_rec(&args[0], bx, n)?;
                    return Some(map1(&a, n, k));
                }
                None
            }
        }
    }

    /// `index(name, subs...)` of an array the build knows, at subscripts it
    /// knows; `None` for a read outside the array.
    fn known_index(&self, node: &ExpressionNode, bx: &LBox, n: usize) -> Option<KnownBox> {
        let Some(Expr::Variable(name)) = node.args.first() else {
            return None;
        };
        let (shape, origin, vals) = self.known_array(name)?;
        let subs = &node.args[1..];
        if subs.len() != shape.len() || shape.is_empty() {
            return None;
        }
        let subs: Vec<KnownBox> = subs
            .iter()
            .map(|s| self.known_rec(s, bx, n))
            .collect::<Option<_>>()?;
        let pos = |k: usize| -> Option<usize> {
            let mut p = 0usize;
            for (d, s) in subs.iter().enumerate() {
                let x = s.at(k);
                if x.fract() != 0.0 {
                    return None;
                }
                let i = x as i64 - origin[d];
                if i < 0 || i >= shape[d] as i64 {
                    return None;
                }
                p = p * shape[d] + i as usize;
            }
            Some(p)
        };
        if subs.iter().all(|s| matches!(s, KnownBox::One(_))) {
            return Some(KnownBox::One(vals[pos(0)?]));
        }
        let mut out = Vec::with_capacity(n);
        for k in 0..n {
            out.push(vals[pos(k)?]);
        }
        Some(KnownBox::Each(Arc::new(out)))
    }
}

fn map1(a: &KnownBox, n: usize, f: impl Fn(f64) -> f64) -> KnownBox {
    match a {
        KnownBox::One(x) => KnownBox::One(f(*x)),
        KnownBox::Each(v) => KnownBox::Each(Arc::new((0..n).map(|k| f(v[k])).collect())),
    }
}

fn map2(a: &KnownBox, b: &KnownBox, n: usize, f: fn(f64, f64) -> f64) -> KnownBox {
    match (a, b) {
        (KnownBox::One(x), KnownBox::One(y)) => KnownBox::One(f(*x, *y)),
        _ => KnownBox::Each(Arc::new((0..n).map(|k| f(a.at(k), b.at(k))).collect())),
    }
}
