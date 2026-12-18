//! `x ^ c` for a build-time constant exponent `c`, without XLA's `power`.
//!
//! XLA:CPU lowers `power` to one scalar call of the C library's `pow` per
//! element, an order of magnitude or more slower than a vectorized multiply,
//! divide or `sqrt`. Most exponents a model
//! writes are constants, and most of those are integers or multiples of a
//! quarter — `x^1.5`, `x^0.25`, `x^0.75` in bulk-microphysics fall speeds and
//! moments. Those have spellings in a few correctly rounded operations:
//!
//! * `c = n` (integer, `1 <= |n| <= MAX_INT`): repeated squaring;
//! * `c = n + q`, `q` in {1/4, 1/2, 3/4}: `x^n * sqrt(x)` / `* sqrt(sqrt(x))`
//!   / `* sqrt(x)*sqrt(sqrt(x))`;
//!
//! and for `c < 0` one reciprocal: of the base, `(1/x)^|c|`, when `|c| >= 1`,
//! and of the result, `1 / x^|c|`, when `|c| < 1` (see "Range" for why).
//!
//! Every exponent of any other form, and every exponent not known at build
//! time, keeps XLA's `power`.
//!
//! ## Accuracy
//!
//! `pow` is within about half an ulp. Each rounding here adds at most half
//! an ulp of relative error, and raising a value to the power `k` multiplies
//! the relative error it already carries by `k`: `x^n` by repeated squaring
//! is within about `(n - 1)/2` ulp, each square root, the final product and
//! a final reciprocal add half an ulp more, and a reciprocal taken first
//! carries its half ulp times `|c|` into the result. `MAX_INT = 4` keeps every
//! plan within several ulp of `pow` (the test below checks 8 ulp, counted in
//! the result's binade, over 40,000 bases per exponent); a larger integer
//! part would let the squarings' error grow. So this lane differs from
//! `pow` (which the native lanes and the Julia XLA lane call) by up to a few
//! units in the last place: the same kind of difference the emitter already
//! accepts against the interpreter (XLA's `exp`/`log`/`pow` are not Rust's
//! libm; the `transcendental` tolerance class is rtol 1e-12), and XLA's own
//! algebraic simplifier already rewrites `x^2` to `x*x` the same way.
//!
//! ## Range
//!
//! XLA:CPU flushes subnormal values to zero, so an intermediate that leaves
//! the normal range where the result does not would change the result. With
//! the base `b` (`x`, or `1/x`) raised to `|c|`, every partial power is
//! `b^k` for some `0 < k <= |c|`: at most the result when `|b| > 1` and at
//! least it when `|b| < 1`, so none overflows or underflows unless the
//! result does. The reciprocal is what needs placing:
//!
//! * `|c| >= 1`: `1 / x^|c|` would underflow `x^|c|` to a subnormal (flushed
//!   to zero, so `+inf`) for `|x|` small enough that the result is still
//!   finite (`x = 1e-77, c = -4` gives `pow = 1.0e308`). `(1/x)^|c|` has no
//!   such gap: `1/x` is subnormal only for `|x| > 2^1022`, where the result
//!   `|x|^c <= 2^-1022` is subnormal or zero itself.
//! * `|c| < 1`: `1/x` would be subnormal for `|x| > 2^1022` where the result
//!   (`1.7e308 ^ -0.25 = 8.7e-78`) is normal; but `x^|c|` stays normal for
//!   every normal `x`, so the reciprocal goes last.
//!
//! ## IEEE special values
//!
//! An integer exponent's product reproduces `pow` on every special operand
//! (signed zeros, infinities, NaN, negative bases) by itself. For a
//! non-integer exponent `pow` is NaN at a negative finite base and otherwise
//! its value at `|x|`; `sqrt` alone would differ at `-0` (`sqrt(-0) = -0`)
//! and `-inf` (NaN). So the powers are taken of `|x|` (or `|1/x|`) and a
//! negative finite `x` is mapped to NaN by a select, read from `x` itself
//! (`1/x` of a huge negative `x` is a flushed `-0`). On XLA:CPU a negative
//! subnormal base can compare as `-0`, so its fractional power can yield the
//! corresponding zero-base result (esm-spec §4.2).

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

/// `|b| ^ (quarters/4)`, `quarters` in 1..=3.
fn quarter_pow(b: &XlaOp, quarters: u32) -> xla::Result<XlaOp> {
    let s = b.sqrt()?;
    Ok(match quarters {
        1 => s.sqrt()?,
        2 => s,
        3 => {
            let q = s.sqrt()?;
            s.mul_(&q)?
        }
        _ => unreachable!("quarters < 4"),
    })
}

