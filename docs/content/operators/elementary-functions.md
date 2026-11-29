---
title: "Elementary functions"
description: "The 27 scalar mathematical functions."
---

All of these are elementwise: applied to an array operand they act per element.

## Exponential and logarithmic

| Op | Arity | Result |
|---|---|---|
| `exp` | 1 | e raised to the argument |
| `log` | 1 | natural logarithm |
| `log10` | 1 | base-10 logarithm |
| `sqrt` | 1 | square root |

**LaTeX**
```latex
\exp(0)
```
**JSON**
```json
{ "op": "exp", "args": [0] }
```
→ `1.0`.

**LaTeX**
```latex
\sqrt{9}
```
**JSON**
```json
{ "op": "sqrt", "args": [9] }
```
→ `3.0`.

`log` is the natural logarithm — here a log-pressure vertical coordinate:

**LaTeX**
```latex
\ln(\frac{\mathit{p0}}{p})
```
**JSON**
```json
{ "op": "log", "args": [{ "op": "/", "args": ["p0", "p"] }] }
```

`log10` is base 10 — here pH from hydrogen-ion activity:

**LaTeX**
```latex
-\log_{10}(H_{\mathrm{plus}})
```
**JSON**
```json
{ "op": "-", "args": [{ "op": "log10", "args": ["H_plus"] }] }
```

The classic Arrhenius rate:

**LaTeX**
```latex
A \exp(\frac{-\mathit{Ea}}{R T})
```
**JSON**
```json
{
  "op": "*",
  "args": [
    "A",
    { "op": "exp",
      "args": [{ "op": "/", "args": [{ "op": "-", "args": ["Ea"] },
                                     { "op": "*", "args": ["R", "T"] }] }] }
  ]
}
```

**Dimensions.** `exp`, `log`, `log10` require a dimensionless argument and
return a dimensionless result. `sqrt` halves its argument's dimension.

## Trigonometric

| Op | Arity | Result |
|---|---|---|
| `sin`, `cos`, `tan` | 1 | circular functions; argument is an angle |
| `asin`, `acos` | 1 | inverse circular; result is an angle |
| `atan` | 1 or 2 | one argument: arctangent. Two: same as `atan2` |
| `atan2` | 2 | `atan2(y, x)` — the quadrant-aware arctangent, `args[0]` is `y` |

The cosine of the solar zenith angle, the canonical use of the circular family:

**LaTeX**
```latex
\sin(\mathit{lat}) \sin(\mathit{dec}) + \cos(\mathit{lat}) \cos(\mathit{dec}) \cos(\mathit{hour})
```
**JSON**
```json
{
  "op": "+",
  "args": [
    { "op": "*", "args": [{ "op": "sin", "args": ["lat"] },
                          { "op": "sin", "args": ["dec"] }] },
    { "op": "*", "args": [{ "op": "cos", "args": ["lat"] },
                          { "op": "cos", "args": ["dec"] },
                          { "op": "cos", "args": ["hour"] }] }
  ]
}
```

**LaTeX**
```latex
\tan(\mathit{slope})
```
**JSON**
```json
{ "op": "tan", "args": ["slope"] }
```

The inverses go the other way — an angle out of a dimensionless ratio:

**LaTeX**
```latex
\arccos(\mathit{cos\_sza})
```
**JSON**
```json
{ "op": "acos", "args": ["cos_sza"] }
```

**LaTeX**
```latex
\arcsin(\frac{z}{r})
```
**JSON**
```json
{ "op": "asin", "args": [{ "op": "/", "args": ["z", "r"] }] }
```

**LaTeX**
```latex
\arctan(\mathit{dz\_dx})
```
**JSON**
```json
{ "op": "atan", "args": ["dz_dx"] }
```

`atan2` is the quadrant-aware form, and takes `y` first:

**LaTeX**
```latex
\operatorname{atan2}(y, x)
```
**JSON**
```json
{ "op": "atan2", "args": ["y", "x"] }
```
With `y=1, x=1` → `0.7853981633974483` (π/4).

Note the argument order — `y` then `x`, the usual `atan2(y, x)` convention
rather than coordinate order.

**Dimensions.** `sin`/`cos`/`tan` require an angle and return a dimensionless
value; `asin`/`acos`/`atan`/`atan2` take dimensionless arguments and return an
angle.

## Hyperbolic

`sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh` — all unary, all classed as
transcendental, so all require a dimensionless argument and return a
dimensionless result.

**LaTeX**
```latex
\tanh(z)
```
**JSON**
```json
{ "op": "tanh", "args": ["z"] }
```

**LaTeX**
```latex
\frac{\sinh(z)}{\cosh(z)}
```
**JSON**
```json
{
  "op": "/",
  "args": [{ "op": "sinh", "args": ["z"] }, { "op": "cosh", "args": ["z"] }]
}
```

`asinh` is defined for all reals, which makes it a useful signed log-like
transform for a quantity that changes sign:

**LaTeX**
```latex
\operatorname{asinh}(\frac{x}{\mathit{x0}})
```
**JSON**
```json
{ "op": "asinh", "args": [{ "op": "/", "args": ["x", "x0"] }] }
```

**LaTeX**
```latex
\operatorname{acosh}(g)
```
**JSON**
```json
{ "op": "acosh", "args": ["g"] }
```

