//! The scalar arithmetic of the array evaluators: one `#[inline(always)]`
//! function per operator, generic over the element width.
//!
//! Every kernel table and every monomorphized fast path — the per-cell
//! oracle's `apply_binary` / `apply_unary`, the shared function-pointer tables
//! in binary64 and binary32, and the tape executors' inlined element loops —
//! calls these, so an operator's arithmetic is written once. Values travel in
//! `f64` carriers; a binary32 kernel narrows its operands, calls the `f32`
//! instance and widens the result, which is exact. Comparisons narrow too:
//! the carriers of two values that round to the same `f32` must compare
//! equal. The `f32` elementary functions are the `f32` libm entry points
//! (`expf`, `logf`, …), not the binary64 function rounded afterwards.

use num_traits::Float;

/// An element type the kernels run at: `f64` or `f32`.
pub(crate) trait Elem: Float {
    /// The 1 / 0 encoding of a boolean.
    fn flag(b: bool) -> Self;
    /// This type's value of an `f64` carrier (exact for a carrier of a value
    /// of this type).
    fn narrow(x: f64) -> Self;
    /// The `f64` carrier of a value (exact).
    fn widen(self) -> f64;
}

impl Elem for f64 {
    #[inline(always)]
    fn flag(b: bool) -> f64 {
        // A select of two constants is one mask in a vector loop; a cast
        // goes through the integers.
        if b { 1.0 } else { 0.0 }
    }
    #[inline(always)]
    fn narrow(x: f64) -> f64 {
        x
    }
    #[inline(always)]
    fn widen(self) -> f64 {
        self
    }
}

impl Elem for f32 {
    #[inline(always)]
    fn flag(b: bool) -> f32 {
        if b { 1.0 } else { 0.0 }
    }
    #[inline(always)]
    fn narrow(x: f64) -> f32 {
        x as f32
    }
    #[inline(always)]
    fn widen(self) -> f64 {
        self as f64
    }
}

/// [`Elem::narrow`] as a function, for the kernel macros.
#[inline(always)]
pub(crate) fn n<F: Elem>(x: f64) -> F {
    F::narrow(x)
}

/// [`Elem::widen`] as a function, for the kernel macros.
#[inline(always)]
pub(crate) fn w<F: Elem>(x: F) -> f64 {
    x.widen()
}

