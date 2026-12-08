//! `x ^ c` for a build-time constant exponent `c`, without XLA's `power`.
//!
//! XLA:CPU lowers `power` to one scalar call of the C library's `pow` per
//! element (about 28 ns on the storm's host, against well under 1 ns for a
//! vectorized multiply and about 2 ns for a `sqrt`). Most exponents a model
//! writes are constants, and most of those are integers or multiples of a
//! quarter — `x^1.5`, `x^0.25`, `x^0.75` in bulk-microphysics fall speeds and
//! moments. Those have spellings in a few correctly rounded operations:
//!
//! * `c = n` (integer, `1 <= |n| <= MAX_INT`): repeated squaring, then one
//!   reciprocal when `c < 0`;
//! * `c = n + q`, `q` in {1/4, 1/2, 3/4}: `x^n * sqrt(x)` / `* sqrt(sqrt(x))`
//!   / `* sqrt(x)*sqrt(sqrt(x))`, then one reciprocal when `c < 0`.
//!
//! Every exponent of any other form, and every exponent not known at build
//! time, keeps XLA's `power`.
//!
//! ## Accuracy
//!
//! `pow` is within about half an ulp. Each rounding here adds at most half
//! an ulp of relative error, and a squaring doubles what its operand already
//! carries, so `x^n` by repeated squaring is within about `(n - 1)/2` ulp and
//! each square root, the final product and the reciprocal add half an ulp
//! more. `MAX_INT = 4` keeps every plan within a few ulp of `pow` (the test
//! below checks 6 ulp, counted in the result's binade, over 20,000 bases per
//! exponent); a larger integer part would let the squarings' error grow. That is the same kind of
//! difference the emitter already accepts against the interpreter (XLA's
//! `exp`/`log`/`pow` are not Rust's libm; the `transcendental` tolerance
//! class is rtol 1e-12), and XLA's own algebraic simplifier already rewrites
//! `x^2` to `x*x` the same way.
//!
//! No intermediate overflows or underflows where the result does not: for
//! `|x| > 1` every partial power is at most the result, and for `|x| < 1` at
//! least it.
//!
//! ## IEEE special values
//!
//! An integer exponent's product reproduces `pow` on every special operand
//! (signed zeros, infinities, NaN, negative bases) by itself. With a quarter
//! or half, `sqrt` differs from `pow` at two operands: `sqrt(-0) = -0` where
//! `pow(-0, c) = +0` (or `+inf` for `c < 0`), and `sqrt(-inf) = NaN` where
//! `pow(-inf, c) = +inf` (or `+0`). The base is replaced by `|x|` exactly
//! there, so the result agrees with `pow` on every special operand; a
//! negative finite base still gives NaN through `sqrt`, as `pow` does for a
//! non-integer exponent.

use xla::XlaOp;

/// The largest `|integer part|` of an exponent spelled as a product.
pub(crate) const MAX_INT: f64 = 4.0;

/// How `x ^ c` is spelled, or `None` to keep XLA's `power`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PowPlan {
    /// `|c|`'s integer part.
    pub n: u32,
    /// `|c|`'s fractional part in quarters: 0, 1, 2 or 3.
    pub quarters: u32,
    /// `c < 0`: take the reciprocal at the end.
    pub recip: bool,
}

/// The spelling of `x ^ c` for a constant `c`, if it has one.
pub(crate) fn plan(c: f64) -> Option<PowPlan> {
    if !c.is_finite() || c == 0.0 {
        return None;
    }
    let a = c.abs();
    let q = a * 4.0;
    if q != q.trunc() || a.trunc() > MAX_INT {
        return None;
    }
    let n = a.trunc() as u32;
    let quarters = (q - 4.0 * a.trunc()) as u32;
    // `x^1` is `x` and `x^-1` a reciprocal: both are XLA's own rewrites too,
    // but spelling them here keeps one rule for every plan.
    Some(PowPlan {
        n,
        quarters,
        recip: c < 0.0,
    })
}

fn splat(like: &XlaOp, v: f64) -> xla::Result<XlaOp> {
    let d = like.dims()?;
    let c = like.builder().c0(v)?;
    if d.is_empty() {
        return Ok(c);
    }
    let d: Vec<i64> = d.iter().map(|&x| x as i64).collect();
    c.broadcast(&d)
}

/// `x^n` by repeated squaring, `n >= 1`.
fn int_pow(x: &XlaOp, n: u32) -> xla::Result<XlaOp> {
    debug_assert!(n >= 1);
    let mut acc: Option<XlaOp> = None;
    let mut base = x.clone();
    let mut k = n;
    loop {
        if k & 1 == 1 {
            acc = Some(match acc {
                None => base.clone(),
                Some(a) => a.mul_(&base)?,
            });
        }
        k >>= 1;
        if k == 0 {
            break;
        }
        base = base.mul_(&base)?;
    }
    Ok(acc.expect("n >= 1 sets a bit"))
}

