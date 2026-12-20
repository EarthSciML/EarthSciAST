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

/// A value the build knows over a box: one value for every element, the
/// values row-major over the box, or a rule that gives element `k`'s value
/// without storing the box (a loop index, a read of a known array at loop
/// indices), so that a large box costs no memory until values are combined.
#[derive(Clone, Debug)]
pub(super) enum KnownBox {
    One(f64),
    Each(Arc<Vec<f64>>),
    /// The box's index along one axis: `lo + (k / inner) % len`.
    Axis {
        lo: i64,
        inner: usize,
        len: usize,
    },
    /// A known array read with loop indices and constants as subscripts,
    /// every read inside the array.
    Gather(Arc<Gather>),
}

/// See [`KnownBox::Gather`].
#[derive(Debug)]
pub(super) struct Gather {
    vals: Arc<Vec<f64>>,
    /// Per array axis: the row-major stride in `vals`, the box axis's
    /// `inner` and `len`, and the array position of the box index 0.
    dims: Vec<(usize, usize, usize, i64)>,
}

impl KnownBox {
    /// The value of element `k`.
    #[inline]
    pub(super) fn at(&self, k: usize) -> f64 {
        match self {
            KnownBox::One(x) => *x,
            KnownBox::Each(v) => v[k],
            KnownBox::Axis { lo, inner, len } => (lo + ((k / inner) % len) as i64) as f64,
            KnownBox::Gather(g) => {
                let mut p = 0usize;
                for &(stride, inner, len, at0) in &g.dims {
                    p += (at0 + ((k / inner) % len) as i64) as usize * stride;
                }
                g.vals[p]
            }
        }
    }
}

impl KnownBox {
    /// Every element of a box of `n` elements, as a flat array: what is read
    /// many times per element is laid out once, by counting through the
    /// box's axes rather than dividing at every element.
    pub(super) fn dense(&self, n: usize) -> KnownBox {
        let axis = |lo: i64, inner: usize, len: usize| -> Vec<i64> {
            let mut v = Vec::with_capacity(n);
            if len == 0 || inner == 0 {
                v.resize(n, lo);
                return v;
            }
            'fill: loop {
                for i in 0..len {
                    for _ in 0..inner {
                        if v.len() == n {
                            break 'fill;
                        }
                        v.push(lo + i as i64);
                    }
                }
            }
            v
        };
        match self {
            KnownBox::One(_) | KnownBox::Each(_) => self.clone(),
            KnownBox::Axis { lo, inner, len } => KnownBox::Each(Arc::new(
                axis(*lo, *inner, *len)
                    .into_iter()
                    .map(|x| x as f64)
                    .collect(),
            )),
            KnownBox::Gather(g) => {
                let mut at = vec![0usize; n];
                for &(stride, inner, len, at0) in &g.dims {
                    for (a, i) in at.iter_mut().zip(axis(at0, inner, len)) {
                        *a += i as usize * stride;
                    }
                }
                KnownBox::Each(Arc::new(at.into_iter().map(|p| g.vals[p]).collect()))
            }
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
        // First at the box's first element alone: what reads a run-time
        // value, or reads outside its array there, is not known over the box
        // either, and is declined without evaluating the box.
        if n > 1 {
            self.known_at(e, bx, &bx.lo)?;
        }
        self.known_rec(e, bx, n)
    }