#[inline(always)]
pub(crate) fn add<F: Elem>(x: F, y: F) -> F {
    x + y
}
#[inline(always)]
pub(crate) fn sub<F: Elem>(x: F, y: F) -> F {
    x - y
}
#[inline(always)]
pub(crate) fn mul<F: Elem>(x: F, y: F) -> F {
    x * y
}
#[inline(always)]
pub(crate) fn div<F: Elem>(x: F, y: F) -> F {
    x / y
}
/// `x ^ y`. An exponent of zero or one at a base that is not NaN skips the
/// C library's `pow`: `x ^ ±0` is 1 (C99 F.9.4.4) and `x ^ 1` is `x`, which
/// is the exact power, so a `pow` within less than an ulp (glibc's is within
/// about half) returns it too. These exponents are common in tables of
/// small integer powers (stoichiometric coefficients, the powers of a
/// polynomial's terms), where `pow` costs tens of cycles per element. A NaN
/// base keeps `pow`, which quiets a signaling NaN even at exponent zero.
#[inline(always)]
pub(crate) fn pow<F: Elem>(x: F, y: F) -> F {
    if !x.is_nan() {
        if y == F::zero() {
            return F::one();
        }
        if y == F::one() {
            return x;
        }
    }
    x.powf(y)
}
#[inline(always)]
pub(crate) fn atan2<F: Elem>(x: F, y: F) -> F {
    x.atan2(y)
}
/// IEEE 754-2019 `minimum` with NaN propagation and −0 < +0.
#[inline(always)]
pub(crate) fn min<F: Elem>(x: F, y: F) -> F {
    if x.is_nan() || y.is_nan() {
        F::nan()
    } else if x.is_zero() && y.is_zero() {
        if x.is_sign_negative() { x } else { y }
    } else {
        x.min(y)
    }
}
/// IEEE 754-2019 `maximum` with NaN propagation and −0 < +0.
#[inline(always)]
pub(crate) fn max<F: Elem>(x: F, y: F) -> F {
    if x.is_nan() || y.is_nan() {
        F::nan()
    } else if x.is_zero() && y.is_zero() {
        if x.is_sign_positive() { x } else { y }
    } else {
        x.max(y)
    }
}
/// Exact equality with the native relop, so `inf == inf`.
#[inline(always)]
pub(crate) fn eq<F: Elem>(x: F, y: F) -> F {
    F::flag(x == y)
}
#[inline(always)]
pub(crate) fn ne<F: Elem>(x: F, y: F) -> F {
    F::flag(x != y)
}
#[inline(always)]
pub(crate) fn lt<F: Elem>(x: F, y: F) -> F {
    F::flag(x < y)
}
#[inline(always)]
pub(crate) fn le<F: Elem>(x: F, y: F) -> F {
    F::flag(x <= y)
}
#[inline(always)]
pub(crate) fn gt<F: Elem>(x: F, y: F) -> F {
    F::flag(x > y)
}
#[inline(always)]
pub(crate) fn ge<F: Elem>(x: F, y: F) -> F {
    F::flag(x >= y)
}
/// Nonzero is true; the result is a strict 1 / 0 flag.
#[inline(always)]
pub(crate) fn and<F: Elem>(x: F, y: F) -> F {
    F::flag((x != F::zero()) & (y != F::zero()))
}
#[inline(always)]
pub(crate) fn or<F: Elem>(x: F, y: F) -> F {
    F::flag((x != F::zero()) | (y != F::zero()))
}

#[inline(always)]
pub(crate) fn exp<F: Elem>(x: F) -> F {
    x.exp()
}
/// The natural logarithm (`log` in the format).
#[inline(always)]
pub(crate) fn ln<F: Elem>(x: F) -> F {
    x.ln()
}
#[inline(always)]
pub(crate) fn log10<F: Elem>(x: F) -> F {
    x.log10()
}
#[inline(always)]
pub(crate) fn sqrt<F: Elem>(x: F) -> F {
    x.sqrt()
}
#[inline(always)]
pub(crate) fn abs<F: Elem>(x: F) -> F {
    x.abs()
}
/// -1 or +1, and a zero or NaN unchanged: `sign(-0.0)` is `-0.0` and
/// `sign(NaN)` is NaN (esm-spec §4.2).
#[inline(always)]
pub(crate) fn sign<F: Elem>(x: F) -> F {
    if x > F::zero() {
        F::one()
    } else if x < F::zero() {
        -F::one()
    } else {
        x
    }
}
#[inline(always)]
pub(crate) fn floor<F: Elem>(x: F) -> F {
    x.floor()
}
#[inline(always)]
pub(crate) fn ceil<F: Elem>(x: F) -> F {
    x.ceil()
}
#[inline(always)]
pub(crate) fn sin<F: Elem>(x: F) -> F {
    x.sin()
}
#[inline(always)]
pub(crate) fn cos<F: Elem>(x: F) -> F {
    x.cos()
}
#[inline(always)]
pub(crate) fn tan<F: Elem>(x: F) -> F {
    x.tan()
}
#[inline(always)]
pub(crate) fn asin<F: Elem>(x: F) -> F {
    x.asin()
}
#[inline(always)]
pub(crate) fn acos<F: Elem>(x: F) -> F {
    x.acos()
}
#[inline(always)]
pub(crate) fn atan<F: Elem>(x: F) -> F {
    x.atan()
}
#[inline(always)]
pub(crate) fn sinh<F: Elem>(x: F) -> F {
    x.sinh()
}
#[inline(always)]
pub(crate) fn cosh<F: Elem>(x: F) -> F {
    x.cosh()
}
#[inline(always)]
pub(crate) fn tanh<F: Elem>(x: F) -> F {
    x.tanh()
}
#[inline(always)]
pub(crate) fn asinh<F: Elem>(x: F) -> F {
    x.asinh()
}
#[inline(always)]
pub(crate) fn acosh<F: Elem>(x: F) -> F {
    x.acosh()
}
#[inline(always)]
pub(crate) fn atanh<F: Elem>(x: F) -> F {
    x.atanh()
}