**LaTeX**
```latex
\operatorname{atanh}(r)
```
**JSON**
```json
{ "op": "atanh", "args": ["r"] }
```

Their real-valued domains follow the usual conventions: `acosh` requires `x ≥ 1`
and `atanh` requires `|x| < 1`. Behaviour outside the domain is **binding-defined**
— most propagate their native `NaN`, some raise — and is not fixed by the
specification. The same is true of `asin`/`acos` outside `[-1, 1]`.

## Gamma

`gamma` is Γ(x), the gamma function, and `loggamma` is ln|Γ(x)|. Both are
unary, classed as transcendental, so both require a dimensionless argument and
return a dimensionless result.

**LaTeX**
```latex
\operatorname{gamma}(\mathit{relvar})
```
**JSON**
```json
{ "op": "gamma", "args": ["relvar"] }
```

The ratio of two gammas — the CAM MG2 microphysics gamma-ratio term — is
written with `loggamma`, which stays finite where Γ overflows:

**LaTeX**
```latex
\exp(\operatorname{loggamma}(\mathit{relvar} + a) - \operatorname{loggamma}(\mathit{relvar}))
```
**JSON**
```json
{
  "op": "exp",
  "args": [
    { "op": "-",
      "args": [
        { "op": "loggamma", "args": [{ "op": "+", "args": ["relvar", "a"] }] },
        { "op": "loggamma", "args": ["relvar"] }
      ] }
  ]
}
```

Both are defined for `x > 0`. `loggamma`'s absolute value extends it to every
real `x` that is not a pole; at a non-positive integer (`0`, `-1`, `-2`, …)
both functions have a pole and the result is **binding-defined** (most bindings
propagate their native `±Inf` or `NaN`, some raise), like the out-of-domain
behavior of `acosh`/`atanh`. At other `x < 0` the library value is used where
the binding's library provides one — Γ(x) is finite and sign-alternating there
— but a binding whose library refuses negative arguments may return `NaN`.

## Error functions

`erf` is the error function, erf(x) = (2/√π)∫₀ˣ e^(−t²) dt, and `erfc` is the
complementary error function, erfc(x) = 1 − erf(x). Both are unary, classed as
transcendental, so both require a dimensionless argument and return a
dimensionless result.

**LaTeX**
```latex
\operatorname{erf}(\mathit{relvar})
```
**JSON**
```json
{ "op": "erf", "args": ["relvar"] }
```

Both are defined for **every real argument** — unlike `gamma` there are no
poles and no binding-defined behavior at x ≤ 0; erf(−x) = −erf(x) and
erfc(−x) = 2 − erfc(x). `erfc` is the numerically safe spelling of the tail:
the identity `erf(x) = 1 − erfc(x)` loses the tail to rounding once
erfc(x) < 1e−16 (erfc(6) ≈ 2.2e−17), while `erfc` itself stays accurate until
it underflows (erfc(27) ≈ 5e−318).

## Rounding and sign

| Op | Arity | Result |
|---|---|---|
| `floor` | 1 | largest integer ≤ argument |
| `ceil` | 1 | smallest integer ≥ argument |
| `abs` | 1 | absolute value |
| `sign` | 1 | `-1.0`, `0.0`, or `1.0` |

**LaTeX**
```latex
\lfloor x\rfloor
```
**JSON**
```json
{ "op": "floor", "args": ["x"] }
```
With `x=2.7` → `2.0`.

**LaTeX**
```latex
\lceil x\rceil
```
**JSON**
```json
{ "op": "ceil", "args": ["x"] }
```
With `x=2.7` → `3.0`.

**LaTeX**
```latex
\left|x\right|
```
**JSON**
```json
{ "op": "abs", "args": ["x"] }
```
With `x=-3` → `3.0`.

**LaTeX**
```latex
\operatorname{sign}(x)
```
**JSON**
```json
{ "op": "sign", "args": ["x"] }
```
With `x=-4` → `-1.0`.

These four propagate their argument's dimension (and for `sign`, the result is
conventionally treated as dimensionless).

`floor` is also how a continuous coordinate is quantized into an integer bin key
— see [geometry](../geometry/), where it builds a bin column. Join keys must
compare by exact equality, so the float must be reduced to an integer first.

## Extrema

| Op | Arity | Result |
|---|---|---|
| `min` | 2 or more | smallest argument |
| `max` | 2 or more | largest argument |

Both are **n-ary with arity ≥ 2**; a binding must reject a one-argument `min` or
`max`.

**LaTeX**
```latex
\min(a, b, c)
```
**JSON**
```json
{ "op": "min", "args": ["a", "b", "c"] }
```
With `a=3, b=1, c=2` → `1.0`.

**LaTeX**
```latex
\max(a, b)
```
**JSON**
```json
{ "op": "max", "args": ["a", "b"] }
```
With `a=3, b=1` → `3.0`.

`min` of a `max` is the AST-level spelling of clamp / clip / limiter. Write it
this way rather than as a template or new operator that
re-implements it:

**LaTeX**
```latex
\min(\max(x, \mathit{lo}), \mathit{hi})
```
**JSON**
```json
{ "op": "min",
  "args": [{ "op": "max", "args": ["x", "lo"] }, "hi"] }
```

**Dimensions.** Operands must share a dimension, which propagates to the result.