    /// The value of `e` at the one element `at` of `bx`, when the build knows
    /// it there.
    pub(super) fn known_at(&self, e: &Expr, bx: &LBox, at: &[i64]) -> Option<f64> {
        let one = LBox {
            syms: bx.syms,
            lo: at.iter().copied().collect(),
            shape: bx.shape.iter().map(|_| 1).collect(),
            cnames: bx.cnames,
            cvals: bx.cvals.clone(),
            tuple: 0,
            visit: bx.visit.clone(),
        };
        Some(self.known_rec(e, &one, 1)?.at(0))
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
            let (len, lo) = (bx.shape[a], bx.lo[a]);
            return Some(if len == 1 || n <= 1 {
                KnownBox::One(lo as f64)
            } else {
                KnownBox::Axis { lo, inner, len }
            });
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
        // Subscripts that are loop indices or constants: the read is checked
        // by its ranges and kept as a rule, not evaluated over the box.
        if subs.iter().any(|s| matches!(s, KnownBox::Axis { .. }))
            && subs
                .iter()
                .all(|s| matches!(s, KnownBox::Axis { .. } | KnownBox::One(_)))
        {
            let mut dims = Vec::with_capacity(subs.len());
            let mut stride = 1usize;
            for d in (0..subs.len()).rev() {
                let (lo, inner, len) = match subs[d] {
                    KnownBox::Axis { lo, inner, len } => (lo, inner, len),
                    KnownBox::One(x) if x.fract() == 0.0 => (x as i64, 1, 1),
                    _ => return None,
                };
                let at0 = lo - origin[d];
                if at0 < 0 || at0 + len as i64 > shape[d] as i64 {
                    return None;
                }
                dims.push((stride, inner, len, at0));
                stride *= shape[d];
            }
            return Some(KnownBox::Gather(Arc::new(Gather { vals, dims })));
        }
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

/// Bounds `[lo, hi]` on a value over a box (both finite, `lo <= hi`).
type Range = (f64, f64);

impl TapeBuilder<'_> {
    /// Bounds on the value of `e` at every element of `bx`, from the bounds
    /// of what it reads, when the build knows them: every element's value is
    /// in the range. Array bounds scan at most as many entries per read as
    /// direct evaluation would. This returns `None` more often than
    /// [`TapeBuilder::known_over_box`]: an operator it does not
    /// bound, a value that is not finite, or a divisor that may be zero.
    ///
    /// The bounds are exact for what is computed: the executor's rounding is
    /// monotone, so a sum, difference or product of values within bounds is
    /// within the same operation of the bounds; a comparison is `[1, 1]` or
    /// `[0, 0]` only when the bounds decide it for every element.
    pub(super) fn known_range(&self, e: &Expr, bx: &LBox) -> Option<Range> {
        if bx.tuple != 0 || crate::precision::is_f32() {
            return None;
        }
        self.range_rec(e, bx)
    }

    fn range_rec(&self, e: &Expr, bx: &LBox) -> Option<Range> {
        let r = match e {
            Expr::Number(x) => (*x, *x),
            Expr::Integer(x) => (*x as f64, *x as f64),
            Expr::Variable(name) => {
                if let Some(v) = bx.cbind(name) {
                    (v as f64, v as f64)
                } else if let Some(a) = bx.syms.iter().position(|s| s == name) {
                    let lo = bx.lo[a];
                    (lo as f64, (lo + bx.shape[a] as i64 - 1) as f64)
                } else {
                    if self.rule.sweep.as_ref().is_some_and(|sw| {
                        sw.binds.iter().any(|(b, _)| b == name) || sw.var == *name
                    }) || self.state_read_ix(name).is_some()
                    {
                        return None;
                    }
                    match self.known_array(name)? {
                        (shape, _, vals) if shape.is_empty() => (vals[0], vals[0]),
                        _ => return None,
                    }
                }
            }
            Expr::Operator(node) => self.range_op(node, bx)?,
        };
        (r.0.is_finite() && r.1.is_finite() && r.0 <= r.1).then_some(r)
    }

    fn range_op(&self, node: &ExpressionNode, bx: &LBox) -> Option<Range> {
        if node.expr.is_some() {
            return None;
        }
        let args = &node.args;
        let op = node.op.as_str();
        match op {
            "index" => return self.range_index(node, bx),
            "ifelse" if args.len() == 3 => {
                let c = self.range_rec(&args[0], bx)?;
                return match truth(c) {
                    Some(t) => self.range_rec(&args[if t { 1 } else { 2 }], bx),
                    None => {
                        let a = self.range_rec(&args[1], bx)?;
                        let b = self.range_rec(&args[2], bx)?;
                        Some((a.0.min(b.0), a.1.max(b.1)))
                    }
                };
            }
            "-" if args.len() == 1 => {
                let a = self.range_rec(&args[0], bx)?;
                return Some((-a.1, -a.0));
            }
            "not" if args.len() == 1 => {
                let a = self.range_rec(&args[0], bx)?;
                return Some(bool_range(truth(a).map(|t| !t)));
            }
            _ => {}
        }
        let bin = BinCode::of(op);
        if args.len() < 2 {
            return None;
        }
        let k = binary_kernel_of(bin);
        let mut acc = self.range_rec(&args[0], bx)?;
        for a in &args[1..] {
            let b = self.range_rec(a, bx)?;
            acc = match bin {
                BinCode::Add | BinCode::Sub | BinCode::Mul => {
                    let (x, y) = if bin == BinCode::Sub {
                        (acc, (b.1, b.0))
                    } else {
                        (acc, b)
                    };
                    let c = [k(x.0, y.0), k(x.0, y.1), k(x.1, y.0), k(x.1, y.1)];
                    (
                        c.iter().copied().fold(f64::INFINITY, f64::min),
                        c.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    )
                }
                BinCode::Min => (acc.0.min(b.0), acc.1.min(b.1)),
                BinCode::Max => (acc.0.max(b.0), acc.1.max(b.1)),
                BinCode::Lt => bool_range(decide(acc.1 < b.0, acc.0 >= b.1)),
                BinCode::Le => bool_range(decide(acc.1 <= b.0, acc.0 > b.1)),
                BinCode::Gt => bool_range(decide(acc.0 > b.1, acc.1 <= b.0)),
                BinCode::Ge => bool_range(decide(acc.0 >= b.1, acc.1 < b.0)),
                BinCode::Eq => bool_range(decide(
                    acc.0 == acc.1 && b.0 == b.1 && acc.0 == b.0,
                    acc.1 < b.0 || acc.0 > b.1,
                )),
                BinCode::Ne => bool_range(decide(
                    acc.1 < b.0 || acc.0 > b.1,
                    acc.0 == acc.1 && b.0 == b.1 && acc.0 == b.0,
                )),
                BinCode::And => bool_range(match (truth(acc), truth(b)) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                }),
                BinCode::Or => bool_range(match (truth(acc), truth(b)) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                }),
                _ => return None,
            };
            if !(acc.0.is_finite() && acc.1.is_finite()) {
                return None;
            }
        }
        Some(acc)
    }

    /// Bounds on a known array read at subscripts with integer bounds: the
    /// least and largest value over every position the bounds allow, each
    /// inside the array.
    fn range_index(&self, node: &ExpressionNode, bx: &LBox) -> Option<Range> {
        let Some(Expr::Variable(name)) = node.args.first() else {
            return None;
        };
        let (shape, origin, vals) = self.known_array(name)?;
        let subs = &node.args[1..];
        if subs.len() != shape.len() || shape.is_empty() {
            return None;
        }
        let mut lo = Vec::with_capacity(subs.len());
        let mut len = Vec::with_capacity(subs.len());
        for (d, s) in subs.iter().enumerate() {
            let (a, b) = self.range_rec(s, bx)?;
            if a.fract() != 0.0 || b.fract() != 0.0 {
                return None;
            }
            let (a, b) = (a as i64 - origin[d], b as i64 - origin[d]);
            if a < 0 || b >= shape[d] as i64 {
                return None;
            }
            lo.push(a as usize);
            len.push((b - a + 1) as usize);
        }
        if len.iter().product::<usize>() > bx.shape.iter().product() {
            return None;
        }
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut idx = vec![0usize; len.len()];
        loop {
            let mut p = 0usize;
            for d in 0..idx.len() {
                p = p * shape[d] + lo[d] + idx[d];
            }
            let v = vals[p];
            if !v.is_finite() {
                return None;
            }
            min = min.min(v);
            max = max.max(v);
            let mut d = idx.len();
            loop {
                if d == 0 {
                    return Some((min, max));
                }
                d -= 1;
                idx[d] += 1;
                if idx[d] < len[d] {
                    break;
                }
                idx[d] = 0;
            }
        }
    }
}