/// Γ(x) and ln|Γ(x)| (esm-spec §4.2) at the element type.
///
/// Rust's std has no gamma function, so these dispatch to the `libm` crate —
/// the pure-Rust musl port, which is what this crate's other elementwise
/// transcendentals already build on through num-traits: wasm-safe,
/// deterministic, with both the f64 entry points (`libm::tgamma` /
/// `libm::lgamma`) and the f32 ones (`libm::tgammaf` / `libm::lgammaf`), the
/// latter used here so a binary32 lane is the f32 libm value, not the binary64
/// one rounded afterwards (this file's convention, see the module docs).
/// `libm::lgamma` is log|Γ(x)| — exactly the format's `loggamma`.
pub(crate) trait GammaFn: Elem {
    fn gamma(self) -> Self;
    fn loggamma(self) -> Self;
}
impl GammaFn for f64 {
    #[inline(always)]
    fn gamma(self) -> f64 {
        libm::tgamma(self)
    }
    #[inline(always)]
    fn loggamma(self) -> f64 {
        libm::lgamma(self)
    }
}
impl GammaFn for f32 {
    #[inline(always)]
    fn gamma(self) -> f32 {
        libm::tgammaf(self)
    }
    #[inline(always)]
    fn loggamma(self) -> f32 {
        libm::lgammaf(self)
    }
}
#[inline(always)]
pub(crate) fn gamma<F: Elem + GammaFn>(x: F) -> F {
    x.gamma()
}
#[inline(always)]
pub(crate) fn loggamma<F: Elem + GammaFn>(x: F) -> F {
    x.loggamma()
}

/// erf(x) and erfc(x) (esm-spec §4.2) at the element type.
///
/// Rust's std has no error functions either (unlike C's <math.h>), so these
/// dispatch to the same `libm` crate the gamma pair builds on — f64
/// `libm::erf` / `libm::erfc`, f32 `libm::erff` / `libm::erfcf`, so a binary32
/// lane is the f32 libm value, not the binary64 one rounded afterwards (this
/// file's convention). Both are defined for every real argument; `erfc` stays
/// accurate deep into the tail (erfc(27) is a subnormal or 0, library-defined).
pub(crate) trait ErfFn: Elem {
    fn erf(self) -> Self;
    fn erfc(self) -> Self;
}
impl ErfFn for f64 {
    #[inline(always)]
    fn erf(self) -> f64 {
        libm::erf(self)
    }
    #[inline(always)]
    fn erfc(self) -> f64 {
        libm::erfc(self)
    }
}
impl ErfFn for f32 {
    #[inline(always)]
    fn erf(self) -> f32 {
        libm::erff(self)
    }
    #[inline(always)]
    fn erfc(self) -> f32 {
        libm::erfcf(self)
    }
}
#[inline(always)]
pub(crate) fn erf<F: Elem + ErfFn>(x: F) -> F {
    x.erf()
}
#[inline(always)]
pub(crate) fn erfc<F: Elem + ErfFn>(x: F) -> F {
    x.erfc()
}
/// Logical negation: 1 for a zero operand, else 0.
#[inline(always)]
pub(crate) fn not<F: Elem>(x: F) -> F {
    F::flag(x == F::zero())
}

