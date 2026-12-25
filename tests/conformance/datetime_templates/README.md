# Calendar templates (`datetime_templates`)

`lib/calendar.esm` is a template-library file (esm-spec §9.7.1) carrying the
pure-AST calendar decomposition (the nine fields the 1.x `datetime.*` closed
functions returned) as match-less
expression templates of one parameter `t`, UTC seconds: `year`, `month`, `day`,
`hour`, `minute`, `second`, `day_of_year`, `julian_day` and `is_leap_year`. Each
splits `t` exactly into the day number `d = floor(floor(t) / 86400)` and the
whole second of the day `s = floor(t) − 86400·d`, runs Howard Hinnant's
`civil_from_days` with every integer division written `floor(a / b)`, and
returns NaN outside the domain `|t| < 2^52` s (and for a NaN or infinite `t`).
`julian_day` is the formula esm-spec 1.x §9.2 pinned. This tier checks, in every binding with an
inline-test runner and under every compiler, that the expanded template
reproduces the pinned `binary64` reference values of `tests/closed_functions`.

## The fixtures

All but one of the documents live beside the scenarios they apply, and the
manifest references them:

| Fixture | Document | Scenarios |
|---|---|---|
| `<fn>_template`, one per function | `tests/closed_functions/datetime/<fn>/template.esm` | 15 (17 for `julian_day`): the epoch, Feb 29 2000, the last second of Feb 28 2100, Mar 1 2400, Dec 31 2024, one second before the epoch, noon of Jan 1 1900, one subnormal below the epoch, `86399.9999999`, one ulp before a leap day, the first instant after one, half a second before year 0, the first instant of year −4713, one ulp before year −100000, one ulp after the start of year 10000; `julian_day` adds Julian Date 0 and a quarter-day fraction in year −100000 |
| `exact_calendar` | `fixtures/exact_calendar.esm` | every whole hour of 100 days, and the first instant of 100 eras of 400 years |

Each scenario is one algebraic unknown `r_<scenario>` defined by an
`apply_expression_template` call on a parameter `t_<scenario>` (units `s`) whose
default is the scenario's instant. The model's `tolerance` is `{abs: 0, rel: 0}`,
so each assertion passes only on the exact value of `expected.json`. The golden
is the Julia interpreter's.

`exact_calendar` puts the templates where every quotient they take the `floor` of
is exact. A compiler that divides by multiplying with a rounded reciprocal is
right almost everywhere and a whole day out there, because
`146097 * fl(1/146097)` is just below 1. The document builds each instant from
the fields it then asks for and asserts the number of wrong answers, which is 0.

## What is not here

- The scenarios outside the domain `|t| < 2^52` s: the two int32-year success
  scenarios (`|t|` about `6.8e16`, where the 1.x `fn` form answered) and the
  `closed_function_overflow` error scenarios (out-of-range years, NaN, ±Inf).
  The template returns NaN for all of them, which JSON cannot write. The
  per-binding harnesses that ran them, plus the domain edges `±(2^52 − 1)`,
  `±(2^52 − 0.5)` and `±2^52`, through the expanded template compared it with
  the `fn` form and were deleted with it at esm 2.0.0; Go still checks the
  expansion of every scenario.
- `julian_day`'s scenario `jd_plus_0_7_frac`: its `expected` is the correctly
  rounded Julian Date, one ulp from the pinned formula, which the template
  gives (the fixture's tolerance admits either).

## Named exclusions

No fixture is excluded. One assertion is, under Python's `jax` compiler alone:
`r_frac_epoch_below_ulp`, the instant one subnormal number below the epoch, in
every template it changes (all but `julian_day` and `is_leap_year`). A CPU under
XLA reads a subnormal number as zero (esm-spec §4.2 "Accuracy"), so the instant
is the epoch there. The list is each fixture's `jax_assertion_exclusions`, and an
entry that passes fails the run until it is removed.

Go and TypeScript are scope-excluded: neither has an inline-test runner.
Go checks the expansion of every scenario (`pkg/esm/library_templates_test.go`).