/// Whether every value in `r` is nonzero (`Some(true)`), every one is zero
/// (`Some(false)`), or the bounds do not say.
pub(super) fn range_truth(r: Range) -> Option<bool> {
    truth(r)
}

fn truth(r: Range) -> Option<bool> {
    if r.0 > 0.0 || r.1 < 0.0 {
        Some(true)
    } else if r.0 == 0.0 && r.1 == 0.0 {
        Some(false)
    } else {
        None
    }
}

/// A comparison's bounds: `[1, 1]` when always true, `[0, 0]` when never.
fn decide(always: bool, never: bool) -> Option<bool> {
    if always {
        Some(true)
    } else if never {
        Some(false)
    } else {
        None
    }
}

fn bool_range(t: Option<bool>) -> Range {
    match t {
        Some(true) => (1.0, 1.0),
        Some(false) => (0.0, 0.0),
        None => (0.0, 1.0),
    }
}

fn map1(a: &KnownBox, n: usize, f: impl Fn(f64) -> f64) -> KnownBox {
    match a {
        KnownBox::One(x) => KnownBox::One(f(*x)),
        _ => KnownBox::Each(Arc::new((0..n).map(|k| f(a.at(k))).collect())),
    }
}

fn map2(a: &KnownBox, b: &KnownBox, n: usize, f: fn(f64, f64) -> f64) -> KnownBox {
    match (a, b) {
        (KnownBox::One(x), KnownBox::One(y)) => KnownBox::One(f(*x, *y)),
        _ => KnownBox::Each(Arc::new((0..n).map(|k| f(a.at(k), b.at(k))).collect())),
    }
}