/// Expand `$apply!(kernel)` with the kernel of the [`BinCode`] `$op` at
/// element type `$ty`, as an `f64`-carrier closure. The one list of binary
/// kernels: the function-pointer tables and the tape executors' inlined
/// loops all expand it.
///
/// [`BinCode`]: super::eval::BinCode
macro_rules! with_bin_kernel {
    ($ty:ty, $op:expr, $apply:ident) => {{
        use $crate::simulate_array::scalar_ops as k;
        match $op {
            BinCode::Add => $apply!(|x: f64, y: f64| k::w(k::add::<$ty>(k::n(x), k::n(y)))),
            BinCode::Sub => $apply!(|x: f64, y: f64| k::w(k::sub::<$ty>(k::n(x), k::n(y)))),
            BinCode::Mul => $apply!(|x: f64, y: f64| k::w(k::mul::<$ty>(k::n(x), k::n(y)))),
            BinCode::Div => $apply!(|x: f64, y: f64| k::w(k::div::<$ty>(k::n(x), k::n(y)))),
            BinCode::Pow => $apply!(|x: f64, y: f64| k::w(k::pow::<$ty>(k::n(x), k::n(y)))),
            BinCode::Atan2 => $apply!(|x: f64, y: f64| k::w(k::atan2::<$ty>(k::n(x), k::n(y)))),
            BinCode::Min => $apply!(|x: f64, y: f64| k::w(k::min::<$ty>(k::n(x), k::n(y)))),
            BinCode::Max => $apply!(|x: f64, y: f64| k::w(k::max::<$ty>(k::n(x), k::n(y)))),
            BinCode::Eq => $apply!(|x: f64, y: f64| k::w(k::eq::<$ty>(k::n(x), k::n(y)))),
            BinCode::Ne => $apply!(|x: f64, y: f64| k::w(k::ne::<$ty>(k::n(x), k::n(y)))),
            BinCode::Lt => $apply!(|x: f64, y: f64| k::w(k::lt::<$ty>(k::n(x), k::n(y)))),
            BinCode::Le => $apply!(|x: f64, y: f64| k::w(k::le::<$ty>(k::n(x), k::n(y)))),
            BinCode::Gt => $apply!(|x: f64, y: f64| k::w(k::gt::<$ty>(k::n(x), k::n(y)))),
            BinCode::Ge => $apply!(|x: f64, y: f64| k::w(k::ge::<$ty>(k::n(x), k::n(y)))),
            BinCode::And => $apply!(|x: f64, y: f64| k::w(k::and::<$ty>(k::n(x), k::n(y)))),
            BinCode::Or => $apply!(|x: f64, y: f64| k::w(k::or::<$ty>(k::n(x), k::n(y)))),
            BinCode::Unknown => $apply!(|_: f64, _: f64| f64::NAN),
        }
    }};
}
pub(crate) use with_bin_kernel;