/// Emit `x ^ c` by `plan` (see the module docs).
pub(crate) fn emit(x: &XlaOp, p: PowPlan) -> xla::Result<XlaOp> {
    let r = if p.quarters == 0 {
        int_pow(x, p.n)?
    } else {
        // pow's value at -0 and -inf for a non-integer exponent is its value
        // at +0 and +inf.
        let zero = splat(x, 0.0)?;
        let ninf = splat(x, f64::NEG_INFINITY)?;
        let edge = x.eq(&zero)?.or(&x.eq(&ninf)?)?;
        let xs = edge.select(&x.abs()?, x)?;
        let s = xs.sqrt()?;
        let frac = match p.quarters {
            1 => s.sqrt()?,
            2 => s,
            3 => {
                let q = s.sqrt()?;
                s.mul_(&q)?
            }
            _ => unreachable!("quarters < 4"),
        };
        if p.n == 0 {
            frac
        } else {
            int_pow(&xs, p.n)?.mul_(&frac)?
        }
    };
    if p.recip {
        splat(x, 1.0)?.div_(&r)
    } else {
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xla::{ArrayElement, XlaBuilder};

    #[test]
    fn plans() {
        assert_eq!(plan(0.0), None);
        assert_eq!(plan(0.8), None);
        assert_eq!(plan(1.0 / 3.0), None);
        assert_eq!(plan(f64::NAN), None);
        assert_eq!(plan(5.0), None);
        assert_eq!(plan(5.25), None);
        assert_eq!(
            plan(2.0),
            Some(PowPlan {
                n: 2,
                quarters: 0,
                recip: false
            })
        );
        assert_eq!(
            plan(-1.5),
            Some(PowPlan {
                n: 1,
                quarters: 2,
                recip: true
            })
        );
        assert_eq!(
            plan(0.75),
            Some(PowPlan {
                n: 0,
                quarters: 3,
                recip: false
            })
        );
        assert_eq!(
            plan(4.25),
            Some(PowPlan {
                n: 4,
                quarters: 1,
                recip: false
            })
        );
    }

    fn ulps(a: f64, b: f64) -> u64 {
        if a.is_nan() && b.is_nan() {
            return 0;
        }
        if a.to_bits() == b.to_bits() {
            return 0;
        }
        if a.is_nan() || b.is_nan() || a.is_sign_negative() != b.is_sign_negative() {
            return u64::MAX;
        }
        let (x, y) = (a.to_bits() as i64, b.to_bits() as i64);
        (x - y).unsigned_abs()
    }

    /// Every plan against libm's `pow`: within a few ulp on random normal
    /// bases of both signs over many binades, and bit-identical (signs of
    /// zero included) on every special operand.
    #[test]
    fn matches_pow_within_a_few_ulp_and_on_special_operands() {
        if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
            eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
            return;
        }
        let mut xs: Vec<f64> = vec![
            0.0,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            1.0,
            -1.0,
            2.0,
            -2.0,
            0.5,
            -0.5,
            f64::MIN_POSITIVE,
            f64::MAX,
        ];
        let mut seed = 0x9e3779b97f4a7c15u64;
        for _ in 0..20000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let m = 1.0 + (seed >> 11) as f64 / (1u64 << 53) as f64;
            let e = ((seed >> 3) % 120) as i32 - 60;
            let s = if seed & 1 == 1 { -1.0 } else { 1.0 };
            xs.push(s * m * 2f64.powi(e));
        }
        let mut cs = Vec::new();
        for q in 1..=(4 * MAX_INT as i32 + 3) {
            cs.push(q as f64 / 4.0);
            cs.push(-(q as f64) / 4.0);
        }
        let client = crate::xla_runtime::client().expect("client");
        let b = XlaBuilder::new("pow_plans");
        let x = b.parameter(0, f64::TY, &[xs.len() as i64], "x").expect("x");
        let mut outs = Vec::new();
        let mut planned = Vec::new();
        for &c in &cs {
            if let Some(p) = plan(c) {
                outs.push(emit(&x, p).expect("emit"));
                planned.push(c);
            }
        }
        assert_eq!(planned.len(), cs.len(), "every quarter up to MAX_INT plans");
        // One flat output: every plan's result, one after another.
        let flat = outs[0].concat_in_dim(&outs[1..], 0).expect("concat");
        let comp = flat.build().expect("build");
        let exe = client.compile(&comp).expect("compile");
        let r = exe
            .execute::<xla::Literal>(&[xla::Literal::vec1(&xs)])
            .expect("execute");
        let all: Vec<f64> = r[0][0]
            .to_literal_sync()
            .and_then(|l| l.to_vec())
            .expect("output");
        assert_eq!(all.len(), planned.len() * xs.len());
        let mut worst = 0u64;
        for (k, &c) in planned.iter().enumerate() {
            let got = &all[k * xs.len()..(k + 1) * xs.len()];
            for (i, &xi) in xs.iter().enumerate() {
                let want = xi.powf(c);
                let g = got[i];
                // XLA:CPU flushes subnormal results to zero.
                if want != 0.0 && want.abs() < f64::MIN_POSITIVE {
                    continue;
                }
                let special = !xi.is_finite() || xi == 0.0 || !want.is_finite() || want == 0.0;
                let u = ulps(g, want);
                if want.is_nan() {
                    assert!(g.is_nan(), "{xi:e}^{c} = {g:e}, pow gives NaN");
                } else if special {
                    assert_eq!(
                        g.to_bits(),
                        want.to_bits(),
                        "special operand: {xi:e}^{c} = {g:e}, pow gives {want:e}"
                    );
                } else {
                    assert!(u <= 6, "{xi:e}^{c}: {g:e} vs pow {want:e} ({u} ulp)");
                    worst = worst.max(u);
                }
            }
        }
        eprintln!("worst error over every plan: {worst} ulp");
    }
}