#[cfg(test)]
mod dense_tests {
    use super::*;

    #[test]
    fn bounds_decline_a_rectangle_larger_than_the_read_box() {
        let inputs = ForcingInputs {
            shapes: Default::default(),
            unsized_: Default::default(),
            discrete: &HashSet::new(),
        };
        let vars = IndexMap::new();
        let consts = ConstArrayScope::default();
        let mut builder = TapeBuilder::new(&vars, &[], Default::default(), &consts, &inputs);
        let slot = builder
            .emit_const_data(&[4, 4], &[1, 1], Arc::new(vec![1.0; 16]), false)
            .unwrap();
        builder
            .obs_defined
            .insert("A".into(), ObsVal::Taped(LV::Arr(slot)));
        let names = ["i".to_string()];
        let bx = LBox::new(&names, [1].into_iter().collect(), [4].into_iter().collect());
        let index = |second| {
            Expr::Operator(Arc::new(ExpressionNode {
                op: "index".into(),
                args: vec![
                    Expr::Variable("A".into()),
                    Expr::Variable("i".into()),
                    second,
                ],
                ..Default::default()
            }))
        };
        let diagonal = index(Expr::Variable("i".into()));
        assert!(builder.known_range(&diagonal, &bx).is_none());
        let exact = builder.known_over_box(&diagonal, &bx).unwrap();
        assert!((0..4).all(|k| exact.at(k) == 1.0));
        assert_eq!(
            builder.known_range(&index(Expr::Integer(1)), &bx),
            Some((1.0, 1.0))
        );
    }

    /// The flat layout gives every element `at` gives, for each lazy form.
    #[test]
    fn dense_matches_at() {
        let n = 2 * 3 * 4;
        let vals: Arc<Vec<f64>> = Arc::new((0..20).map(|i| i as f64 * 0.5 - 3.0).collect());
        let forms = [
            KnownBox::One(2.5),
            KnownBox::Axis {
                lo: -1,
                inner: 4,
                len: 3,
            },
            KnownBox::Axis {
                lo: 7,
                inner: 1,
                len: 4,
            },
            KnownBox::Gather(Arc::new(Gather {
                vals: vals.clone(),
                dims: vec![(1, 1, 4, 1), (5, 12, 2, 2)],
            })),
            KnownBox::Gather(Arc::new(Gather {
                vals,
                dims: vec![(1, 4, 3, 0), (4, 1, 1, 3)],
            })),
        ];
        for f in &forms {
            let d = f.dense(n);
            for k in 0..n {
                assert_eq!(d.at(k).to_bits(), f.at(k).to_bits(), "{f:?} at {k}");
            }
        }
    }
}
