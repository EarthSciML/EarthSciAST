# Add `gamma`, `loggamma`, `erf` and `erfc` to the evaluable core

## Summary

`gamma` (Γ(x)), `loggamma` (ln|Γ(x)|), `erf` (the error function) and `erfc`
(its complement) join the evaluable core's elementary functions (esm-spec
§4.2, §4.3, §4.8.3). These are the two op pairs the CAM MG2 and EqESM CLUBB
microphysics lanes need: MG2 computes its gamma-ratio term as
`exp(loggamma(x + a) − loggamma(x))`, which neither overflows nor underflows
where the direct quotient `Γ(x+a)/Γ(x)` would, and CLUBB was hand-building
Cody CALERF polynomial trees in JSON for its error functions — this PR makes
`erf`/`erfc` first-class ops so that tree disappears.

Every layer of the format is touched: the spec, the JSON schema, the formal
Lean model (which now **builds**, see below), the five bindings' evaluators,
printers and unit rules, and the shared conformance corpus.

## Why these are CORE ops, not templates (spec §1.1)

esm-spec §1.1 pins the authoring surface to the closed §4 op set: new
mathematics must be expressible as a finite tree of existing ops, and a new
primitive is normally a **template** over core ops, not a new op. `gamma`,
`loggamma`, `erf` and `erfc` are the deliberate exceptions, for two reasons:

1. **No finite closed form.** Γ(x) = ∫₀^∞ t^(x−1)e^(−t) dt and
   erf(x) = (2/√π)∫₀ˣ e^(−t²) dt have no finite expression in terms of the
   core ops. Every spelling in the existing core is an infinite series
   (Stirling, the Taylor series of the integrand, the continued fractions of
   the tail) — i.e. a `faq` reduction over a series that must be truncated
   somewhere. A template would have to hard-code a truncation, and the
   truncation error would be a property of the document, invisible to the
   checker, and different in every binding that copied the template.
2. **Library-grade accuracy is required.** The conformance pins for the
   algebraic class run at rtol 1e-13 (and the per-binding tests at 1e-15):
   the only way to hit that band uniformly — across x = 1e-3 near the gamma
   pole, x = 200 where Γ itself overflows, erfc(10) = 2.09e−45 in the tail
   that `1 − erf` loses to rounding — is each binding's own standard library
   (SpecialFunctions / scipy / libm / math / @stdlib), whose implementations
   are correctly-rounded to the last ulp by construction. A hand-rolled
   template would need a polynomial of Cody-CALERF quality written and
   maintained five times, in the open tier, with no conformance coverage.

So these four join the core for the same reason `exp` and `log` did: the
format's contract is that a core op is evaluated by the binding's library at
library accuracy, and that contract is what the conformance fixtures pin.

## Spec semantics

- `gamma(x)` is Γ(x); `loggamma(x)` is ln|Γ(x)| — the log-of-absolute-value
  spelling, which is what every binding's library `lgamma`/`gammaln` computes
  and what makes the MG2 ratio identity work.
- `erf(x)` is (2/√π)∫₀ˣ e^(−t²) dt; `erfc(x)` = 1 − erf(x). Both are defined
  for **every real argument** — no poles, no binding-defined x ≤ 0 behavior
  (unlike gamma): erf(−x) = −erf(x), erfc(−x) = 2 − erfc(x), and erfc is the
  numerically safe spelling of the tail (the identity `erf(x) = 1 − erfc(x)`
  loses the tail to rounding beyond erfc(6) ≈ 2.2e−17).
- All four are unary, elementwise, **strict transcendentals** (§4.8.3): a
  dimensioned argument is a provable unit inconsistency, like `log(kg)`. The
  §4.8.3 row now lists **thirteen** ops, with the rationale for each pair —
  Γ's integral is built from powers and exponentials of its argument, and so
  is the Gaussian integrand, so `gamma(L [m])` and `erf(L [m])` are as
  meaningless as `exp(L [m])`.