/// Emit `x ^ c` by `plan` (see the module docs).
pub(crate) fn emit(x: &XlaOp, p: PowPlan) -> xla::Result<XlaOp> {
    let recip_first = p.recip && p.n >= 1;
    let b = if recip_first {
        splat(x, 1.0)?.div_(x)?
    } else {
        x.clone()
    };
    if p.quarters == 0 {
        let r = int_pow(&b, p.n)?;
        return if p.recip && !recip_first {
            splat(x, 1.0)?.div_(&r)
        } else {
            Ok(r)
        };
    }
    // A non-integer exponent: pow's value at every base but a negative
    // finite one is its value at `|x|`, and NaN at a negative finite one.
    // The test reads `x`, not `b`: `1/x` of a huge negative `x` flushes to
    // `-0`.
    let a = b.abs()?;
    let mut r = quarter_pow(&a, p.quarters)?;
    if p.n >= 1 {
        r = int_pow(&a, p.n)?.mul_(&r)?;
    }
    if p.recip && !recip_first {
        r = splat(x, 1.0)?.div_(&r)?;
    }
    let neg = x
        .lt(&splat(x, 0.0)?)?
        .and(&x.gt(&splat(x, f64::NEG_INFINITY)?)?)?;
    neg.select(&splat(x, f64::NAN)?, &r)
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

    #[test]
    fn fractional_power_of_negative_subnormal() {
        if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
            eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
            return;
        }
        let client = crate::xla_runtime::client().expect("client");
        let b = XlaBuilder::new("pow_negative_subnormal");
        let x = b.parameter(0, f64::TY, &[1], "x").expect("x");
        let comp = emit(&x, plan(0.5).unwrap())
            .and_then(|r| r.build())
            .expect("build");
        let exe = client.compile(&comp).expect("compile");
        let base = f64::from_bits(0x8008_0000_0000_0000); // -2^-1023
        let r = exe
            .execute::<xla::Literal>(&[xla::Literal::vec1(&[base])])
            .expect("execute");
        let got: Vec<f64> = r[0][0]
            .to_literal_sync()
            .and_then(|l| l.to_vec())
            .expect("output");
        assert!(
            got[0].is_nan() || got[0].to_bits() == 0,
            "{base:e}^0.5 = {:e}, expected NaN or flushed-base +0",
            got[0]
        );
    }

    /// Every plan against libm's `pow`: within a few ulp on random normal
    /// bases of both signs over every binade, finite wherever `pow` is (the
    /// negative exponents whose `x^|c|` is subnormal), and bit-identical (signs of
    /// zero included) on every special operand.
    #[test]
    fn matches_pow_within_a_few_ulp_and_on_special_operands() {
        if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
            eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
            return;
        }
        let underflow_base = 2f64.powi(-520);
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
            // `x^|c|` subnormal while `x^c` is finite (c <= -1), and the
            // other side of the range.
            1e-77,
            1.2e-77,
            -1e-77,
            2e-103,
            1e-62,
            3e-155,
            1.7e308,
            1.5 * 2f64.powi(1022),
            2f64.powi(-1022) * 1.5,
            2f64.powi(-255),
            2f64.powi(256),
            underflow_base,
        ];
        let mut seed = 0x9e3779b97f4a7c15u64;
        for k in 0..40000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let m = 1.0 + (seed >> 11) as f64 / (1u64 << 53) as f64;
            // Half the bases over 120 binades around 1, half over every
            // normal binade (where most results overflow or underflow, and
            // those near the edges must still match).
            let e = if k % 2 == 0 {
                ((seed >> 3) % 120) as i32 - 60
            } else {
                ((seed >> 3) % 2046) as i32 - 1022
            };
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
                if (xi == 1e-77 || xi == 1.2e-77) && (c == -4.0 || c == -3.75) {
                    eprintln!("{xi:e}^{c} = {g:e}, pow gives {want:e}");
                }
                // XLA:CPU flushes subnormal results to zero.
                if want != 0.0 && want.abs() < f64::MIN_POSITIVE {
                    if xi == underflow_base && c == 2.0 {
                        // The square is exactly 2^-1040 with gradual underflow.
                        assert_eq!(want.to_bits(), 1 << 34);
                        assert!(
                            g.to_bits() == 0 || g == want,
                            "{xi:e}^2 = {g:e}, expected {want:e} or flushed +0"
                        );
                    }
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
                    assert!(u <= 8, "{xi:e}^{c}: {g:e} vs pow {want:e} ({u} ulp)");
                    worst = worst.max(u);
                }
            }
        }
        eprintln!("worst error over every plan: {worst} ulp");
    }
}