/// The unary counterpart of [`with_bin_kernel`], over [`UnCode`].
///
/// [`UnCode`]: super::eval::UnCode
macro_rules! with_un_kernel {
    ($ty:ty, $op:expr, $apply:ident) => {{
        use $crate::simulate_array::scalar_ops as k;
        match $op {
            UnCode::Exp => $apply!(|x: f64| k::w(k::exp::<$ty>(k::n(x)))),
            UnCode::Ln => $apply!(|x: f64| k::w(k::ln::<$ty>(k::n(x)))),
            UnCode::Log10 => $apply!(|x: f64| k::w(k::log10::<$ty>(k::n(x)))),
            UnCode::Sqrt => $apply!(|x: f64| k::w(k::sqrt::<$ty>(k::n(x)))),
            UnCode::Abs => $apply!(|x: f64| k::w(k::abs::<$ty>(k::n(x)))),
            UnCode::Sign => $apply!(|x: f64| k::w(k::sign::<$ty>(k::n(x)))),
            UnCode::Floor => $apply!(|x: f64| k::w(k::floor::<$ty>(k::n(x)))),
            UnCode::Ceil => $apply!(|x: f64| k::w(k::ceil::<$ty>(k::n(x)))),
            UnCode::Sin => $apply!(|x: f64| k::w(k::sin::<$ty>(k::n(x)))),
            UnCode::Cos => $apply!(|x: f64| k::w(k::cos::<$ty>(k::n(x)))),
            UnCode::Tan => $apply!(|x: f64| k::w(k::tan::<$ty>(k::n(x)))),
            UnCode::Asin => $apply!(|x: f64| k::w(k::asin::<$ty>(k::n(x)))),
            UnCode::Acos => $apply!(|x: f64| k::w(k::acos::<$ty>(k::n(x)))),
            UnCode::Atan => $apply!(|x: f64| k::w(k::atan::<$ty>(k::n(x)))),
            UnCode::Sinh => $apply!(|x: f64| k::w(k::sinh::<$ty>(k::n(x)))),
            UnCode::Cosh => $apply!(|x: f64| k::w(k::cosh::<$ty>(k::n(x)))),
            UnCode::Tanh => $apply!(|x: f64| k::w(k::tanh::<$ty>(k::n(x)))),
            UnCode::Asinh => $apply!(|x: f64| k::w(k::asinh::<$ty>(k::n(x)))),
            UnCode::Acosh => $apply!(|x: f64| k::w(k::acosh::<$ty>(k::n(x)))),
            UnCode::Atanh => $apply!(|x: f64| k::w(k::atanh::<$ty>(k::n(x)))),
            UnCode::Gamma => $apply!(|x: f64| k::w(k::gamma::<$ty>(k::n(x)))),
            UnCode::LogGamma => $apply!(|x: f64| k::w(k::loggamma::<$ty>(k::n(x)))),
            UnCode::Erf => $apply!(|x: f64| k::w(k::erf::<$ty>(k::n(x)))),
            UnCode::Erfc => $apply!(|x: f64| k::w(k::erfc::<$ty>(k::n(x)))),
            UnCode::Not => $apply!(|x: f64| k::w(k::not::<$ty>(k::n(x)))),
            UnCode::RoundF32 => $apply!(|x: f64| f64::from(x as f32)),
            UnCode::Unknown => $apply!(|_: f64| f64::NAN),
        }
    }};
}
pub(crate) use with_un_kernel;

#[cfg(test)]
mod pow_tests {
    use super::*;

    /// Bases spread over every binade, both signs, the subnormals, the
    /// signed zeros and the infinities, as bit patterns.
    fn bases64() -> Vec<f64> {
        let mut v = vec![
            0.0,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
        ];
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..200_000 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let x = f64::from_bits(s);
            if !x.is_nan() {
                v.push(x);
            }
            // A subnormal of the same mantissa.
            v.push(f64::from_bits(s & 0x800f_ffff_ffff_ffff));
        }
        v
    }

    /// The exponents that skip `pow` give `pow`'s own bits, in both widths.
    #[test]
    fn exponents_zero_and_one_match_pow() {
        for x in bases64() {
            for y in [0.0, -0.0, 1.0] {
                assert_eq!(pow(x, y).to_bits(), x.powf(y).to_bits(), "{x:e} ^ {y}");
                let xf = x as f32;
                let yf = y as f32;
                assert_eq!(
                    pow(xf, yf).to_bits(),
                    xf.powf(yf).to_bits(),
                    "{xf:e} ^ {yf}"
                );
            }
        }
        // A NaN base takes `pow` itself.
        let nan = f64::from_bits(0x7ff4_0000_0000_0001);
        assert_eq!(pow(nan, 0.0).to_bits(), nan.powf(0.0).to_bits());
        assert_eq!(pow(nan, 1.0).to_bits(), nan.powf(1.0).to_bits());
    }

    #[test]
    fn sign_keeps_a_zero_and_nan() {
        assert_eq!(sign(-0.0_f64).to_bits(), (-0.0_f64).to_bits());
        assert_eq!(sign(0.0_f64).to_bits(), 0.0_f64.to_bits());
        assert!(sign(f64::NAN).is_nan());
        assert_eq!(sign(-2.5_f64), -1.0);
        assert_eq!(sign(f64::INFINITY), 1.0);
        assert_eq!(sign(-0.0_f32).to_bits(), (-0.0_f32).to_bits());
        assert!(sign(f32::NAN).is_nan());
    }
}