- **Poles at non-positive integers are binding-defined** for the gamma pair:
  the spec requires only that the result is not a finite number (bindings
  return ±Inf/NaN, or raise — Julia's `SpecialFunctions.gamma` raises a
  `DomainError` at the negative-integer poles). **Negative non-integers take
  the library value**: Γ is finite and sign-alternating there, `loggamma(x) =
  ln|Γ(x)|` is finite — with one documented exception: Julia's
  `SpecialFunctions.loggamma` raises a `DomainError` where Γ(x) < 0 (its own
  docs say so), which the spec explicitly permits ("may return NaN **or
  raise**"). A conforming document SHOULD keep gamma arguments positive.
- Printing is the **call form** (`\operatorname{gamma}(x)` /
  `op("gamma")(x)`, and likewise erf/erfc), matching the `asinh`/`acosh`/
  `atanh` precedent, which guarantees round-trip everywhere.

## Library mappings per binding

| Binding | gamma | loggamma | erf | erfc |
|---|---|---|---|---|
| Julia | `SpecialFunctions.gamma` | `SpecialFunctions.loggamma` | `SpecialFunctions.erf` | `SpecialFunctions.erfc` |
| Rust | `libm::tgamma` / `tgammaf` | `libm::lgamma` / `lgammaf` | `libm::erf` / `erff` | `libm::erfc` / `erfcf` |
| Python | `scipy.special.gamma` (arrays) / `math.gamma` (scalars) | `scipy.special.gammaln` (arrays) / `math.lgamma` (scalars) | `scipy.special.erf` (arrays AND scalars — `math.erf` needs Python ≥ 3.12, above this binding's floor) | `scipy.special.erfc` |
| Go | `math.Gamma` | `math.Lgamma` (first return, log\|Γ\|) | `math.Erf` | `math.Erfc` |
| TS | `@stdlib/math-base-special-gamma` | `@stdlib/math-base-special-gammaln` | `@stdlib/math-base-special-erf` (^0.2.6 — no 0.3.x line exists) | `@stdlib/math-base-special-erfc` (^0.2.5) |

Rust note: std has no gamma or error functions at all, so the kernels
dispatch to `libm` (the pure-Rust musl port the crate's other elementwise
transcendentals already build on through num-traits); f32 lanes use the
`f`-suffixed entry points per this file's convention.

TS note: JavaScript has no gamma or error functions; the zero-dependency
`@stdlib/math-base-special-*` packages are the choice.
`analysis/differentiation.ts` gains the analytic rules
d/dx Γ(u) = Γ(u)·ψ(u)·u′ and d/dx ln|Γ(u)| = ψ(u)·u′, building an open-tier
`digamma` node (no registry row, like `grad`/`div`); erf/erfc need no such
node — d/dx erf(u) = (2/√π)·e^(−u²)·u′ and d/dx erfc(u) = −(2/√π)·e^(−u²)·u′
are closed forms in the evaluable core. Rust Jacobians are
finite-difference, so no digamma is needed there.

## Compiled backends

The XLA/CHLO lowerings refuse all four ops with a named error rather than
emit a wrong program: XLA has no gamma or error-function opcode. The natural
decomposition `exp(lgamma(x))` silently drops the sign of Γ on negative
non-integers (CHLO's `lgamma` is log|Γ|), and the primitive decomposition of
erf is a hand-written polynomial approximation — Cody CALERF, the very tree
EqESM's CLUBB lane stops hand-building by using these ops. Julia's Reactant
emitter lowers `loggamma` directly to `chlo.lgamma` (identical semantics,
including on negative non-integers), refuses a traced `gamma`, and refuses
traced `erf`/`erfc`; host-static subtrees still const-fold exactly (the
scalar ladder → SpecialFunctions). The Rust XLA emitter refuses all four,
per its "hard error, never a fallback" ruling.

## Formal / Lean

The Lean toolchain IS available in this environment (`elan` + `lake`, Lean
4.35.0, matching `formal/lean-toolchain`), and the formal package now
**builds**:

- `lake build` completes all 6702 jobs, including the `esm-lean` oracle
  (`formal/.lake/build/bin/esm-lean`).
- `Notation.lean` (coreOps rows + `coreOpNames`) and `Math/Print.lean`
  (`callOps` + `coreOps`) carry all four ops.
- The document-format fixtures (`tests/conformance/document_format/
  operators.json`) are **regenerated from the oracle**, not hand-edited — the
  gamma step's hand-edit is replaced by the oracle's output at the merged
  esm 2.4.0, extended with the erf/erfc call-form case.
- Two proofs that enumerate `callOps` — `callOps_core` (`OpenOp.lean`) and
  `refuse_removed_call` (`Variants.lean`) — were extended from 7 to 11
  disjuncts; without that the package did not build (the original gamma work
  could not see this because it had no toolchain). Fixed in
  `fix(formal): callOps_core and refuse_removed_call cover the new call-form ops`.

## Tests

- **Conformance fixtures** `gamma_loggamma.esm` and `erf_erfc.esm`
  (scalar_operator_semantics tier, goldens minted from the Julia
  interpreter): Γ(0.5) = √π, Γ(5) = 24, Γ(1e-3) ≈ 1000 − γ, Γ(10.3),
  loggamma(200) = ln(199!), the MG2 ratio identity vs the direct quotient at
  x = 1e-3, a = 2.5; erf(0.5), erf(1), erf(2), erf(1e-3), erfc(0.5),
  erfc(10) ≈ 2.088e−45 (the tail that `1 − erf` loses), erfc(−1),
  erf(−0.5), and the complement identity erf + erfc = 1 — all at the
  category's algebraic band (rtol 1e-13). Positive arguments only for the
  gamma pair (the x ≤ 0 pins live per binding); the erf pair pins negative
  arguments in the SHARED fixture, since both are defined everywhere.
- **Invalid fixtures** `units_gamma_dimensioned.esm` and
  `units_erf_dimensioned.esm`: a dimensional argument is a
  `unit_inconsistency` in every binding.
- **Per-binding tests** (Julia `gamma_loggamma_test.jl` + `erf_erfc_test.jl`,
  Go `gamma_loggamma_test.go` + `erf_erfc_test.go`, TS
  `gamma-loggamma.test.ts` + `erf-erfc.test.ts`, Python
  `test_gamma_loggamma.py` + `test_erf_erfc.py`): reference values, the
  ratio/complement identities, non-finite poles (gamma pair), negative
  non-integers (gamma pair), negative arguments (erf pair — ordinary, no
  binding-defined behavior), large-argument limits, dimensioned-argument
  refusal, and (TS) the derivative rules.
- **Document-format fixture**: the `call_tier` case prints all four ops in
  the call form, regenerated from the Lean oracle.
- **Rebase**: the branch was rebased onto current `origin/main` (≈398
  commits of drift). Conflicts in `esm-spec.md`, `esm-schema.json` and its
  embedded copies, `formal/inventory/spec-01-sections-1-5.json`, the TS
  generated files, `lower-expression-templates.ts` and `operators.json` were
  resolved by hand where the change is prose and by the repo's own
  generators where the file is generated (`scripts/sync-schema.sh`,
  `npm run generate-types` / `generate-validator` /
  `generate-embedded-schema`, `scripts/gen-document-format-fixtures.py`).
  The inventory file keeps the repo's 2-space indentation; the real change
  is one line. `package-lock.json` was regenerated with the repo's npm
  (11.12.1, per the CI `NODE_VERSION: lts/*` and the `engines` floor of
  node ≥ 22): the diff is only the new @stdlib dependencies.

## Notes for the reviewer

- The spec count rows in §4.8.3 were updated ("eleven" → "thirteen" strict
  transcendentals, in the table and the two prose places that cite the count).
- `loggamma(200)` and `erfc(10)` differ between libraries in the last ulp;
  the conformance band absorbs this by design.
- Julia's DomainError on negative-sign intervals is a deliberate
  library-faithful divergence, documented in the spec.
- The `spec.1.1.ast-first-closed-op-set` inventory clause is marked
  `out_of_scope` ("a new primitive is a template over core ops, not a new
  op"). This PR is the reasoned exception; the rationale is in the section
  above and the §4.2 / §4.8.3 spec text.
