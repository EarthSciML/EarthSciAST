# Spec questions

Ambiguities, contradictions and unstatable clauses found while modelling the
spec. Each entry has an anchor `Q-n`, the inventory clauses it concerns, how it
was found, what is wrong, and, once made, the ruling and the change that
carries it. Entries Q-2 onward were generated from the `concern` fields of
`inventory/*.json` (2026-10-26); each one still needs triage: some will be
misreadings by the inventory pass, which is recorded as the ruling. Triage
happens when each phase starts; purely editorial defects (numbering,
wording, a default only one reading permits) are fixed without a ruling
and recorded here, and substantive ones go to the maintainer.

When the section of a clause names a Lean definition, that definition is the
specification (`README.md`, "Changing the specification"). A question about it asks
whether the definition is what is wanted, and a ruling is carried out by changing
the definition, its proofs and the shared fixtures. An older entry may quote a
sentence the spec no longer has; the clause keeps it in `replaced_quote`.

Ordered by the plan phase that needs the ruling first. A phase cannot close
with a pending question among its own clauses.

## Q-1 CONFORMANCE_SPEC.md section numbering
- Clauses: `conf.5.52.doubly-defined-refused`, `conf.5.52.control-must-run`
- Phase: 0
- Found by: inventory (citation audit: section 5.45 resolves to two headings)
- Problem: Two sections are numbered 5.45 ("A Doubly-Defined Unknown Is Refused" and "Inline-Test Conformance Tiers"), and 5.44.6 appears after 5.46. In §7.1, 7.1.3 precedes 7.1.2, the 7.1.x headings mix `###` and `####`, the tail of the §7.1 error-code table is detached from its header and falls under 7.1.2, and the §7.1.3 rule rows run a–f, i, j, k, h with no g. Code and docs cite "§5.45" for the inline-test tiers.
- Ruling: Renumber and repair (2026-10-26): DONE in the phase-0 spec PR: the doubly-defined-unknown section is now §5.52 at the end of §5 (5.50 and 5.51 were taken); §5.44.6 is back under §5.44 and §5 reads in order; §7.1.0–7.1.3 are all `####` and in order; the detached E_* rows are back in the §7.1 table; the §7.1.3 rules are relettered a–j (old h→g, i→h, j→i, k→j, with the cross-reference in old k updated). The audit's blocked_by markers were removed when the citations resolved.

## Q-2 CONFORMANCE_SPEC.md §5.26: enum values unique
- Clauses: `conf.5.26.enum-values-unique`
- Phase: 1
- Found by: inventory
- Problem: 'MAY NOT' is not an RFC 2119 keyword and can be read as 'is permitted not to'; and no diagnostic code is named for the duplicate-value rejection (5.26.5 records three bindings accepting duplicates silently).
- Ruling: MUST NOT; new code enum_duplicate_value (2026-10-26). Phase-1 PR with binding support and fixture.

## Q-3 esm-spec.md §9.2: datetime exact integer
- Clauses: `spec.9.2.datetime-exact-integer`
- Phase: 1
- Found by: inventory
- Problem: t_utc is a binary64 that need not be an integer, so time-of-day is not an integer and 'exact integer arithmetic' does not say how second/minute treat fractions; floor(t/86400) computed as a rounded binary64 division can be off by one for t just below a multiple of 86400, making the floor-divmod pair inconsistent; and julian_day involves a divide and an add (two roundings), so the '<= 1 ulp' guarantee does not follow.
- Ruling: Floor toward −∞ (2026-10-26): hour/minute/second come from floor(time-of-day). The float floor(t/86400) and the julian_day ≤1-ulp claim are to be proven in phase 1 (the inventory concern was partly a misreading). Python (datetime.fromtimestamp rounds to µs) is a phase-1 binding finding.

## Q-4 esm-spec.md §9.2: interp axis no nan
- Clauses: `spec.9.2.interp-axis-no-nan`
- Phase: 1
- Found by: inventory
- Problem: A NaN axis entry also violates strict monotonicity, so both interp_nan_in_axis and interp_non_monotonic_axis apply and no precedence between the two codes is given.
- Ruling: interp_nan_in_axis takes precedence over interp_non_monotonic_axis; table_axis_nan over table_axis_non_monotonic (2026-10-26). Phase-1 PR.

## Q-5 esm-spec.md §9.2: interp const finite shape
- Clauses: `spec.9.2.interp-const-finite-shape`
- Phase: 1
- Found by: inventory
- Problem: 'Arrays of finite floats' includes table, contradicting the bullet two lines below that says 'Table arrays MAY contain NaN'.
- Ruling: Clarify only (2026-10-26): axes must be finite; inline tables MAY hold NaN. Phase-0 spec PR.

## Q-6 esm-spec.md §9.2: interp fma tolerance
- Clauses: `spec.9.2.interp-fma-tolerance`
- Phase: 1
- Found by: inventory
- Problem: The bound is defined by whatever tolerance a fixture file carries, so it is not a spec-level property; and rel 4e-16 cannot hold in general: fusing t_i + w*(d) removes one rounding of w*d, which relative to a result near zero by cancellation is unbounded.
- Ruling: Allow FMA with an absolute bound in ulps of max(|tᵢ|,|tᵢ₊₁|) (2026-10-26); the constant is proven in phase 1 before it enters the spec; the rel 4e-16 relaxation is removed.
- Done (phase 1): `interp.linear` 2·ulp(max(|tᵢ|,|tᵢ₊₁|)), attained (`P-interp-fma-two-ulp-attained`); `interp.bilinear` 17/2·ulp(max |corner|), proven but not known tight (`P-interp-bilinear-fma-bound`; least constant open, `P-interp-bilinear-fma-least-constant`, ≥ 4 by search). Both in §9.2's tolerance paragraph; the rel 4e-16 relaxation is gone from §9.2 and §9.5.6.

## Q-7 esm-spec.md §9.2: searchsorted xs monotone
- Clauses: `spec.9.2.searchsorted-xs-monotone`
- Phase: 1
- Found by: inventory
- Problem: 'Strictly non-decreasing' is self-contradictory (strictly increasing vs non-decreasing); the next bullet allows duplicates so non-decreasing is meant. NaN entries in xs are 'forbidden' with no diagnostic code, and a NaN makes every comparison-based monotonicity check pass or fail depending on how it is written.
- Ruling: New code searchsorted_nan, checked before searchsorted_non_monotonic; wording becomes non-decreasing (2026-10-26). Wording in the phase-0 spec PR; the code in the phase-1 PR.

## Q-8 esm-spec.md §9.3: enum values unique
- Clauses: `spec.9.3.enum-values-unique`
- Phase: 1
- Found by: inventory
- Problem: No diagnostic code is given for a duplicate value, and 'MAY NOT' in the same sentence is not an RFC 2119 keyword and can be read as a permission not to.
- Ruling: Same ruling as Q-2.

## Q-9 esm-spec.md §9.5.1: data finite
- Clauses: `spec.9.5.1.data-finite`
- Phase: 1
- Found by: inventory
- Problem: Only NaN has a diagnostic code; an infinite leaf violates 'finite' with no code (though JSON cannot spell one), and this is stricter than the §9.2 inline form, which allows NaN in tables, so a table with NaN cannot be lifted even though the lifting is said not to change semantics.
- Ruling: function_tables stays deliberately stricter than inline tables, and the spec says so: a NaN-bearing inline table cannot be lifted (2026-10-26). Phase-0 spec PR.

## Q-10 esm-spec.md §9.5.1: outputs leading dim
- Clauses: `spec.9.5.1.outputs-leading-dim`
- Phase: 1
- Found by: inventory
- Problem: The §9.5.3 lowering always slices data[i], but for a table without outputs data has no leading output dimension, so data[0] would be the first table entry rather than the whole table; the lowering for single-output tables is not stated.
- Ruling: Single-output tables lower with the whole data; the data[i] slice applies only with outputs (2026-10-26). Phase-1 PR.

## Q-11 esm-spec.md §9.5.2: lookup args empty
- Clauses: `spec.9.5.2.lookup-args-empty`
- Phase: 1
- Found by: inventory
- Problem: No diagnostic code is listed in §9.5.5 for non-empty args, and it is not said whether an absent args is equivalent to [].
- Ruling: Absent args means []; non-empty args is rejected with new code table_lookup_args_nonempty (2026-10-26). Phase-1 PR.

## Q-12 esm-spec.md §9.5.2: lookup output name
- Clauses: `spec.9.5.2.lookup-output-name`
- Phase: 1
- Found by: inventory
- Problem: It is not said what happens when output is omitted on a table that declares outputs (default 0, or an error).
- Ruling: Omitted output means 0 whether or not outputs is declared (2026-10-26). Phase-1 PR.

## Q-13 esm-spec.md §9.5: table lookup bit equivalent
- Clauses: `spec.9.5.table-lookup-bit-equivalent`
- Phase: 1
- Found by: inventory
- Problem: §9.5.3 qualifies this as 'modulo the same FMA caveats', so 'bit-equivalent' is not unconditional; and the 'nearest' lowering index(data, searchsorted(x, axis)) is neither nearest (searchsorted returns the first knot >= x) nor clamped (it returns N+1 above the last knot, an out-of-range index), contradicting out_of_bounds: "clamp".
- Ruling: True nearest knot, ties to the lower knot, out_of_bounds respected (2026-10-26). Phase-1 PR with binding lowering changes and fixtures.

## Q-14 CONFORMANCE_SPEC.md §5.5.1: float key normalized
- Clauses: `conf.5.5.1.float-key-normalized`
- Phase: 2
- Found by: inventory
- Problem: It says normalization happens 'via the canonicalize float formatting' before comparison but not whether the comparison is then numeric or on the formatted string; a lexicographic comparison of formatted numbers is not numeric order ("10" < "9"), so the total order on float keys is unspecified.
- Ruling: Editorial, deferred (2026-12-16): rule 1's "normalized via `canonicalize` formatting" escape hatch is stale. Its only remaining user is the §5.5.8 computed join key, which compares by binary64 `==` and is never ordered observably, so the numeric-versus-string question has no observable consequence. DONE in the join-key rulings PR: §5.5.1 rule 1 now says a computed key compares by exact binary64 `==` and a declared non-integral key is refused, pointing to §5.5.8.

## Q-15 CONFORMANCE_SPEC.md §5.5.1: join oplus assoc comm
- Clauses: `conf.5.5.1.join-oplus-assoc-comm`
- Phase: 2
- Found by: inventory
- Problem: The parenthetical claims every registry ⊕ (sum, product, ...) is associative and commutative 'so input and parallel order cannot change the result'; IEEE-754 floating-point + and × are not associative, which is why the next sentence has to require a fixed sequential order — the claim is false for floats as stated.
- Ruling: Editorial (2026-12-16): rule 5 now says `⊕` is associative and commutative over exact values, so over integers and booleans order cannot change the result; floating-point `+` and `×` are not associative, hence the sequential canonical-order requirement that follows. DONE in this PR.

## Q-16 CONFORMANCE_SPEC.md §5.5.3.1: literal type by value
- Clauses: `conf.5.5.3.1.literal-type-by-value`
- Phase: 2
- Found by: inventory
- Problem: Narrowing integral floats to integer literals is called value-preserving only on the strength of '/' being true division; nothing says + - * ^ on integer literals are evaluated without Int64 overflow, so an author's 1e18 * 1e18 (narrowed to integers) could overflow where the float form would not.
- Ruling: Settled by current text (2026-12-16): CONFORMANCE §5.18 ("Because the expression language has no integer type …") and esm-spec §11.3.1 ("Every arithmetic, comparison and logical operator rounds … Literals … round where they enter the evaluation"), both since 8f0d4b3c3. Integer literals enter evaluation as working-precision floats, so literal arithmetic such as `1e18 * 1e18` cannot overflow Int64.

## Q-17 CONFORMANCE_SPEC.md §5.6: identities not in file
- Clauses: `conf.5.6.identities-not-in-file`
- Phase: 2
- Found by: inventory
- Problem: Does not say whether a document that does write an identity is invalid (rejected) or the field is ignored, so the verdict on such a document is unspecified.
- Ruling: Settled by the schema (2026-12-16): `$defs/ExpressionNode` is closed (`additionalProperties: false`) and has no identity field, so a document that writes an identity is schema-invalid (`schema_validation_failed`); there is no "ignore" reading.

## Q-114 CONFORMANCE_SPEC.md §5.6.1: max_product carrier and domain policy
- Clauses: `conf.5.6.identities-not-in-file`, `conf.5.6.3.empty-reduction-registry-identity`
- Phase: 2
- Found by: exact registry model (`Esm/Semiring/Laws.lean`).
- Problem: The stated domain ℝ≥0 excludes −∞, the required empty reduction. Adjoining −∞ and making it absorb the abstract semiring product gives a closed algebra. The author writes multiplication as an ordinary numeric Expression (§4.8.3), where in binary64 multiplying an empty result of −∞ by zero gives NaN. The table also does not specify a validation or runtime verdict for a negative term. Ordinary multiplication over signed reals fails distributivity over max: with factors −1, 0 and 1, the two sides are −1 and 0.
- Ruling: The exact carrier is the nonnegative reals with an abstract absorbing bottom. At runtime the semiring selects max with an empty result of −∞, and negative values are permitted. An authored product uses the ordinary numeric multiplication rules, including NaN for binary64 zero times an infinite value. The exact distributive law applies only on the exact carrier.

## Q-18 CONFORMANCE_SPEC.md §7.1: unresolved order not unbound
- Clauses: `conf.7.1.unresolved-order-not-unbound`
- Phase: 2
- Found by: inventory
- Problem: This row belongs to the §7.1 error-code table but sits after the §7.1.2 prose as an orphaned table fragment with no header, so its nearest heading is 7.1.2; it is also unclear what 'claim the stronger one' permits instead (a generic error, or E_TREEWALK_UNRESOLVED_ORDER for every case).
- Ruling: Editorial (2026-12-16): the placement half was already fixed (the row is inside the §7.1 table). The rule now reads: a binding whose evaluator cannot tell whether the missing name is declared MUST NOT report `E_TREEWALK_UNBOUND_NAME` for it; reporting `E_TREEWALK_UNRESOLVED_ORDER`, or another runtime error that names the variable, is conforming. No binding's output changes (only Rust emits either code, and it distinguishes the cases). DONE in this PR.

## Q-21 esm-spec.md §2.2.6: external unresolved message
- Clauses: `spec.2.2.6.external-unresolved-message`
- Phase: 2
- Found by: inventory
- Problem: This pins diagnostic prose, while §4.9.6 says the prose is 'as everywhere else, not pinned across bindings'; and 'nothing escaped' makes the message ambiguous when the authored string itself contains a double quote or newline.
- Ruling: Misreading by the inventory pass (2026-12-16): esm-spec §2.2.6 states what the message must contain, not pinned prose; CONFORMANCE §5.47 checks only that the message contains `/solver/external` and the authored string. §4.9.6's "not pinned across bindings" is a local remark about `observed_cycle` prose. "Nothing escaped" has one reading: the raw authored bytes between plain double quotes.

## Q-22 esm-spec.md §4.1.1: printer parenthesize same level right
- Clauses: `spec.4.1.1.printer-parenthesize-same-level-right`
- Phase: 2
- Found by: inventory
- Problem: 'every level groups to the LEFT' contradicts the precedence table, where level 7 `^` is right-associative and level 6 `not` is prefix; for `^` the rule as written parenthesizes the wrong side (a right `^` operand needs none, a left one does).
- Ruling: moot. The §4.1.1 text surface (`to_ascii` / `parse_expression`) was retired; an expression is written as text only as document math, whose round trip the Lean model proves (`Esm.Document.Math.*`).

## Q-23 esm-spec.md §4.1.1: text surface single reading
- Clauses: `spec.4.1.1.text-surface-single-reading`
- Phase: 2
- Found by: inventory
- Problem: 'parse_expression is the inverse of to_ascii' cannot hold for all trees: §4.1.1 itself says a parser flattens `a + (b + c)` into one n-ary `+` (so a nested `+` tree does not round-trip), and a `-` before a numeric literal is read as part of the literal (so a unary-minus node on a literal does not round-trip); the class of trees on which it is an inverse is not stated.
- Ruling: moot. The §4.1.1 text surface (`to_ascii` / `parse_expression`) was retired; an expression is written as text only as document math, whose round trip the Lean model proves (`Esm.Document.Math.*`).

## Q-115 Discretization RFC §5.4.4: products with different zero literals
- Clauses: `docs/content/rfcs/discretization.md` §5.4.4
- Phase: 2
- Found by: Lean expression canonicalizer
- Problem: Zero annihilation preserves the type and sign of the zero. A product such as `{"op":"*","args":[0,-0.0]}` has two zero operands with different type and sign. The rule does not choose which representation to emit.
- Ruling: Preserve the first literal zero in left-to-right order after recursively canonicalizing and flattening the operands, matching the bindings. When the zeros have different kinds or signs their permutation can change the canonical bytes.

## Q-119 CONFORMANCE_SPEC.md §5.5.8, §5.7.7, §5.18.1: how far two bindings' elementary functions may differ
- Clauses: `spec.4.2.elementary-one-ulp`, `spec.4.2.elementary-admissible-result`, `spec.4.2.pow-ten-ulps`, `conf.5.18.1.binary32-one-ulp`, `conf.5.18.1.binary32-pow-ten-ulps`
- Phase: 2
- Found by: seeded differential testing of `exp`, `log`, `log10`, `^`, `sin`, `cos`, `tan` and `atan2` (`scripts/difftest/`)
- Problem: The spec says a result of these functions "may differ in the last ulp from one binding to another" (§5.5.8, §5.7.7) and, for binary32, that a platform libm "can legitimately differ from another's by one ulp" (§5.18.1). It states no per-function accuracy for binary64: not whether each binding must be faithful (within one ulp of the real value) or correctly rounded, nor whether "one ulp" bounds the difference between two bindings or each binding's distance from the real value (which allows two ulps between bindings). `^` with an integral exponent, `tan` near a pole and `sin` at a large argument are where libraries differ most. The Lean model gives no number either: at `Bin64` each function is the real function rounded once (an idealisation), and the executable `Float` instance calls the platform libm (`Elem` in `Esm/Expr/Core.lean`). The differential driver needs a bound to compare against, and the cross-binding tolerance in §5.7.7 is the §5.9 `rtol`/`atol`, which is far looser than a last-ulp statement.
- Ruling: Ruled 2026-12-17: faithful rounding (reworded 2026-12-18 to "within one ulp of the correctly rounded result"; see the third ruling). Each binding's binary64 result of an elementary function other than `sqrt`, `abs`, `sign`, `floor`, `ceil`, `min` and `max`, and of `^`, is the exact result when representable and otherwise one of its two binary64 neighbours, so two bindings' results are equal or one ulp apart; `sqrt` and the arithmetic operators are correctly rounded. DONE: esm-spec §4.2 "Accuracy", with CONFORMANCE §5.5.8, §5.7.7 and §5.18.1 citing it; `LIBM_STEPS` in `scripts/difftest/scalar.py` is that bound. The sweeps of 2026-12-17 (Python, Julia, Rust against glibc through Lean) saw only one-step differences (for example Julia's `tan(1e22)`).
- Second ruling, 2026-12-18 (`^`): two fast paths for `^` are not faithful, so `^` gets its own bound: within 10 ulps of the correctly rounded result, and two implementations may differ by the sum of their bounds; the Rust XLA lane is unchanged. Measured worst distances from the correctly rounded value, in binary64 steps: Julia 1.13.3 `^` 2 (only at `x^-2`, 0.4% of 400,000 bases; 1 at every other exponent tried, integer, half, quarter and irrational); the Rust XLA lane's constant-exponent spelling (`tape/xla_pow.rs`, replayed in binary64 Python, not run on XLA) 8 at `x^-4.75`, 7 at `x^-4.25`/`x^-4.5`/`x^-3.75`, at most 5 for positive exponents; glibc `pow` (Python `**`, NumPy, Rust native, Lean's evaluator) and TypeScript `Math.pow` 1. Bases spanned every normal binade plus `1 ± 1e-6` and `1 ± 1e-12`. Go's `math.Pow` is far outside the bound and is exempt for now (Q-123). DONE: esm-spec §4.2 "Accuracy" and CONFORMANCE §5.5.8, §5.7.7, §5.18.1; the differential driver allows `POW_STEPS` (12) between participants for `^`, which covers the measured paths rather than the spec's 20; `tests/differential/scalar/pow_negative_two_julia.esm` replays the Julia `x^-2` case from seed 4242.
- Third ruling, 2026-12-18 (wording): "faithfully rounded" is dropped. Each function other than `sqrt`, `abs`, `sign`, `floor`, `ceil`, `min`, `max` and `^` MUST be within one ulp of the correctly rounded result, so two bindings may differ by two ulps (the sum of their bounds, as for `^`); `sqrt` stays correctly rounded. The two are not the same: glibc's `log10`, which Lean's evaluator calls, is within one ulp of the correctly rounded value but at two inputs seen returns a value that is not one of the two doubles around the real result, while TypeScript's is. DONE: esm-spec §4.2 "Accuracy" and CONFORMANCE §5.5.8, §5.7.7 and §5.18.1 (binary32); clauses renamed `spec.4.2.elementary-one-ulp`, `spec.4.2.elementary-admissible-result` and `conf.5.18.1.binary32-one-ulp`. The differential driver keeps its one-step bound between participants, which every difference measured so far meets; the spec allows two.

## Q-120 esm-spec.md §4.2: poles, overflow and arguments outside the domain of `exp`, `log`, `log10`, `^`, `sqrt` and the circular functions
- Clauses: `spec.4.2.ieee-special-values`
- Phase: 2
- Found by: seeded differential testing (`scripts/difftest/`)
- Problem: §4.2 makes out-of-domain behaviour binding-defined for `asin`, `acos`, `atan`, the inverse hyperbolic functions and the poles of `gamma`/`loggamma`, but says nothing for the functions the evaluators share. The bindings disagree. Lean's evaluator and Rust follow IEEE 754 and C: `0^-1` is `+∞`, `(-0)^-1` is `-∞`, `10^400` is `+∞`, `log(0)` is `-∞`, `log(-1)`, `sqrt(-1)` and `sin(∞)` are NaN, and `(-∞)^0.5` is `+∞`. Python's native compiler raises for `0^y` with negative `y` ("0.0 cannot be raised to a negative power"), for an overflowing `^` ("Numerical result out of range") and for a negative base with a fractional exponent (complex result). Julia raises `DomainError` for `log`, `log10` and `sqrt` of a negative number, for `sin`, `cos` and `tan` of an infinity and for a negative base with a fractional exponent. The Lean model is not consistent with itself: at `Num` and `Bin64`, `realPow` makes `0^y` with negative `y` and every negative base with a non-integral exponent NaN, so `(-∞)^0.5` is NaN there but `+∞` in the executable `Float` evaluator. The sign of a zero result is unstated too: IEEE 754 and C give `(-0)^y = -0` for an odd integer `y > 0`, and Lean, Python and Rust return `-0` for `(-0)^2147483647`, but Julia's `^` returns `+0` (it does return `-0` for `(-0)^3`).
- Provisional (until the ruling): the differential driver does not compare a document in which Lean's value of any of these functions is NaN or infinite when a participant returns an error for it; returned values are still compared. It counts such documents as "declined" in the sweep summary. It also accepts a zero of either sign from these functions (not from `sqrt`, which is correctly rounded).
- Ruling: Ruled 2026-12-18: IEEE 754 / C99 Annex F values everywhere, and no error. The Julia binding, where the checks around Base's throwing functions cost some speed, also gets a per-build switch back to Base's functions (`esm_problem(…; ieee_math = false)`, documented as not conformant). Measured on the GEOS-Chem fullchem right-hand side under `:native` against `ieee_math = false`: within run-to-run noise (+1.8% per call with fixed parameters, -0.5% when the temperature changes every call and all 819 rate constants are recomputed), after `^` was made to inline Base's `^` for a positive base (a first version, which left it an out-of-line call, cost +7%). DONE: esm-spec §4.2 "Poles, overflow and the domain"; Julia calls its own IEEE forms of `log`, `log10`, `sqrt`, `sin`, `cos`, `tan` and `^` (`src/tree_walk/ieee_math.jl`) in every tree-walk lane; Python's scalar `^` falls back to C's `pow` where `**` raises or goes complex, NumPy's array `x^0.5` is corrected at `-0` and `-∞`, and a complex value reaching a cast is NaN; Go and TypeScript lost their `/`, `log`, `log10` and `sqrt` errors, and TypeScript's `^` gives 1 for `1^y` and `(-1)^±∞`; Lean's exact `pow` gives 1 for `x^0` and `1^y` at a NaN operand. The differential driver compares these documents (no more "declined") and requires the sign of a zero result to match. The inverse functions and the poles of `gamma`/`loggamma` stay binding-defined.

## Q-121 esm-spec.md §4.2: `sign` of negative zero and of NaN
- Clauses: `spec.4.2.sign-zero-and-nan`
- Phase: 2
- Found by: seeded differential testing (`scripts/difftest/`)
- Problem: §4.8.3 says `sign` is `-1`, `0` or `+1`, and §4.2 says nothing more. For `sign(-0)` Lean and Julia return `-0.0`, while Python (NumPy `sign`) and Rust return `+0.0`. For `sign(NaN)` Lean, Julia and Python return NaN and Rust returns `+0.0` (`simulate_array/scalar_ops.rs` falls through both comparisons). §4.2's "NaN propagates" sentence sits in the `min`/`max` paragraph, so whether it binds `sign` is unclear.
- Ruling: Ruled 2026-12-17: `sign(±0)` is the same zero and `sign(NaN)` is NaN. DONE: esm-spec §4.2 "`sign`"; Python, Rust, Go and TypeScript fixed; the scalar generator draws `sign`, and `tests/differential/scalar/sign_zero_and_nan.esm` replays the three cases.

## Q-123 CONFORMANCE_SPEC.md §5.5.8: Go's `math.Pow`, its circular functions and the accuracy bounds
- Clauses: `spec.4.2.pow-ten-ulps`, `spec.4.2.elementary-one-ulp`
- Phase: 2
- Found by: measuring each binding's `^` against the correctly rounded value for Q-119
- Problem: The Go binding evaluates `^` with the standard library's `math.Pow`, which is up to 128 binary64 steps from the correctly rounded value for a non-integer exponent at a very large or very small base (for example `1.0111556606704098e177 ^ 1.5`, `5.72e-244 ^ 0.25`) and 7 steps at `x^-10`, far outside the 10-ulp bound of esm-spec §4.2. The differential test does not run Go's `^` yet. Once the Go participant received the other elementary functions (2026-12-18), its circular functions were found to be unfaithful as well: `math.Sin`, `math.Cos` and `math.Tan` reduce the argument with too little precision, so they are 7 steps off at `sin(π)` (1.2246467991473515e-16 against the correctly rounded 1.2246467991473532e-16), 2 at `tan(1e22)` (the replay `tests/differential/scalar/tan_large_argument.esm` fails for Go), up to thousands of steps for arguments above about 1e5, and up to 25 at tiny `tan` arguments. Its `exp`, `log`, `log10` and `atan2` were unfaithful too (amd64's assembly `log` ignores a subnormal's significand, `exp(709.78)` overflowed, `log10` rounded twice, `atan2(-3e-218, -2e140)` was `+π`); those are fixed in the binding (`pkg/earthsci-ast-go/pkg/esm/libm.go`).
- Provisional: Go is exempt from the `^` bound (CONFORMANCE §5.5.8), and the differential driver does not send documents containing `^` to a participant named `go`.
- Ruled 2026-12-18 (still provisional on the main question): the exemption is extended to `sin`, `cos` and `tan`. DONE: CONFORMANCE §5.5.8 "Exemption: Go's `^`, `sin`, `cos` and `tan`"; the driver does not send a document using `^`, `sin`, `cos` or `tan` to a participant named `go`, in sweeps and replays alike (`EXEMPT` in `scripts/difftest/scalar.py`), so `tests/differential/scalar/tan_large_argument.esm` passes with Go held out of it.
- Options: port musl's `pow` (MIT licensed), and musl's or fdlibm's `sin`/`cos`/`tan` with their argument reduction, into the Go binding, or keep the exemption and widen it to the circular functions. The speed cost of a port is unmeasured.
- Ruling: Ruled 2026-12-19: Go keeps its exemption for `^`, `sin`, `cos` and `tan`, with no port, because the Go binding is a parsing and validation binding and is not meant to run models at this point. DONE: the CONFORMANCE §5.5.8 exemption paragraph now gives that reason instead of "until Q-123 is settled", and `scripts/difftest/README.md` no longer calls the question open; the driver's `EXEMPT` list is unchanged.

## Q-24 esm-spec.md §4.2: structural d unary
- Clauses: `spec.4.2.structural-d-unary`
- Phase: 2
- Found by: inventory
- Problem: The expected diagnostic is binding-dependent (a schema maxItems error, or operator_arity in a binding that also checks arity), so the clause does not fix one verdict code to pin.
- Ruling: Settled by current text (2026-12-16): CONFORMANCE §7.1.2, "A schema-invalid file never reaches structural validation", fixes the order, and `tests/invalid/derivative_time_multi_operand.esm` pins the schema `maxItems` error at `…/lhs/args` with `structural_errors: []`. The `operator_arity` clause only matters for an AST built in memory that never passed the schema.

## Q-25 esm-spec.md §4.8.2: percent symbol token
- Clauses: `spec.4.8.2.percent-symbol-token`
- Phase: 2
- Found by: inventory
- Problem: 'A symbol is a maximal run of characters that is a table key' does not say whether a run is delimited by character class (so `s1` is one unresolvable token) or is the longest table-key prefix (so `s1` lexes as `s` followed by the legal atom `1`, i.e. `s*1`, which the grammar's optional-operator juxtaposition accepts); the two readings disagree on strings like `kg1` and `s1`.
- Ruling: Character-class runs (2026-10-26, reading A): a run of letters/digits is one symbol, so `s1`, `kgm`, `cm3` are unresolvable; bindings that split by longest table-key prefix are fixed.

## Q-26 esm-spec.md §4.8.3: agreement dimension and scale
- Clauses: `spec.4.8.3.agreement-dimension-and-scale`
- Phase: 2
- Found by: inventory
- Problem: The same paragraph refers to 'the ten strict transcendentals', but the §4.8.3 table says the strict set is 'EXACTLY ... nine ops, and no others'.
- Ruling: The nine operators listed in the table define the closed set. Both prose references now use the same count.

## Q-27 esm-spec.md §4.8.3: sum operands share unit
- Clauses: `spec.4.8.3.sum-operands-share-unit`
- Phase: 2
- Found by: inventory
- Problem: The row is headed '`+` `-` (n-ary)' and the constant-expression rule treats `-` over two or more operands as a left fold, but the §4.2 arithmetic table gives `-` arity 'unary or binary'; whether a three-operand `-` is legal is stated both ways.
- Ruling: Ruled 2026-12-16: `-` is n-ary, a left fold in written order, like `+`. The §4.2 arithmetic table and the resolution row change, the "Order of an n-ary `+` and `*`" paragraph extends to `-`, Rust, Julia, Go and the Lean model add the fold, Rust's divergent-arity test inverts, and the two existing 3-operand fixtures stay valid. DONE in the n-ary `-` change: esm-spec §4.2 table, order paragraph and resolution row; RFC discretization §5.4.7 keeps a `-` of three or more operands as one node; all five bindings and the Lean evaluator fold it; fixtures `nary_fold_order.esm` (three `-` cases) and `tests/conformance/canonical/n_ary_minus.json`.

## Q-28 esm-spec.md §4.9.5: evaluator fail closed
- Clauses: `spec.4.9.5.evaluator-fail-closed`, `conf.5.23.unbound-name-is-fault`
- Phase: 2
- Found by: inventory
- Problem: (`spec.4.9.5.evaluator-fail-closed`) The supporting claim that 'IEEE-754 max and min return the non-NaN operand' is not true in general: IEEE 754-2019 `maximum`/`minimum` propagate NaN (only `maximumNumber`/`minimumNumber`, and 2008's maxNum, return the number), and of the binding languages Julia `max`, JS `Math.max`, Go `math.Max` and NumPy `maximum` propagate NaN while Rust `f64::max` and C `fmax` do not. / (`conf.5.23.unbound-name-is-fault`) The supporting sentence that follows ('IEEE-754 `max` and `min` return the non-NaN operand') is not true of IEEE 754 as a whole: 754-2008 maxNum/minNum do, but 754-2019 maximum/minimum propagate NaN, and e.g. Julia's max(NaN, 0.0) returns NaN; the clause stands without it, but the stated fact is a property of particular functions, not of IEEE-754.
- Ruling: Propagate (2026-10-26): if any operand is NaN the result is NaN, also for the max/min ⊕ of faq; the false sentence is rewritten. Phase 0 corrected the spec. Scalar extrema and filtered scalar FAQ are covered by the [NaN extrema fixture](../tests/conformance/scalar_operator_semantics/fixtures/nan_extrema.esm) for issue #568. The equality-scatter tier covers shaped extrema.

## Q-29 esm-spec.md §6.6.3: nonfinite actual fails
- Clauses: `spec.6.6.3.nonfinite-actual-fails`
- Phase: 2
- Found by: inventory
- Problem: The motivating claims are false as stated: not every IEEE-754 comparison with NaN is false (!= is true), and with rel = 0 the right side rel * inf is NaN, so the unguarded bound does not 'PASS for every expected value' (and max(abs, NaN) differs by language: Julia max propagates NaN, C fmax drops it).
- Ruling: Editorial (2026-12-16): the pass predicate was already unambiguous. The rationale now says the infinite case passes the bare bound "with `rel > 0`" (with `rel = 0`, `rel · ∞` is NaN and the outcome depends on a language's `max`), and that every *ordered* comparison with a NaN operand is false (not every comparison: `!=` is true). DONE in this PR.

## Q-30 esm-spec.md §6.6.4: null tolerance is absent
- Clauses: `spec.6.6.4.null-tolerance-is-absent`
- Phase: 2
- Found by: inventory
- Problem: The same sentence says null 'is not conforming input', so a model must choose between rejecting it and treating it as absent; the clause permits both, so the verdict on a null tolerance is not determined.
- Ruling: Editorial (2026-12-16): §6.6.4 now says a document carrying `null` fails schema validation (`abs`/`rel` are `type: number`), and confines "treat as absent" to a tolerance object built in memory, not loaded from a document. DONE in this PR.

## Q-31 CONFORMANCE_SPEC.md §5.28.4: shape mismatch rejected
- Clauses: `conf.5.28.4.shape-mismatch-rejected`
- Phase: 3
- Found by: inventory
- Problem: The heading calls this a load-time error, but the text describes per-binding runners and language-specific build/run error types, and no diagnostic code is named although 'the CLASSIFICATION is the cross-binding contract'; when it is raised and with which code is unspecified.
- Ruling: Ruled 2026-12-16 (one ruling with Q-45 and Q-46): one code (for example `inline_array_shape_mismatch`) at the value's pointer. `validate()` rejects the mismatch when every axis extent of the declared shape is known at load; the build rejects it with the same code otherwise. All five bindings; `tests/invalid` fixtures for default, override and initial condition, each with a wrong extent, a wrong rank and a ragged array. The §5.28.4 heading and text follow. DONE in the shape/coords/clash/node-id rulings change: `inline_array_shape_mismatch` at the value's pointer; validate() in all five bindings when every axis has a load-time extent, the Julia/Python/Rust builds with the same code otherwise; §5.28.4 heading and text rewritten; `tests/invalid/inline_array_shape_mismatch_{default,override,initial_condition}.esm` and the build-time `derived_axis_default_mismatch` refusal in `tests/conformance/pde_inline_array_overrides/`.

## Q-32 CONFORMANCE_SPEC.md §5.30: dimension name clash fault
- Clauses: `conf.5.30.dimension-name-clash-fault`
- Phase: 5 (moved from 3 by the phase-3 audit, 2026-12-17)
- Found by: inventory
- Problem: The clash scope is defined by what each binding's build happens to carry ('Which names a build carries in each half is an implementation matter'; Rust has no const_arrays), so whether a given document is rejected can differ between bindings; the clause cannot be stated as a function of the document alone.
- Ruling: Ruled 2026-12-16: the CONFORMANCE §5.30 list of build-time array kinds is normative: parameters with their spellings, plus all four listed kinds of build-time array. "Implementation matter" narrows to where a binding keeps them. Bindings are extended to check every kind, with a fixture per kind. DONE in the shape/coords/clash/node-id rulings change: CONFORMANCE §5.30 states the list as normative and names where each binding keeps each kind; Julia gained state-free array observeds and live forcing buffers, Rust gained inline const arrays, shaped parameters with inline data and data-fed shaped parameters, Python already covered all four; one refusal fixture per kind (`clash_*.esm`) in `tests/conformance/pde_inline_reference_dimension_names/`.

## Q-33 CONFORMANCE_SPEC.md §5.5.7: computed cell position rejected
- Clauses: `conf.5.5.7.computed-cell-position-rejected`
- Phase: 3
- Found by: inventory
- Problem: Unlike the neighbouring rejections, no diagnostic code is assigned, so the cross-binding verdict can be pinned only as 'some error', not by code.
- Ruling: Editorial, deferred (2026-12-16): Julia, Python and Rust all raise a hard error with the same "COMPUTED cell position" message; only a code is missing. DONE in the join-key rulings PR: `pushdown_computed_cell_position` in §7.1 and §5.5.7, emitted by Julia, Python and Rust, pinned by `tests/conformance/pushdown/fixtures/pushdown_computed_cell_position.esm`.

## Q-34 CONFORMANCE_SPEC.md §5.5.7: pushdown identity idempotent pure
- Clauses: `conf.5.5.7.pushdown-identity-idempotent-pure`
- Phase: 3
- Found by: inventory
- Problem: 'Byte-identical' is undefined for an in-memory document transform unless a serialization is fixed, and the section header says the pushdown corpus is 'compared as parsed JSON'; it is unclear whether the requirement is byte equality of some canonical emission or structural (parsed-JSON) equality.
- Ruling: Editorial (2026-12-16): `desugar_pushdown` maps a parsed document to a parsed document, and the corpus is compared as parsed JSON. §5.5.7 now says the rewrite returns an unrecognised document unchanged (equal as parsed JSON, so its canonical emission is byte-identical). DONE in this PR.

## Q-35 CONFORMANCE_SPEC.md §5.5.8: computed key exact equality
- Clauses: `conf.5.5.8.computed-key-exact-equality`
- Phase: 3
- Found by: inventory
- Problem: Contradicts §5.5.1 rule 1 (floats forbidden in keys; NaN rejected; -0.0 normalized), and justifies itself by claiming the values are 'the same in every binding', which is false for computed values that pass through elementary functions (§5.9.2 and §5.18.1 both say libm results differ in the last ulp across bindings).
- Ruling: Ruled 2026-12-16: keep exact binary64 `==` for computed keys, and state the limit: a key computed through a function that is not correctly rounded is outside the cross-binding guarantee. §5.5.1 rule 1 is fixed together with Q-14. Confirm that Python admits computed non-integral keys. DONE in the join-key rulings PR: §5.5.8 states the limit of agreement; Python now admits computed non-integral keys (it refused them), pinned by `tests/conformance/join_keys/`.

## Q-36 CONFORMANCE_SPEC.md §5.5.8: float data not key
- Clauses: `conf.5.5.8.float-data-not-key`
- Phase: 3
- Found by: inventory
- Problem: The text then says declining the gate while the lowered predicate computes float equality is also conforming and that 'a document that can tell them apart is outside the contract', so the MUST NOT constrains no observable result and cannot be stated as a property.
- Ruling: Ruled 2026-12-16: a declared non-integral data key is REJECTED with a named code in §7.1 (for example `float_join_key`); Rust changes from declining the gate to refusing; one shared fixture. DONE in the join-key rulings PR: `float_join_key` in §7.1, raised by Julia, Python, Rust and Lean; Rust refuses instead of declining the gate; shared fixtures in `tests/conformance/join_keys/`.

## Q-37 CONFORMANCE_SPEC.md §5.5.8: on fallback same answer
- Clauses: `conf.5.5.8.on-fallback-same-answer`
- Phase: 3
- Found by: inventory
- Problem: The match set is ordered 'by the canonical key first … then by left position', and the first driving shape drives 'from the sorted candidate PAIRS'; if pairs are walked in key order rather than position order, a floating-point ⊕ accumulates in a different order from the full product, so bit-identity holds only if the driver re-sorts by position, which the text implies but does not state.
- Ruling: Misreading by the inventory pass (2026-12-16): CONFORMANCE §5.5.8 already says "the emitted leaf set is exactly the set the equality test would have admitted, in the same relative order, so the ⊕-reduction is bit-identical to the undriven full product" (since 9491ea8f8, before the inventory), and the match-set paragraph says a position-ascending driver derives its order from it.

## Q-38 CONFORMANCE_SPEC.md §5.5.8: three candidates rejected
- Clauses: `conf.5.5.8.three-candidates-rejected`
- Phase: 3
- Found by: inventory
- Problem: Stated unconditionally, but a few lines later `syms` is 'REQUIRED for the |C| >= 3 case' and overrides the default, so the rejection must apply only when no `syms` is present; the table under 'two refusals' says so, this bullet does not.
- Ruling: Editorial (2026-12-16): the bullet now reads "`|C| >= 3` and the clause carries no `syms` — a binding MUST reject the document (`join_side_ambiguous`), naming the candidates", which is what the next paragraph and the code table already said. DONE in this PR.

## Q-116 CONFORMANCE_SPEC.md §5.5.8 — direct equality keys on ragged and derived ranges
- Phase 3. The inventory entry is `conf.5.5.8.key-column-polymorphic`.
- §5.5.8 lists loop symbols and their index sets as key names and assigns key values for categorical and interval sets. May a direct key name a ragged or derived range too? If it may, which value does it compare? Ordinary ragged ranges bind positions within each parent row. A `distinct` producer instead binds the actual members (esm-spec §4.3.1). A position can repeat across parent rows, so a ragged match set also needs a rule for identifying the parent tuple. Derived ranges have dense positions and can expose their sorted keys in a `member_factor` array (CONFORMANCE_SPEC §5.5.6).
- The separate data-column spelling names a declared rank-one build-time array. Its stored values give the keys once the array and its axis are materialized. For a ragged set, the padded `values` factor has parent axes plus a slot axis, so that factor itself lacks the rank-one shape required by §5.5.8.
- Static probes distinguish the possible readings. Summing matched IDs against the derived keys `[1, 2, 4, 9]` gives 16 using members and 10 using positions. For ragged lengths `[2, 1, 0]` and member rows `[[4, 2], [3, 0], [0, 0]]`, summing `member * matching_id` over each parent gives `[20, 9, 0]` using members and `[8, 3, 0]` using positions. Native Julia, Python and Rust and the Lean adapter declined both the loop symbol and the index-set name for each kind. Julia reports `E_TREEWALK_JOIN_KEY_KIND`. All four returned the member-based values using the explicit filters `index(src_cell_of_ppl, d) == j` and `index(values, i, k) == j`. The shared ragged scatter tier also tests an equality filter over a gathered member. [Ragged scatter fixture](../tests/conformance/faq_equality_scatter/fixtures/ragged_contracted_parent.esm)
- With `on: [["src_cell_of_ppl", "j"]]` over the produced axis, native Python and Rust returned 16. Julia again reported `E_TREEWALK_JOIN_KEY_KIND`, and Lean refused the derived axis. All four returned 16 when the key column was a computed observed on a separate interval of length four, with each row reading `index(src_cell_of_ppl, r)`. The derived source is the [overlap distinct fixture](../tests/conformance/static_array_semantics/fixtures/overlap_distinct_point_rect.esm).
- Ruling: Ruled 2026-12-19: both direct spellings are refused. A `join.on` key that names a range over a ragged or derived index set directly — the range's loop symbol, or the index set's name — is refused with one shared code, `join_key_kind`, with or without `syms`. The index-set kinds are declared in the document, so `validate()` reports it at load at the containing equation field; an evaluating binding's build refuses the same document with the same code. A follow-up ruling the same day allowed the data-column spelling: a declared 1-D data column over such a range, such as the derived set's `member_factor` (`on: [["src_cell_of_ppl", "j"]]`), is not a direct key and is not refused; it compares its stored values, the members, and gives 16. The explicit filter (`index(src_cell_of_ppl, d) == j`, `index(values, i, k) == j`) compares the same members. DONE in the join key kind change: CONFORMANCE §5.5.8 "Direct keys at ragged and derived ranges are refused", the third row of its structural-refusal table, and a §7.1 row; esm-spec §4.3.1 "Ragged ranges" and "Keys and ranks" and a §9.6.6 row; clause `conf.5.5.8.key-kind-refused`, with the note of `conf.5.5.8.key-column-polymorphic` updated. Bindings: every `validate()` reports the two direct spellings (`_check_join_key_kinds` in Python, `check_join_key_kinds` in Rust, `_check_join_key_kind!` in Julia, `checkAggregateJoinKeyKinds` in Go, `joinKeyKindFinding` in TypeScript), and the Python, Rust and Julia builds refuse them with the same code (Julia's build code `E_TREEWALK_JOIN_KEY_KIND` became `join_key_kind` for these). Python and Rust still accept the `member_factor` key and return 16. Julia now accepts it too (a data-column key over a derived range runs over one position per `member_factor` entry), and so does the Lean adapter, which previously declined the derived axis as `unsupported_construct`. Model: `Esm.Expr.joinKeyKindFault` (`formal/Esm/Expr/JoinKeys.lean`) decides the refusal from the direct spellings only and `Esm.Expr.Joins.resolve` throws `join_key_kind` before resolving any side; the join resolution moved from `formal/Adapter/Joins.lean` into `formal/Esm/Expr/JoinResolve.lean` so it can be cited, and `Esm.Expr.Joins.resolve_refuses_direct_key` (property `P-join-key-kind-resolve-refuses-direct`) proves that it returns the `join_key_kind` error for every node with a direct key at a ragged or derived range. `joinKeyKindFault_blames_direct` (`P-join-key-kind-blames-direct-key`) shows a refusal never blames a key that is not a direct spelling, and `joinKeyKindFault_dataColumns` (`P-join-key-kind-data-columns-allowed`) that any list of data-column keys is never refused. Retired under `superseded_properties` in `formal/properties/array-faq.json`: `P-join-key-kind-refused` (the first ruling's wider refusal), `P-join-key-kind-direct-refused` (stated only about the check, not the resolution) and `P-join-key-kind-data-column-allowed` (one key only). A data column over a ragged range holds one stored key per slot position and each parent row visits only its active slots: `tests/valid/faq/ragged_column_join_key.esm`, scored in `static_array_semantics`, gives `[20, 12, 0]` for the join and its filter in Julia, Python, Rust and Lean (the Lean evaluator reads such a column at every slot and `driveRaggedJoinRanges` keeps only the current row's slots). Fixtures: `tests/invalid/faq/build_time/join_key_kind_derived_index_set.esm` and `join_key_kind_ragged_symbol.esm`, pinned in `expected_errors.json` (the Go and TypeScript invalid-fixture tests now also read `build_time/`), and the positive `tests/conformance/static_array_semantics/fixtures/member_factor_join_key.esm`, where the `member_factor` key and the filter both give 16 in Julia, Python, Rust and Lean.

## Q-118 esm-spec.md §4.3.2: the extent of an assembled `makearray`
- Clauses: `spec.4.3.2.makearray-region-inverted`, `spec.4.3.2.makearray-extent`, `spec.4.3.2.makearray-region-out-of-range`
- Phase: 3
- Found by: phase-3 audit (2026-12-17)
- Problem: §4.3.2 says how regions fill and overwrite one another, but not how many elements the assembled array has, or where its first element sits. The model takes the bounding box of the regions, from the smallest `start` to the largest `stop` on each axis, so `regions: [[[2, 3]]]` assembles two elements and the first is position 2 (`ArrayData.makearray` in `formal/Esm/Expr/Array.lean`). Python's interpreter takes `1 … max stop` (`_makearray_shape` in `numpy_interpreter.py`), so the same node assembles three elements and the first is an uncovered 0. Both count an empty region's bound pair, so regions `[[1, 3]]` and `[[101, 100]]` assemble 100 elements in both, although the section says an empty region "contributes nothing to the assembled array". Every fixture seen starts its first region at 1, where the two readings agree.
- Ruling: Ruled 2026-12-17: the extent of each axis is `1 … max stop`, the maximum taken over the NON-EMPTY regions only. Positions are absolute and 1-based, and a position no region covers holds 0. An empty region (a bound pair `stop = start − 1` on any axis; a further-inverted pair is already refused with `makearray_region_inverted`) contributes nothing, not even to the extent. When every region is empty the extent is 0 on every axis: an array of the regions' rank with no elements. DONE in the makearray extent change: esm-spec §4.3.2 "Extent and positions" (clause `spec.4.3.2.makearray-extent`); `ArrayData.makearray` in `formal/Esm/Expr/Array.lean` now assembles over `regionDims` (`axisExtent` per axis), with `makearray_dims`, `le_axisExtent`, `axisExtent_attained` and `makearray_empty_region_unchanged` proved in `formal/Esm/Expr/ShapeConformance.lean`; Python, Rust, Julia, Go and TypeScript skip empty regions in every extent computation; `tests/conformance/array_expression_forms/fixtures/makearray_extent.esm` pins a first region starting at 2 and an empty region with bound `[101, 100]`.
- Follow-up ruling: Ruled 2026-12-17: a NON-EMPTY region whose `start` is below 1 on any axis is refused at load with `makearray_region_out_of_range`, in every binding and in the model, at the same place and stage as `makearray_region_inverted` (the expanded, metaparameter-folded form; a still-open bound is checked once it folds). An inverted pair keeps `makearray_region_inverted`; an empty region is not checked. DONE in the out-of-range change: esm-spec §4.3.2 and §9.6.6 row; Python, Rust, Julia, Go and TypeScript code registries and load validators; `formal/Esm/Rewrite/Metaparameters.lean` `foldRegion`, `formal/Adapter/Templates.lean` and `eval`/`evalCell` (`eval_makearray_out_of_range`); `tests/invalid/template_imports/makearray_region_out_of_range.esm`; the five property-corpus documents `expr_016`, `expr_026`, `expr_044`, `expr_045` and `expr_047` now start their regions at 1.

## Q-122 esm-spec.md §4.3.3: reading past a computed array's extent
- Clauses: `spec.4.3.3.computed-gather-zero-ghost`
- Phase: 3
- Found by: makearray extent work (2026-12-17)
- Problem: §4.3.3 gives `E_TREEWALK_CONSTARRAY_OOB` only for inline `const` literals and says computed array expressions "use the ordinary gather rules", but CONFORMANCE §5.5.5 defines the zero ghost only for state and observed gathers. Reading `index(makearray([[1,2]], [5]), 3)` gave 0 in Julia and Rust (both compilers), `E_TREEWALK_CONSTARRAY_OOB` in the model, and a raw NumPy `IndexError` in Python.
- Ruling: Ruled 2026-12-18: a complete gather of a computed array expression outside its extent reads the zero ghost, 0, as for state and observed variables; inline `const` literals keep `E_TREEWALK_CONSTARRAY_OOB`. DONE in this PR: §4.3.3 and CONFORMANCE §5.5.5 say so; the model's `evalIndex` (whole-array and per-cell) returns 0 for a computed base (`computedGatherBase`); Python's interpreter and compiled gathers return 0; `array_expression_forms/makearray_past_extent` is scored against Julia, Python, Rust and the model.

## Q-39 CONFORMANCE_SPEC.md §5.8.5: bin key integer
- Clauses: `conf.5.8.5.bin-key-integer`
- Phase: 3
- Found by: inventory
- Problem: Says 'No FP comparison in the broad phase', but §5.5.6 defines the overlap gate's broad phase as a floating-point closed AABB comparison of envelope factors; the two broad phases are different constructs but the text does not say this rule is limited to the bin-Skolem regridding join.
- Ruling: Editorial (2026-12-16): the bullet is now headed "No FP comparison in a bin-key broad phase" and says it governs the bin-key equi-join only; the §5.5.6 overlap gate's conservative broad phase is specified there. DONE in this PR.

## Q-41 esm-spec.md §4.3.1.1: recurrence coefficient one
- Clauses: `spec.4.3.1.1.recurrence-coefficient-one`
- Phase: 3
- Found by: inventory
- Problem: 'Provably 1' names no decision procedure: whether forms such as `(k+k)-k`, `1*k`, or `p*k` with a parameter p = 1 count as coefficient 1 is unspecified, so validators of different strength can reach different verdicts — the validator/evaluator divergence the following paragraph says is never defensible.
- Ruling: Ruled 2026-12-16: CANONICALIZE FIRST, then the shared syntactic affine procedure (flatten n-ary `+`, n-ary `-` per Q-27, fold unary `-`, `1*x` → `x`), made normative in §4.3.1.1. Every binding canonicalizes before the affine walk; the recurrence corpus pins the edge forms `p*k`, `1*k`, `(k+k)-k`, `+(k,-1,0)` and `-(-(k))`. Julia is checked. DONE in the coefficient-walk change: esm-spec §4.3.1.1 "The coefficient walk"; all five bindings canonicalize the index with their own canonicalizer before the walk; `tests/valid/recurrence_index_canonical_forms.esm` (admitted spellings) and `rejections.json` cases `scaled_by_parameter` and `negated_frame_symbol`.

## Q-42 esm-spec.md §4.7: from faq document scope
- Clauses: `spec.4.7.from-faq-document-scope`
- Phase: 5 (moved from 3 by the phase-3 audit, 2026-12-17)
- Found by: inventory
- Problem: It justifies document scope by 'the §3 field table', but §3 is Metadata; the field table that makes index_sets document-scoped is in §2.
- Ruling: Editorial (2026-12-16): "(§3 field table)" is now "(§2 field table)"; the table that makes `index_sets` document-scoped is in §2. DONE in this PR.

## Q-43 esm-spec.md §4.7: node id unique per document
- Clauses: `spec.4.7.node-id-unique-per-document`
- Phase: 5 (moved from 3 by the phase-3 audit, 2026-12-17)
- Found by: inventory
- Problem: A duplicate id is called 'a load-time error' but no diagnostic code is given, so the verdict cannot be pinned as a (code, pointer) pair like the others.
- Ruling: Editorial, deferred (2026-12-16): every binding checked raises a hard error on a duplicate node `id`, but none emits a shared code (TypeScript has a private `E_REF_DUPLICATE_NODE_ID`). Naming one (for example `duplicate_node_id`, reported at the second occurrence) changes what bindings emit, so the code, its §9.6.6 row and a `tests/invalid` fixture were deferred. DONE in the shape/coords/clash/node-id rulings change: `duplicate_node_id`, reported by validate() in all five bindings at EVERY node carrying the id (so no traversal order decides which occurrence is the duplicate), replacing the private `E_REF_DUPLICATE_NODE_ID`; §4.7 sentence, §9.6.6 and §7.1 rows, `tests/invalid/duplicate_node_id.esm`.

## Q-44 esm-spec.md §6.3.1: bare index unsupported form
- Clauses: `spec.6.3.1.bare-index-unsupported-form`
- Phase: 3
- Found by: inventory
- Problem: The preceding text says the definition runs 'when all three hold' but then lists four conditions (the fourth being the rank check), so the set of forms this clause refuses is stated inconsistently.
- Ruling: Editorial (2026-12-16): "when all three hold" is now "when all four hold"; the fourth condition (the rank check) and the code table already listed four. DONE in this PR.

## Q-45 esm-spec.md §6.3: inline default matches shape
- Clauses: `spec.6.3.inline-default-matches-shape`
- Phase: 3
- Found by: inventory
- Problem: No diagnostic code is named for this load-time error (contrast array_default_without_shape just below), so cross-binding agreement can only be on the verdict, not the code.
- Ruling: Ruled 2026-12-16 (one ruling with Q-31 and Q-46): one code (for example `inline_array_shape_mismatch`) at the value's pointer; `validate()` rejects when every axis extent is known at load, the build rejects with the same code otherwise. All five bindings; `tests/invalid` fixtures for default, override and initial condition × wrong extent, wrong rank, ragged. DONE in the shape/coords/clash/node-id rulings change (see Q-31): §6.3 defines the match rule, the code, and load-time extent (an interval whose size folds to an integer and is not sized by a data source's `extent`, or a categorical set).

## Q-46 esm-spec.md §6.6.2: override array matches shape
- Clauses: `spec.6.6.2.override-array-matches-shape`
- Phase: 3
- Found by: inventory
- Problem: No diagnostic code is named for the mismatch, so the property can only fix the verdict.
- Ruling: Ruled 2026-12-16: as Q-45. The override pointer is `/models/<M>/tests/<i>/parameter_overrides/<key>` (or `initial_conditions`), matching `array_override_without_shape`. DONE in the shape/coords/clash/node-id rulings change (see Q-31): §6.6.2 names the code at the override key.

## Q-47 CONFORMANCE_SPEC.md §2.2.3: substitute semantics
- Clauses: `conf.2.2.3.substitute-semantics`
- Phase: 4
- Found by: inventory
- Problem: Rule 3 lists a faq's `expr` among sidecar fields 'carried through unchanged', but `expr` is the faq's body expression; read literally, substitution never reaches variables inside a faq body, which contradicts rule 2's 'descends into every args child' intent and is likely not meant.
- Ruling: Editorial (2026-12-16): rule 2 now says substitution descends into every Expression-valued child, including the values of an `apply_operator`'s `bindings` map. Rule 3 lists only fields that hold no Expression. The editorial correction is done in this PR. Substitution under loop binders is ruled separately as Q-117.
- Binding follow-up: DONE. All five bindings substitute in a template call's operands; `tests/substitution/template_operands.json`.

## Q-48 esm-spec.md §6.6.6: standalone undeclared index set
- Clauses: `spec.6.6.6.standalone-undeclared-index-set`
- Phase: 4
- Found by: inventory
- Problem: 'Such a document' is not delimited: the clause reads as if every standalone document defers undefined_index_set, which would also stop catching genuine typos in components that are never injected.
- Ruling: Settled by current text (2026-12-16): CONFORMANCE §5.6.4, "`validate()` therefore MUST NOT report `undefined_index_set` for a document that declares no registry … A document that DOES declare a registry is resolved against it at validation" (since bfb963718). The deferral applies only to a document whose `index_sets` is absent or empty.

## Q-49 esm-spec.md §8.9.4: extent check idempotent
- Clauses: `spec.8.9.4.extent-check-idempotent`
- Phase: 4
- Found by: inventory
- Problem: The resolved-shape test is satisfied by an authored single file with literal integer index-set sizes and no mounts, so the misspelled-extent typo the preceding paragraph insists must stay caught escapes the check; 'at least one index_sets entry with every interval size' is also ambiguous about whether 'every' ranges over that entry or all entries.
- Ruling: Editorial (2026-12-16): all five bindings read "every" as ranging over the whole registry. The resolved-shape test now reads "a non-empty `index_sets` registry in which every interval `size` is already a concrete integer", and says that an `extent` typo in a mount-free file with literal sizes is reported at build by §9.7.6's unknown-name rule rather than at load. DONE in this PR.

## Q-50 esm-spec.md §9.6.1: where shape rename
- Clauses: `spec.9.6.1.where-shape-rename`
- Phase: 4
- Found by: inventory
- Problem: The §9.7.7 'Transitivity (normative occurrence sites)' list for index-set renames enumerates registry keys, `of`, `from`, wrt/dim/var, integral bounds and join `on`, but not `where.*.shape`; the two normative enumerations of rename sites disagree.
- Ruling: Editorial (2026-12-16): §9.7.7's index-set occurrence list now includes "the index-set names in a definition's `where.<param>.shape` lists (§9.6.1)", matching §9.6.1, §4.7's copy of the list, the bindings and the `import_where_rename_*` fixtures. DONE in this PR.

## Q-51 esm-spec.md §9.6.2: apply args empty
- Clauses: `spec.9.6.2.apply-args-empty`
- Phase: 4
- Found by: inventory
- Problem: No diagnostic code is assigned to a non-empty `args`; the §9.6.6 table has no matching row (invalid_declaration covers template declarations, not call sites).
- Ruling: Misreading by the inventory pass (2026-12-16): the schema has enforced `args` `maxItems: 0` on `apply_operator` since 69260cf27, so a violation is `schema_validation_failed` and needs no §9.6.6 code. The §9.6.2 bullet now says so ("schema-enforced").

## Q-52 esm-spec.md §9.6.3: match no apply node
- Clauses: `spec.9.6.3.match-no-apply-node`
- Phase: 4
- Found by: inventory
- Problem: No diagnostic code is named for this rejection here or in §9.7.3, and the §9.6.6 table has no row for it (only possibly the catch-all 'other structural defects' of invalid_declaration).
- Ruling: Editorial (2026-12-16): all five bindings already raise `operator_invalid_definition` for an `apply_operator` node inside a `match` pattern. §9.6.3 constraint 2 and §9.7.3 now name that code, and the §9.6.6 row lists the case. DONE in this PR.

## Q-53 esm-spec.md §9.6.4: load preservation
- Clauses: `spec.9.6.4.load-preservation`
- Phase: 4
- Found by: inventory
- Problem: The 'only differences this rule admits' list omits differences the spec itself requires elsewhere: consumption of component expression_template_imports (§9.7.6), materialized registry entries added by rule 5, the esm version bump of rule 8, lowering of rewrite-target ops by the §9.6.3 fixpoint, and consumption of composition-form injections (§9.7.10); read literally, every conforming emit of a document with imports or match rules violates it.
- Ruling: Editorial (2026-12-16): rule 5 item 3's list of required load-time rewrites now also names the registry entries rule 5 materializes, the consumption of `operator_imports` edges (§9.7.6) and composition-form injections (§9.7.10), the rule-8 version stamp, and the wire-boundary rewrite of every deprecated spelling. DONE in this PR.

## Q-54 esm-spec.md §9.6.8: spatial d must lower
- Clauses: `spec.9.6.8.spatial-d-must-lower`
- Phase: 4
- Found by: inventory
- Problem: The clause prescribes the output form (faq + makearray stencil), but nothing checks the body a rule produces; a rule lowering D to any evaluable-core expression passes the gate, and §9.6.8's own grad_is_Dx example shows rules whose bodies are not stencils, so only 'eliminated before evaluation' is enforceable.
- Ruling: Editorial (2026-12-16): §9.6.8 now says a spatial derivative MUST be eliminated by a definition (§9.6) before evaluation, or the build refuses it with `unlowered_operator` (§9.6.3 constraint 6); the `faq` + `makearray` stencil is described as the conventional body, not a requirement. DONE in this PR.

## Q-55 esm-spec.md §9.7.6: metaparameter exact division
- Clauses: `spec.9.7.6.metaparameter-exact-division`
- Phase: 4
- Found by: inventory
- Problem: 'exact 64-bit integer arithmetic' does not say signed or unsigned, which fixes where overflow occurs; unary minus suggests signed int64 but it is not stated.
- Ruling: Editorial (2026-12-16): all five bindings use signed int64 with checked overflow. §9.7.6 now says "exact **signed** 64-bit integer arithmetic (range −2⁶³ … 2⁶³−1)" and that an operand or intermediate result outside that range, `-(−2⁶³)` included, is overflow. DONE in this PR.

## Q-56 esm-spec.md §9.7.6: structural key set equals file
- Clauses: `spec.9.7.6.structural-key-set-equals-file`
- Phase: 4
- Found by: inventory
- Problem: The normative structural key set is delegated to a test-data file outside the spec, so the spec text alone does not determine substitution; nothing states which wins if that file disagrees with the four families enumerated in the preceding paragraph.
- Ruling: Editorial (2026-12-16): the file already governed. §9.7.6 now says the file is authoritative and the four families describe it, and family (iv) gains the six `skip_keys` entries it lacked (`defines`, `params`, `metaparameters`, `operator_imports`, `url_substitutions`, `metadata`). DONE in this PR.

## Q-57 esm-spec.md §9.7.6: subsystem binding names closed
- Clauses: `spec.9.7.6.subsystem-binding-names-closed`
- Phase: 4
- Found by: inventory
- Problem: Defaults apply only at the root's close (site 5) and a non-root document may leave metaparameters open for its importer (site 2), so a non-root mounting document's names need not be closed when its refs resolve; the clause does not say what happens then or which diagnostic applies to a declared-but-still-open name.
- Ruling: Editorial, deferred (2026-12-16): a mounted document closes every name it declares at its own edge (edge `bindings`, then loader-API bindings, then its own defaults), or fails with `metaparameter_unbound`; site 5's "(site 1 or site 3)" says otherwise. The proposed site-3 sentence names `metaparameter_unbound` for this case, which was confirmed by running Python and by reading Rust only; Julia, TypeScript and Go were not checked. Julia, TypeScript and Go were then run and agree (all five raise `metaparameter_unbound` at the mount). DONE in the follow-up: the site-3 sentence and site 5's "(site 1)", pinned by `tests/invalid/template_imports/metaparameter_unbound_at_mount.esm` and its positive twin `tests/valid/mount_binds_open_metaparameter.esm`.

## Q-58 esm-spec.md §9.7.7: rename template references
- Clauses: `spec.9.7.7.rename-template-references`
- Phase: 4
- Found by: inventory
- Problem: The parenthetical says references are 'in practice already inlined by the target's own §9.7.3 composition', but §9.7.3 says bodies are not inlined from esm 0.9.0; under the current model every binding must rewrite these references, not only those that 'compose lazily'.
- Ruling: Editorial (2026-12-16): the "in practice already inlined" parenthetical predated the esm 0.9.0 no-inlining rule. The *definition* bullet now says the `name` of every `apply_operator` reference in the surviving bodies is rewritten, and since bodies are not inlined (§9.7.3) every binding MUST rewrite them. DONE in this PR.

## Q-117 CONFORMANCE_SPEC.md §2.2.3: substitution does not capture a loop symbol
- Clauses: `conf.2.2.3.substitute-semantics`
- Phase: 4
- Found by: triage of Q-47 (2026-12-16)
- Problem: A substitution map can contain the name of a loop symbol bound inside the expression. Before the ruling was implemented, Go's public `Substitute` started with a nil bound-name map, so substituting `i → 10` in a `faq` that binds `i` replaced `i` in the body. Go's `namespaceEventExpr` started with a bound-name map and respected loop binders. Julia's public `substitute` also replaced the loop reference and documented that the caller had to exclude its name from the map (`expression.jl`, 945879bb7).
- Ruling: Ruled 2026-12-16. CONFORMANCE §2.2.3 rule 8 leaves a bound loop symbol unchanged throughout the node that binds it (esm-spec §4.3 "Shadowing"). DONE in all five bindings' public substitution paths, including Go and Julia. Every binding reads `tests/substitution/loop_binder_shadowing.json`.

## Q-59 CONFORMANCE_SPEC.md §5.36.2: bare index refused
- Clauses: `conf.5.36.2.bare-index-refused`
- Phase: 5
- Found by: inventory
- Problem: The section records but does not settle that structural validation disagrees on the offset fixture (Rust's validator calls `k` in w_offset[k+1] undeclared, Python loads it), so the required verdict for that shape is not pinned; and the exemption 'Value-invention outputs are materialized by their own engine and are outside this rule' uses a term the clause does not define.
- Ruling: Ruled 2026-12-16: a right-hand side `faq`'s `output_idx` binds the symbol anywhere it occurs in the left-hand side's subscripts. `validate()` accepts `w_offset[k+1] ~ faq{k}(…)`, and the build refuses it with `indexed_definition_unsupported_form`. The Rust validator changes; one esm-spec §6.3.1 sentence; a pin for the fixture. Also editorial: CONFORMANCE §5.36.2's "Value-invention outputs" becomes "Value-invention outputs (a `distinct` producer)". DONE in the follow-up: the esm-spec §6.3.1 sentence, the CONFORMANCE §5.36.2 note replaced by the verdict, and `tests/valid/bare_index_offset_subscript.esm` pinning the offset definition as valid in every binding's validation sweep; the editorial "(a `distinct` producer)" is applied.

## Q-60 CONFORMANCE_SPEC.md §5.42: literal t every layer
- Clauses: `conf.5.42.literal-t-every-layer`
- Phase: 5
- Found by: inventory
- Problem: The section says wrt "t" is always the structural time derivative, yet its rationale says reading wrt: "t" as the independent variable in a document that renames it to s and declares t as air temperature would leave d/d(air temperature) unwritable, which implies wrt "t" should then mean the declared variable t; and a derivative along the renamed independent variable is made a spatial rewrite target, so in such a document it is unclear what the time derivative is with respect to.
- Ruling: Settled at esm 2.4.0 (2026-12-16): since 522411b3e, §5.42 reads `wrt` absent, `"t"`, or the document's declared independent variable as the time derivative, and anything else as `partial`. The "Why literal" rationale, which still said the other reading would leave ∂x/∂(air temperature) unwritable, now says that in such a document `D(x, wrt: "t")` is the derivative along the independent variable and a derivative along a declared variable `t` is written `partial(x, wrt: "t")`. That rationale fix is DONE in this PR.

## Q-61 CONFORMANCE_SPEC.md §5.7.7: cadence agreement
- Clauses: `conf.5.7.7.cadence-agreement`
- Phase: 5
- Found by: inventory
- Problem: Requiring byte-identical CONST-folded buffers across bindings is unachievable when a folded buffer passes through elementary functions, whose results §5.9.2 and §5.18.1 acknowledge differ in the last ulp between language math libraries.
- Ruling: Ruled 2026-12-16: byte identity is required for const folds built only from integer operations, gathers and correctly rounded operations (`+ - * /`, `sqrt`, comparisons, `min`/`max`, `floor`/`ceil`); a fold through any other elementary function is compared under the §5.9 tolerance. An optional fixture puts `exp` in a const fold. DONE in the join-key rulings PR: §5.7.7(c) scopes byte identity; `tests/valid/cadence/const_exp_fold.esm` with a `tolerance` manifest entry, compared numerically by the runner and the Julia, Python and Rust cadence tests.

## Q-62 esm-spec.md §10.4: transform references from
- Clauses: `spec.10.4.transform-references-from`
- Phase: 5
- Found by: inventory
- Problem: No diagnostic code is named, and it is unclear whether a reference reaching `from` only through an apply_expression_template binding (as in the §10.5 example) counts, i.e. whether the check runs on the reference-preserving tree or on Expand(tree).
- Ruling: Editorial, deferred (2026-12-16): all five bindings refuse a transform that does not reference `from`, at flatten, and an `apply_operator`'s `bindings` values count as part of the expression (they are expressions of the call site, §9.6.3 constraint 2). DONE in the follow-up: §10.4 names `variable_map_transform_missing_from` (also in the esm-libraries-spec coupling diagnostics), all five bindings emit it at `/coupling/<i>/transform`, and the flatten corpus refusal `coupling/variable_map_transform_missing_from.esm` pins the code.

## Q-63 esm-spec.md §10.4: transform refs fully scoped
- Clauses: `spec.10.4.transform-refs-fully-scoped`
- Phase: 5
- Found by: inventory
- Problem: A regridding transform is a faq whose bound index symbols (and possibly t or metaparameter names) appear as bare strings in variable-reference positions; the clause does not exempt them, and no diagnostic is named for a violation.
- Ruling: Ruled 2026-12-16: a transform may use, unscoped, the loop symbols it binds and the independent variable; every other bare name must be fully scoped. A violation is `undefined_variable` at the transform's pointer, checked at flatten, in all five bindings; one invalid fixture and one positive fixture using `t`. DONE in the follow-up: §10.4 states the two exemptions and the code; all five flatten paths refuse a bare name with `undefined_variable` at `/coupling/<i>/transform`, and all five `validate()`s report it for an authored entry (Go and TypeScript already checked transforms at validate, TypeScript with another code and without the `t` exemption); `tests/invalid/variable_map_transform_unscoped_reference.esm` and `tests/valid/coupling_transform_time_dependent.esm` (also a flatten corpus case) pin it.

## Q-64 esm-spec.md §11.4: ic coordinate symbols declared
- Clauses: `spec.11.4.ic-coordinate-symbols-declared`
- Phase: 5
- Found by: inventory
- Problem: The set of 'spatial coordinate names' is given only by example (x, y, z, lon, lat, lev, 'not necessarily the index-set key'), so which bare names an ic RHS may use without being undefined_variable is not defined.
- Ruling: Misreading by the inventory pass (2026-12-16): §4.9.1 (since 7a961c9eb) defines the coordinate symbols structurally — a key of `index_sets`, a `dim` value or a `partial` `wrt`, or a free symbol of an `ic` right-hand side that names no declared variable and is not the independent variable — so §11.4's list is illustrative. Left open, not changed here: since esm 2.5.0 an initialization equation may mention `ic` anywhere, so clause (iii) may need to say "the right-hand side of an explicit initial condition (left-hand side `ic(u)`)"; that narrows a definition and goes to the maintainer.

## Q-65 esm-spec.md §4.7: merge after mounting close
- Clauses: `spec.4.7.merge-after-mounting-close`
- Phase: 5
- Found by: inventory
- Problem: This states normatively that the merge runs after the mounting document's close, yet the 'Two mount forms' paragraph above says Rust and Julia merge before it, Python/TypeScript/Go after, and that 'which side of that merge order is right' is open — the spec both decides and leaves open the same question.
- Ruling: Editorial (2026-12-16): the order was settled by 52d11fc58 (one post-close merge point for both mount forms; the normative "*When the merge happens*" paragraph). The stale status note at the end of "Two mount forms, one mechanism" saying the merge order and edge strictness were open is deleted; the RFC's §6 item 2 already records both as settled. DONE in this PR.

## Q-66 esm-spec.md §4.9.6: observed cycle deterministic
- Clauses: `spec.4.9.6.observed-cycle-deterministic`
- Phase: 5
- Found by: inventory
- Problem: 'Sorted' names no order (code point, UTF-8 bytes, locale), and which cycle and rotation a DFS reports depends on unstated details (whether it stops at the first back edge, which node it enters on), so two compliant bindings can report different `details.cycle` paths.
- Ruling: Editorial (2026-12-16): "sorted" now says Unicode code-point order, as §4.9.7 pins for `circular_dependency`, and the sentence states that `details.cycle` is not compared across bindings (the pin is the `(code, path)` pair only, as `expected_errors.json` says). DONE in this PR.

## Q-67 esm-spec.md §6.3.1: derived classification functions
- Clauses: `spec.6.3.1.derived-classification-functions`
- Phase: 5
- Found by: inventory
- Problem: The text claims the three unknown sets partition the unknowns, but nothing forbids one unknown being both under D(.,t) on one LHS and the bare LHS of another equation (it would be in ode_states and observed_unknowns), and an unknown that appears in no equation at all is put in algebraic_unknowns by the 'no equation names them on its LHS' wording even though nothing constrains it.
- Ruling: Editorial (2026-12-16): all five bindings make an unknown that is both differentiated and bare-defined an ODE state only, and put an unknown that no equation names in `algebraic_unknowns`. §6.3.1 now says so under the table; whether such a document is valid stays with §4.9.4. DONE in this PR.

## Q-68 esm-spec.md §6.3: no declared subtype
- Clauses: `spec.6.3.no-declared-subtype`
- Phase: 5
- Found by: inventory
- Problem: No diagnostic or observable test is given: it is unclear whether this means a loader must reject a legacy type such as "state", or only that binding APIs must not expose such a field, so it cannot be stated as an accept/reject property as written.
- Ruling: Misreading by the inventory pass (2026-12-16): the accept/reject half is the schema's `ModelVariable.type` enum (`unknown`, `parameter`), so a legacy type is `schema_validation_failed`; the sentence constrains binding APIs and is not a document property.

## Q-69 esm-spec.md §6.6.2: override dropped prefix declared
- Clauses: `spec.6.6.2.override-dropped-prefix-declared`
- Phase: 5
- Found by: inventory
- Problem: Rule 2 says 'the longest such suffix wins' and separately that every dropped segment must be declared; it does not say whether, when the longest suffix's dropped prefix fails the check, a shorter suffix whose dropped prefix passes is tried or rule 2 fails outright.
- Ruling: Misreading by the inventory pass (2026-12-16): rule 2's suffixes are nested, so a shorter suffix drops every segment the longer one dropped; if the longest suffix fails because a dropped segment is undeclared, every shorter one fails too, and whether a binding tries them is unobservable.

## Q-70 esm-spec.md §6.6.2: override reject run
- Clauses: `spec.6.6.2.override-reject-run`
- Phase: 5
- Found by: inventory
- Problem: This sentence makes any variable that two keys both resolve to an error, but the paragraph after the table says an exact hit plus a rule-2/3 claim on the same variable is resolved silently in favour of the exact hit; the two statements disagree on that case.
- Ruling: Editorial (2026-12-16): discard every rule-2 or rule-3 claim on a variable with an exact hit before checking for collisions. Two or more remaining claims on one variable are an error. DONE in this PR.

## Q-71 esm-spec.md §6.6.5: buildtime ambiguous qualify
- Clauses: `spec.6.6.5.buildtime-ambiguous-qualify`
- Phase: 5
- Found by: inventory
- Problem: The clause says an ambiguous suffix 'binds nothing' and the expression must qualify further, but does not say whether this is a distinct error or falls under 'unbound', so the diagnostic for it is undetermined.
- Ruling: Misreading by the inventory pass (2026-12-16): an ambiguous suffix is none of the three spellings, so it falls under "a name that is none of the three is unbound, which is an error"; there is no separate error. The sentence now says so explicitly.

## Q-72 esm-spec.md §6.6.5: coords index in range
- Clauses: `spec.6.6.5.coords-index-in-range`
- Phase: 5
- Found by: inventory
- Problem: No diagnostic code or stage is given for an out-of-range resolved index, and validators cannot always check it because index-set sizes may depend on metaparameters closed only at build.
- Ruling: Ruled 2026-12-16 (one ruling with Q-73 and Q-74): one code (for example `assertion_coords_invalid`) at the assertion's pointer, covering an unknown `coords` key, an out-of-range index and an unpinned dimension. `validate()` reports it when the axis sizes are concrete after load; the runner refuses with the same code otherwise. All five validators and runners; three `tests/invalid` fixtures. DONE in the shape/coords/clash/node-id rulings change: `assertion_coords_invalid` at the assertion pointer; validate() in all five bindings reports an unknown key always and an out-of-range index or unpinned axis when that axis has a load-time extent; the Julia/Python/Rust runners (and the Lean static adapter) refuse with the same code; `tests/invalid/assertion_coords_invalid_{unknown_key,out_of_range,unpinned_dimension}.esm`.

## Q-73 esm-spec.md §6.6.5: coords keys match index sets
- Clauses: `spec.6.6.5.coords-keys-match-index-sets`
- Phase: 5
- Found by: inventory
- Problem: No diagnostic code or rejection stage (validation vs run) is given for a coords key naming a set the field is not shaped over.
- Ruling: Ruled 2026-12-16: as Q-72. DONE with Q-72.

## Q-74 esm-spec.md §6.6.5: coords partial pin
- Clauses: `spec.6.6.5.coords-partial-pin`
- Phase: 5
- Found by: inventory
- Problem: The example ('a 1-D component with a single dimension') does not fit the rule: in a 1-D field a strict subset pins nothing, and the single remaining dimension resolves to one sample only if its size is 1; no diagnostic code is named either.
- Ruling: Ruled 2026-12-16: as Q-72, and the example is fixed (a valid one is a field over `[x, y]` with `size(y) = 1` asserted with `{"x": 3}`). DONE with Q-72; the example now reads a field over `[x, y]` with `size(y) = 1` asserted with `{"x": 3}`.

## Q-75 esm-spec.md §8.2.1: unresolved source fails
- Clauses: `spec.8.2.1.unresolved-source-fails`
- Phase: 5
- Found by: inventory
- Problem: 'Cannot be resolved' is defined only by the ${ and ?/# cases; it is unclear whether a resolved URL whose file is missing at read time also falls under this diagnostic and its no-default rule.
- Ruling: Editorial, plus a maintainer confirmation (2026-12-16): `data_source_url_unresolved` is the load-time failure to resolve a location; a resolved location whose file is absent or unreadable when read is a read failure of the ingest layer. The maintainer confirmed that the rule "never skipped, never an empty read, never a consuming parameter's `default`" applies to read-time failures too, and so binds EarthSciIO. DONE in the follow-up: the §8.2.1 wording (load-time resolution failure vs read failure of the ingest layer; either stops the read). No binding read path substitutes a default or an empty read for a missing file; EarthSciIO non-compliance is reported separately.
- Follow-up ruling (2026-12-16), Python's direct points API: an empty payload and a bound `file_variable` the payload lacks must refuse, as they already do inside a simulation (`MissingDataError`). DONE in the follow-up: `PointsLoader.load` / `load_points` raise `PointsLoaderError` on zero records and map its bindings strictly (`KeyError`, as the grid and static loaders do). Julia and Rust have no direct points API.
- Follow-up ruling (2026-12-16), building providers from the document: a source with no `metadata.esio_format` is refused, never skipped, when the caller names no loaders. DONE in the follow-up: new build error `data_source_reader_unresolved` (esm-spec §8.1.1 and the §9.6.6 table, CONFORMANCE_SPEC §5.46.2), registered in all five bindings and raised by Julia, Python and Rust for a source a parameter reads (no loaders named) or a named source, with the tier `tests/conformance/data_source_reader_unresolved/`. A source no parameter reads is still passed over by a call naming no loaders. Julia's inline-test runner, which builds providers when EarthSciIO is loaded, names the sources that declare a reader, so the others' consumers stay unbound as in every other runner.
- Follow-up ruling (2026-12-17), the reader inferred from the location: inferring the reader from the `url_template` extension is normative in every binding that builds providers. DONE: esm-spec §8.1.1 now carries the table (`.nc` netcdf, `.tif`/`.tiff` geotiff, `.csv` csv; query string and fragment dropped, case ignored, an extension that holds a placeholder is none; an explicit `esio_format` wins). Julia, Python and Rust share one reader-resolution function each, pinned by the `inference` table of `tests/conformance/data_source_reader_unresolved/`. `.csv.gz` is left out because EarthSciIO's csv reader does not decompress.
- Ruling (2026-12-17), no mixed-precision escape: a model that needs a high-precision input (a Unix time such as `t_utc` in fastjx.esm and cos_solar_zenith_angle.esm, a ten-digit code) runs at `"Float64"`. esm-spec §11.3.1 no longer says the author can compute a mixed step into a variable of the intended precision: the format has no conversion operator, and a binary32 left-hand side with a binary64 right-hand side is itself `mixed_element_type`. Only comparisons and logical operators join two precisions (the exact 0/1 flag of the join-key case). No change in behaviour. DONE: the passage in esm-spec §11.3.1 and CONFORMANCE_SPEC, and Rust's `mixed_element_type` and `key_precision_insufficient` messages now share one hint (build at Float64, or declare Float64 a key read only by comparisons). Rust is the only binding that raises either code.

## Q-76 esm-spec.md §6.7.4: field plot x spatial
- Clauses: `spec.6.7.4.field-plot-x-spatial`
- Phase: 5 (was 6; plan phase 6 is out of scope, ruling 2026-12-16, and its clauses moved to phase 5)
- Found by: inventory
- Problem: Since v0.8.0 (§6.3.1) the domain carries nothing spatial, so 'a domain spatial dimension' and 'more spatial dimensions than the plot uses' have no referent in the format.
- Ruling: Editorial (2026-12-16): §6.7.4's "Field plots" paragraph (0bd0361e4) already said `x` (and a snapshot's `y`) name dimensions of the field; Julia and Rust implement that. The `x` and `y` rows now say "a dimension (an index set of the `shape`) of the plotted field" and "a second dimension of the plotted field". DONE in this PR.

## Q-77 esm-spec.md §6.7.4: field plot y spatial
- Clauses: `spec.6.7.4.field-plot-y-spatial`
- Phase: 5 (was 6; plan phase 6 is out of scope, ruling 2026-12-16, and its clauses moved to phase 5)
- Found by: inventory
- Problem: Contradicts the field_slice bullet just above and the §6.7.6 example, where y names the plotted variable (u), not a spatial dimension; only field_snapshot's y is a spatial dimension.
- Ruling: §6.7.4 now specifies that a field slice's y axis names the plotted field and a field snapshot's y axis names a spatial dimension.

## Q-78 esm-spec.md §6.7.4: field slice pinned
- Clauses: `spec.6.7.4.field-slice-pinned`
- Phase: 5 (was 6; plan phase 6 is out of scope, ruling 2026-12-16, and its clauses moved to phase 5)
- Found by: inventory
- Problem: Since v0.8.0 (§6.3.1) the domain carries nothing spatial, so 'a domain spatial dimension' and 'more spatial dimensions than the plot uses' have no referent in the format.
- Ruling: Editorial (2026-12-16): the `field_slice` bullet now says `x` names a dimension of the plotted field and every other dimension of the field MUST be pinned in `pinned_coords`. DONE in this PR.

## Q-79 esm-spec.md §6.7.4: field snapshot pinned
- Clauses: `spec.6.7.4.field-snapshot-pinned`
- Phase: 5 (was 6; plan phase 6 is out of scope, ruling 2026-12-16, and its clauses moved to phase 5)
- Found by: inventory
- Problem: Since v0.8.0 (§6.3.1) the domain carries nothing spatial, so 'a domain spatial dimension' and 'more spatial dimensions than the plot uses' have no referent in the format.
- Ruling: Editorial (2026-12-16): the `field_snapshot` bullet now says `x` and `y` name two dimensions of the field `value.variable` names and every other dimension MUST be pinned; the `pinned_coords` row is keyed on the plotted field's dimensions, not the domain's. DONE in this PR.

## Q-80 esm-spec.md §6.7.8: extra dims pinned
- Clauses: `spec.6.7.8.extra-dims-pinned`
- Phase: 5 (was 6; plan phase 6 is out of scope, ruling 2026-12-16, and its clauses moved to phase 5)
- Found by: inventory
- Problem: Since v0.8.0 (§6.3.1) the domain carries nothing spatial, so 'a domain spatial dimension' and 'more spatial dimensions than the plot uses' have no referent in the format.
- Ruling: Editorial (2026-12-16): §6.7.8 now reads "If the plotted field has more dimensions than the plot uses, the extras MUST be pinned (§6.7.4)". DONE in this PR.

## Q-81 esm-spec.md §9.6.6: pinned parameter builds
- Clauses: `spec.9.6.6.pinned-parameter-builds`
- Phase: 5 (was 6; plan phase 6 is out of scope, ruling 2026-12-16, and its clauses moved to phase 5)
- Found by: inventory
- Problem: The data_source_unbound row says the code fires only 'in a case none of the following rules answers', but the rules that follow (default builds, no default is E_TREEWALK_MISSING_DATA, unresolved key is data_source_undefined, pinned builds) appear to cover every case, so the condition under which data_source_unbound is raised is undefined.
- Ruling: Editorial (2026-12-16): the rules the `data_source_unbound` row lists answer every case a document can state (default builds; no default is `E_TREEWALK_MISSING_DATA`; an unresolved source is `data_source_undefined`; a pin builds). The row is now marked **Reserved**: the code stays registered for a binding-internal state those rules cannot reach, and no fixture pins it. The stale doc comment in `pkg/earthsci-ast-rs/tests/data_source_unbound_conformance.rs` is fixed here. The `tests/conformance/data_source_unbound/manifest.json` case `unresolvable_source` now accepts only the specified `data_source_undefined` (follow-up PR; no binding emitted the other code). DONE.

## Q-124 esm-spec.md §4.6, §4.9.1.2: a declared key that contains a `.`
- Clauses: `spec.4.6.scoped-ref-walk-every-segment`, `spec.4.9.2.scoped-ref-arbitrary-depth`, `conf.7.1.3.scoped-ref-arbitrary-depth`
- Phase: 5
- Found by: the phase-5 scoping proofs (`Esm/Scoping/Paths.lean`)
- Problem: §4.6 resolves a reference by splitting it on `"."` and walking the segments, and §4.9.2 forbids treating any run of segments as one name. But `$defs/Identifier` (§4.9.1.2) bans only control characters, so a model, subsystem, variable, species or parameter key may contain a `.`. Such a declaration can never be reached by the walk: a top-level model keyed `A.B` declaring `c` is read as `A` → `B` → `c`. Every binding that flattens to dotted names resolves the reference by looking it up among those names instead, which finds it, and two different declarations can then share one flattened name. `resolve_segments_iff_mem_dotted` proves that the walk and the dotted-name lookup agree when no key contains a `.`; `dotted_key_unreachable` (registry `P-scoped-ref-dotted-keys-reachable`, refuted) shows that they disagree otherwise.
- What the bindings do (probes in `/scratch/ctessum/formal/phase5/probes/Q/`, run 2026-12-19; Julia, Go and TypeScript not probed):
  - `dotted_model.esm`, a top-level model `A.B` declaring `c` and read by `Host` as `A.B.c`: Python validates and flattens it to the state `A.B.c`; Rust `esm validate` passes; Lean flattens it.
  - `dotted_variable.esm`, a variable keyed `x.y` in model `M`, read as `x.y`: Python refuses it at load ("reference 'x.y' to undefined system 'x'"); Rust refuses it ("Scoped reference 'x.y' cannot be resolved"); Lean flattens it to `M.x.y`.
  - `dotted_collision.esm`, both a model `A` with subsystem `B` declaring `c` and a top-level model `A.B` declaring `c`: Python validates and flattens it with ONE state `A.B.c`, silently merging the two declarations; Rust validates it; Lean refuses it (`invalid_document`, "duplicate qualified variable name").
- Readings: (a) a declaration key MUST NOT contain a `.` (a schema pattern on `Identifier`, or a named code), which makes the walk and the flattened names agree everywhere; (b) dotted keys stay legal and §4.6 says how a reference to one resolves and that a flattened-name collision is an error (with a code).
- Ruling: Ruled 2026-12-19: reading (a). A key that scoped references walk MUST NOT contain `.`: the top-level `models`, `reaction_systems` and `coupling_roles`, and each component's `subsystems`, `variables`, `species` and `parameters` (the other declaration maps keep dotted names, which import prefixes and mounts write). DONE: new esm-spec §4.9.1.3 and the CONFORMANCE §7.1 code `dotted_declaration_key` (at the key's pointer, details `{name}`); the schema gains `$defs/ComponentKey` (Identifier plus the pattern `^[^.]*$`) on those eight maps; fixtures `tests/invalid/dotted_declaration_key_model.esm` and `dotted_declaration_key_variable.esm`. All five bindings report the finding in `validate()` even though the schema also fails (each needed a walk over the raw document, because the schema failure stops their typed load), and refuse such a document at load or build; the Lean flatten adapter refuses it (`checkWalkedKeys`, scored). The refuted property `P-scoped-ref-dotted-keys-reachable` is retired to `superseded_properties`, and `P-scoped-ref-valid-documents-walk-equals-dotted-lookup` proves the walk and the dotted-name lookup agree for every document that keeps the rule.

## Q-125 esm-spec.md §5.4, §8.5.1: must a `data`-fed parameter declare `shape`?
- Clauses: `spec.5.4.discrete-cadence-shape`
- Phase: 5
- Found by: the phase-5 audit
- Problem: §5.4 says a parameter with an update rule of kind `schedule`, `data` or `remesh` MUST declare its `shape` (the array-form paragraph repeats "if any of its rules is `schedule`, `data`, or `remesh`"). §8.5.1 then defines what a data-fed parameter that declares no `shape` receives (the record shape of its `param_to_var` targets, or one record when it is the `from` of no such entry), which presupposes that such a parameter is valid. `esm-schema.json` (`ModelVariable`, third `allOf` branch) requires `shape` only for `schedule` and `remesh`.
- What the bindings do: 16 `.esm` files under `tests/` carry a data-fed parameter without `shape` (for example `tests/conformance/variable_map_data_fed/fixtures/shapeless_source_takes_target_shape.esm`, `tests/conformance/records_per_sample/fixtures/record_axis_param_to_var.esm`; list in `/scratch/ctessum/formal/phase5/probes/A/shapeless_data.txt`). Python validates the 10 that are not invalid for another reason (the other 6 fail with record-shape codes, not a missing shape); Lean accepts all 16. Rust, Julia, Go and TypeScript were not probed; the schema they share accepts them.
- Readings: (a) §5.4 is right: a `data` parameter needs a `shape`, and the schema, §8.5.1's shapeless case and those fixtures change; (b) `data` is exempt: §5.4's two sentences drop it, and a shapeless data-fed parameter takes its record shape as §8.5.1 says. The schema and every binding probed follow (b).
- Ruling: Ruled 2026-12-19: reading (b), a `data` parameter is exempt from the `shape` requirement. DONE: §5.4's two sentences now name only `schedule` and `remesh`, and add that a `data` parameter MAY leave `shape` out, with §8.5.1 saying what it receives; the inventory clause `spec.5.4.discrete-cadence-shape` follows the new sentence. The schema already agreed; Python, Go and TypeScript were re-checked on the 16 shapeless data-fed fixtures and refuse none for a missing shape (Rust and Julia: see the binding reports in the phase-5 rulings commit).

## Q-127 esm-spec.md §10.3, §4.9.5: a bare name in a `couple` connector expression
- Clauses: `spec.4.9.5.resolve-every-expression`, `spec.10.4.transform-refs-fully-scoped`
- Phase: 5
- Found by: the phase-5 audit
- Problem: Q-63 ruled that a `variable_map` transform may use, unscoped, only the loop symbols it binds and the independent variable, and that any other bare name is `undefined_variable`; §10.4 says transforms follow "the connector-equation convention (§10.3, §4.6)". §10.3 itself states no exemption for the independent variable or loop symbols and no code for a bare name, and the §4.9.5 table gives only `unresolved_scoped_ref` for `coupling[i].connector.equations[j].expression`.
- What the bindings do (probes `couple_t.esm`, `couple_bare.esm`, `couple_unres.esm` in `/scratch/ctessum/formal/phase5/probes/Q/`): an expression `A.u * sin(t)` is accepted by Python and Rust. An expression `A.u * k`, where `k` is a parameter of `A` written bare, is accepted by both, and Python's flattened equation keeps the bare `k`, which names nothing in the flattened system. An unresolved scoped name `A.nope` is refused by both (Python at load, Rust `unresolved_scoped_ref`). The Lean model does not implement `couple`. Julia, Go and TypeScript not probed.
- Readings: (a) the Q-63 rule applies to connector expressions too: the independent variable (and bound loop symbols) exempt, any other bare name `undefined_variable`; (b) every name in a connector expression other than the independent variable must be fully scoped, and a bare one is `unresolved_scoped_ref`; (c) a bare name resolves against one of the coupled `systems` (which one would need saying). Today Python and Rust accept a bare name, which none of the readings allows without (c).
- Ruling: Ruled 2026-12-19: reading (a), the Q-63 rule. DONE: esm-spec §10.3 gains "Names in a connector expression" and the §4.9.5 connector row names `undefined_variable` for a bare name other than a loop symbol the expression binds or the independent variable; fixtures `tests/invalid/undefined_variable_in_connector_expression.esm` and `tests/valid/coupling_connector_independent_variable.esm`. Python, Rust, Julia and TypeScript now refuse `A.u * k` in `validate()` and in flatten (Python and Rust used to accept it, Python leaving a bare `k` in the flattened equation); Go's `validate()` already refused it and its flatten now does too. Each binding reuses its transform check rather than a second walker. Lean does not implement `couple`.

## Q-128 esm-spec.md §4.9.1, §11.4: which right-hand sides may use a coordinate symbol (Q-64's open point)
- Clauses: `spec.11.4.ic-coordinate-symbols-declared`, `spec.4.9.in-scope-symbols-resolve`
- Phase: 5
- Found by: Q-64's ruling, which left this point to the maintainer; restated by the phase-5 audit
- Problem: §4.9.1 clause (iii) puts in scope "a free symbol of an `ic` right-hand side that names no declared variable". Since esm 2.5.0 an initialization equation may mention `ic` anywhere (for example `2·ic(u) ~ 2·lon`), so "an `ic` right-hand side" can mean the right-hand side of an explicit initial condition (left-hand side `ic(u)`) or the right-hand side of any equation that mentions `ic`.
- What the bindings do (probes in `/scratch/ctessum/formal/phase5/probes/Q/`): `ic(u) ~ 2·lon` (`ic_coord.esm`) is accepted by Python and Rust. The deprecated `initialization_equations` entry `u ~ 2·lon` (`init_coord_nonic.esm`, which the loaders rewrite to `ic(u) ~ 2·lon`) is accepted by both. `ic(u)·2 ~ 2·lon` (`init_coord_ic_inside.esm`) is accepted by Python and refused by Rust ("Variable 'lon' referenced in equation is not declared"). The Lean flatten adapter refuses `lon` in each case with `undefined_variable` (it does not implement clause (iii) yet). Julia, Go and TypeScript not probed.
- Readings: (a) only the right-hand side of an explicit initial condition `ic(u) ~ …` (Rust); (b) the right-hand side of any equation that mentions `ic` (Python).
- Ruling: Ruled 2026-12-19: reading (b), any equation that mentions `ic`, on either side. DONE: §4.9.1 clause (iii) now reads "a free symbol, on either side, of an initialization equation" with the three forms as examples; fixture `tests/valid/initial_conditions/coordinate_in_initialization_equation.esm`. Rust changed to collect coordinates from both sides of every initialization equation (it refused `ic(u)·2 ~ 2·lon`); Python, Julia, Go and TypeScript already accepted the three forms. The Lean flatten adapter now implements clause (iii), lets `ic` sit inside a side (such equations go to the output's `initialization_equations`), and rewrites the deprecated field per §11.4.4; `check_initialization_coordinates` scores it. Implementing it exposed Q-130.

## Q-129 esm-spec.md §4.9.5; inventory notes: codes the renames and Q-63 left stale (editorial)
- Clauses: `spec.4.9.5.resolve-every-expression`, `spec.10.4.transform-refs-fully-scoped`, `spec.4.7.rename-target-dotted-identifier`, `spec.4.7.rename-targets-distinct`, `spec.10.8.injection-key-referenced`, `spec.10.9.coupling-library-no-callback`, `spec.10.9.coupling-library-payload`
- Phase: 5
- Found by: the phase-5 audit
- Problem: The §4.9.5 table gave only `unresolved_scoped_ref` for a `variable_map` transform, while §10.4 (ruling Q-63) makes a bare name other than a bound loop symbol or the independent variable `undefined_variable`. Several inventory notes still used spellings the spec renamed (`template_import_rename_*`, `template_inject_target_unknown`, `expression_template_imports`, `expression_templates`; see the §9.6.13 rename table), and the transform note lacked the Q-63 exemptions.
- Ruling: Editorial (2026-12-19), one reading only: the §4.9.5 transform row now also names `undefined_variable` for a bare name, pointing at §10.4; the inventory notes use the current spellings and state the exemptions. DONE in the phase-5 audit.

## Q-130 esm-spec.md §4.9.1 clause (iii): which undeclared names in an initialization equation are coordinates?
- Clauses: `spec.11.4.ic-coordinate-symbols-declared`, `spec.4.9.in-scope-symbols-resolve`
- Phase: 5
- Found by: implementing the Q-128 ruling in the five bindings and the Lean adapter
- Problem: Clause (iii) makes a coordinate of "a free symbol … of an initialization equation … that names no declared variable and is not the independent variable", and the Q-128 ruling restates it that way. Read literally, every undeclared name in such an equation is a coordinate, so no typo in an initialization equation is ever `undefined_variable`. But `tests/invalid/undefined_variable_in_initialization_equation.esm` (the deprecated entry `y ~ k·undefined_xyz`, which the loader rewrites to the explicit initial condition `ic(y) ~ k·undefined_xyz`) pins `undefined_variable` for `undefined_xyz`, and §4.9.5 lists the initialization-equation field among the sites where an undefined name is reported. The conflict predates Q-128: under the old wording ("the RHS of an `ic` equation") the rewritten fixture was already an explicit initial condition.
- What the bindings do: Python, Rust, Julia, Go and TypeScript all pass the fixture, and each tried the literal reading while implementing Q-128 and reverted it because it broke this pin. None treats every undeclared name as a coordinate: all five accept only the conventional names `x`, `y`, `z`, `lon`, `lat`, `lev`, plus index-set names and `dim`/`wrt` axes. Python, Julia and Go accept those six names in every equation; Rust collects them from every initialization equation into a document-wide set; TypeScript accepts them per initialization equation. The Lean flatten adapter implements the literal clause and flattens the fixture with `undefined_xyz` read as a coordinate.
- Readings: (a) literal: any undeclared free symbol of an initialization equation is a coordinate, and the fixture moves to `tests/valid` (or is rewritten to put the undefined name outside any initialization equation); (b) a coordinate is a name the document makes one — an `index_sets` key, a `dim`/`wrt` axis (clauses (i)–(ii)) — or one of the conventional names `x`, `y`, `z`, `lon`, `lat`, `lev`, and §4.9.1 lists them; any other undeclared name stays `undefined_variable`, as the bindings do.
- Ruling: Ruled 2026-12-19: reading (b). In an equation that mentions `ic`, an undeclared name is a coordinate only if the document makes it one (an `index_sets` key, a `dim`/`wrt` axis) or it is one of `x`, `y`, `z`, `lon`, `lat`, `lev`; any other undeclared name is `undefined_variable`. DONE: §4.9.1 clause (iii) lists the six names and says the rest are `undefined_variable`, the §11.4 closed-form-field sentence says the same, and the inventory clause `spec.11.4.ic-coordinate-symbols-declared` follows (its concern is resolved). The five bindings already behaved this way. The Lean flatten adapter now reads only those names as coordinates (`documentCoordinates`) and is scored on `tests/invalid/undefined_variable_in_initialization_equation.esm`; the Q-128 valid fixture, which reads `lon`, still passes.

## Q-131 esm-spec.md §4.6: may a model and a reaction system share a key?
- Clauses: `spec.4.6.scoped-ref-walk-every-segment`, `spec.4.9.1.4.duplicate-component-key`
- Phase: 5
- Found by: the proof review of `P-scoped-ref-valid-documents-walk-equals-dotted-lookup` (a sibling of Q-124)
- Problem: §4.6 looks a reference's first segment up in the top-level `models` or `reaction_systems`, but nothing forbade a model and a reaction system with the same key. With model `X` declaring `u` and reaction system `X` declaring `c`, `X.c` is ambiguous, and the walk stops at the first `X`. The Lean flatten adapter refused such a document with an undefined `invalid_document` ("duplicate top-level component name"); the bindings were unprobed. The scoping proof's "valid document" assumed distinct top-level keys without a rule that made them so.
- Readings: (a) the two maps share one namespace and a shared key is refused with a named code; (b) a shared key is legal and §4.6 says which map wins.
- Ruling: Ruled 2026-12-19: reading (a), a named code. DONE: new esm-spec §4.9.1.4 and a sentence in §4.6; CONFORMANCE §7.1 code `duplicate_component_key` at `/reaction_systems/<key>`, details `{name}`; fixture `tests/invalid/duplicate_component_key.esm` with its pin; inventory clauses `spec.4.9.1.4.duplicate-component-key` and `spec.4.9.1.4.refused-at-load`. Python, Rust, Julia, Go and TypeScript report it in `validate()` and refuse it at build or flatten. The Lean flatten adapter refuses it with the code (scored), and `Esm.Scoping.Document.Valid` now takes validity from the document's maps: each map's JSON keys, this rule, and the Q-124 dot rule. `P-scoped-ref-valid-document-walk-equals-dotted-paths` replaces the property whose "valid document" was its own hypotheses.

## Q-132 esm-spec.md §4.6: a dotted reference whose head is a local subsystem but whose path is not there
- Clauses: `spec.4.6.scoped-ref-walk-every-segment`, `spec.4.9.2.scoped-ref-arbitrary-depth`, `conf.7.1.3.scoped-ref-arbitrary-depth`
- Phase: 5
- Found by: the namespacing proof (`Esm/Flatten/Namespacing.lean`, `P-flatten-namespacing-is-hierarchical-resolution`), which needs one definition of the scope a component's references are read in
- Problem: §4.6 says a dotted reference walks from the top-level system, and a bare one refers to the current system. esm-libraries-spec §4.7.5 step 2 ("if `j` is a local subsystem it is prefixed like any other subsystem-local reference") and CONFORMANCE §5.5.6 ("a dotted name whose head is a local subsystem key takes the prefix") add subsystem-local dotted references, gated on the head segment. Nothing says what happens when the head names a local subsystem, the rest of the path is not declared there, and the same dotted path is declared from the top level. Probe `B.k` read in model `A` (subsystem `A.B` declares `m`, top-level model `B` declares `k`).
- What the bindings do: the Lean flatten adapter tries the owner-relative path first and falls back to the top-level walk, so `B.k` resolves to the top-level `B.k`. Python (`flatten._namespace_expr`) prefixes on the head alone, so `B.k` becomes `A.B.k`, which is not declared (an unresolved reference). Julia, Rust, Go and TypeScript were not probed.
- Readings: (a) relative first, then from the top level: a reference is read below its owner when that path is declared, otherwise from the top level (the Lean adapter); (b) the head decides: a dotted reference whose first segment is a local subsystem key is always owner-relative, and fails if the path is not declared there (Python, and the wording of CONFORMANCE §5.5.6); (c) a document where a dotted reference could be read both ways is refused (a shadowing diagnostic), so the two readings never differ on a valid document.
- Recommendation: (b), with a sentence in §4.6 next to the bare-reference rule, because it is what the two existing normative texts say and it makes a reference's meaning independent of what other top-level components declare. The namespacing property is proved under (a); under (b) `Esm.Flatten.resolveAt` and `qualifyName` change in the same way and the property is restated.
- Ruling: Ruled 2026-12-21, reading (b): the first segment of a dotted name decides which component it refers to, and resolution is relative to the owner only; there is no fallback to the top level. DONE in PR #1121: esm-spec §4.6 gained a paragraph on references inside a component; `Esm.Flatten.isLocal`, `qualifyName` and `resolveAt` and the flatten adapter's `qualify` no longer fall back; the three semantic flatten properties were retired and restated; `tests/invalid/scoped_ref_local_head_no_fallback.esm` (`unresolved_scoped_ref` at `/models/A/equations/0/rhs`) pins it. Every binding's flatten already prefixed on the head; Go, TypeScript and Rust validate fell back to the top level and Python and Julia validate did not check such a reference at all, so their validate changed.

## Q-133 esm-spec.md §4.9.1: may `domain.independent_variable` contain `.`?
- Clauses: `spec.4.9.1.1.reserved-variable-name`, `spec.4.9.1.3.dotted-declaration-key`
- Phase: 5
- Found by: the namespacing proof (`P-flatten-preserves-rhs-and-updates` needs the independent variable to differ from every flat name)
- Problem: §4.9.1.1 reserves the independent variable's spelling against declarations, and §4.9.1.3 forbids `.` in declared keys, but nothing constrains `domain.independent_variable` itself (the schema has `"type": "string"`). With `independent_variable: "A.x"` and model `A` declaring `x`, the flat name of `A`'s variable `x` is `A.x`, the same string as the independent variable: in model `A`, `x` is the variable and `A.x` is time, but both flatten to `A.x`, so the flattened system cannot tell them apart. Probe: `{"domain": {"independent_variable": "A.x"}, "models": {"A": {"variables": {"x": unknown, "k": parameter}, "equations": [D(x) ~ k*x]}}}` flattens in the Lean adapter to `D(A.x) ~ A.k * A.x` with nothing marking which `A.x` is meant.
- Readings: (a) the independent variable is an identifier and MUST NOT contain `.` (reported like `dotted_declaration_key`, or under a new code); (b) it may contain `.`, and a flat name equal to it is refused (`reserved_variable_name` extended to flat names); (c) leave it, and a consumer of the flattened system disambiguates by context.
- Recommendation: (a). The namespacing theorems already assume it (`'.' ∉ time.toList`); under (a) that hypothesis becomes part of `Esm.Scoping.Document.Valid`.
- Ruling: Ruled 2026-12-21, reading (a) under a new code: `.` is forbidden in the independent variable, `dotted_independent_variable` at `/domain/independent_variable`, refused at load. DONE in PR #1121: esm-spec §4.9.1.5, the CONFORMANCE error table, a pattern on `$defs/Domain/properties/independent_variable`, all five bindings and the Lean adapter, `tests/invalid/dotted_independent_variable.esm`. The no-dot assumption is now `Esm.Flatten.FlattenValid.timeNoDot`, a flatten-side validity that pairs it with the scoping rules of `Esm.Scoping.Document.Valid`; it was first put into `Document.Valid` itself, and the PR #1130 review moved it out so the scoping property `P-scoped-ref-valid-document-walk-equals-dotted-paths` keeps its statement word for word. The flatten properties were retired and restated over `FlattenValid`.

## Q-134 esm-spec.md §4.9.4: what system does the equation balance count?
- Clauses: `spec.4.9.4.init-equations-separate-balance`
- Phase: 5
- Found by: the second phase-5 pass, adding the balance check to the Lean flattener
- Problem: §4.9.4 says the balance is unknowns against equations and pins the diagnostic at `/models/<M>`, which reads as one count per model. §10.7 says flattening checks that "equation–unknown balance holds across the full system". Neither says which unknowns and equations a model's count covers (its subsystems? a `D(Other.x)` equation it writes for another component?), whether a coupled document is counted before or after composition, or how the species esm-libraries-spec §4.6.1 leaves without an equation (inert species, catalysts: algebraic unknowns by §6.3.1) count. A check over the whole flattened system refuses valid corpus documents: `tests/mathematical_correctness/conservation_laws.esm` (20 inert species) and `tests/simulation/performance_benchmarks.esm` (9).
- What the bindings do: Python (`validation._validate_equation_balance_enhanced`) counts each top-level model's own unknowns and own non-`ic` equations, skips every model of a document that has a `coupling` section and every model whose equations mention `_var`, and never counts reaction systems; it says Go does the same. The Lean flattener has no balance check.
- Readings: (a) per top-level model, its own declarations and equations only, with the coupled-document and operator exemptions written into §4.9.4 (Python); (b) per component at every depth, its own declarations and equations, no exemptions; (c) once, over the flattened system, counting the unknowns models declare (reaction-system species excluded, as §4.6.1 leaves them to the backend) against all non-`ic` equations; (d) (a) at validate and (c) at flatten.
- Recommendation: (d). Validation cannot judge a coupled document before composition, and the flattened system is the one place every contributed equation is visible; §4.9.4 should name both layers and their exemptions.
- Ruling: Ruled 2026-12-21, reading (d): the balance is checked per model at validate time and over the whole flattened system at flatten time. DONE in PR #1121: esm-spec §4.9.4 names both layers. At validate each top-level model is counted together with its inline subsystems, skipping a model a coupling entry names and an operator (`_var`) model; Python's whole-document skip for coupled documents became that per-model skip. At flatten the whole composed system is counted once, leaving out a reaction-system species no equation targets, which esm-libraries-spec §4.6.1 already leaves to the backend (so `conservation_laws.esm` and `performance_benchmarks.esm` still flatten). Counting arrayed unknowns at flatten is Q-149. The Lean property `P-flatten-balance-is-per-model-sum` shows the two layers agree on coupling-free documents.

## Q-140 esm-spec.md §10.3, esm-libraries-spec §4.7.2: an `additive` connector whose target has no tendency
- Clauses: `spec.10.3.multiplicative-needs-tendency-table`, `spec.10.3.multiplicative-no-tendency`
- Phase: 5
- Found by: implementing `couple` in the Lean flatten adapter (phase 5, coupling track)
- Problem: §10.3's table says an `additive` connector adds its expression to the target's tendency and "If `to` has no tendency, the expression becomes it"; §4.7.2 says the same (`D(to) ~ expression`). Read literally that covers every target without a `D(to)` equation: an unknown with no defining equation, but also an observed `to ~ g` (which would then be defined twice, CONFORMANCE §5.52), a parameter (`D(p) ~ e` defines a parameter, `equation_defines_parameter`), and a name nothing declares. §10.3 explains why `multiplicative` must refuse instead of dropping a connector ("the flattened system carries no trace of it"), but says nothing about these `additive` cases.
- What the bindings do: Python (`_apply_couple`) creates `D(to) ~ e` only for a state with no equation; it adds the term to the LAST equation that defines `to`, `D(to)` or bare, so an observed's definition `to ~ g` becomes `to ~ g + e`, and an algebraic `to ~ g` after a `D(to)` takes the term instead of the tendency; and it SILENTLY SKIPS a parameter target and an undeclared target. The shared flatten case `term_provenance_couple_additive` (`tests/conformance/term_provenance/fixtures/couple_additive.esm`, connector onto the parameter `Atm.flux`) pins the silent skip for a parameter. Julia, Rust, Go and TypeScript pass that case, so they skip a parameter too; their handling of an observed or undeclared target was not probed. The Lean adapter skips a parameter (to match the shared case), creates `D(to) ~ e` for an unknown with no defining equation, adds to the last `D(to)` equation otherwise, refuses an unknown that has a defining equation but no tendency with `unsupported_construct` naming this question, and refuses an undeclared `to` or `from` with `unresolved_scoped_ref`.
- Readings: (a) as the bindings do: skip a parameter or undeclared target, add to an observed's definition; (b) mirror `multiplicative`: an `additive` target must be a state or an unknown with no defining equation, and any other target is refused (a new code such as `couple_additive_target_not_unknown`, or `couple_multiplicative_no_tendency` generalized), and an undeclared `to` is `unresolved_scoped_ref`; (c) literal: always write `D(to) ~ e`, so a parameter target is `equation_defines_parameter` and an observed target `equation_count_mismatch`. Separately, whichever reading: does `additive` add to the last `D(to)` equation (as `multiplicative` scales it, §4.7.2) or to the last equation that defines `to` (Python)?
- Recommendation: (b), and the last `D(to)` equation for both transforms. A dropped connector is the silent failure §10.3 forbids for `multiplicative`, and adding a source term to an observed's definition changes what the observed means rather than adding a tendency. The shared case's `Atm.flux` connector would move to a refusal fixture.
- Ruling: Ruled 2026-12-21: an `additive` connector is refused exactly as a `multiplicative` one is in the same situation. DONE in PR #1129: esm-spec §10.3 and esm-libraries-spec §4.7.2 say both transforms act on the last `D(to)` equation and, with none (a parameter, an observed, an algebraic unknown, an unknown with no equation, a name nothing declares), are refused with `couple_additive_no_tendency` or `couple_multiplicative_no_tendency`; never dropped, never a created tendency. All five bindings and the Lean adapter implement it. The shared case `term_provenance_couple_additive` is gone: its fixture is now the refusal fixture `tests/coupling/couple_additive_unknown_no_tendency.esm`, with `couple_additive_no_tendency.esm` (an observed target) beside it, and the passing case is `term_provenance_couple_additive_tendency`. Lean: `Esm.Coupling.Couple.needs_tendency`, `additive_adds`. A separate code for `additive`, rather than reusing the multiplicative one, is my call.

## Q-141 esm-spec.md §10.3, esm-libraries-spec §4.7.2: what a `replacement` connector replaces
- Clauses: `spec.10.3.multiplicative-needs-tendency-table`
- Phase: 5
- Found by: implementing `couple` in the Lean flatten adapter (phase 5, coupling track)
- Problem: §10.3 says `replacement` "Replace[s] the variable value entirely", and §4.7.2 says it replaces "the target variable's value with the `expression` (used for algebraic constraints)". It does not say which equation changes: the tendency `D(to) ~ f` (making it `D(to) ~ e`, which changes the dynamics, not the value), an algebraic definition `to ~ g` (making it `to ~ e`), or a new algebraic equation `to ~ e` when `to` has none. Nor does it say what happens when `to` has no equation, or is a parameter.
- What the bindings do: Python replaces the contribution list of the LAST equation whose dependent variable is `to` (a `D(to)` or a bare `to ~ …` equation, whichever comes last) with the expression, and silently skips a target with no equation. No shared flatten case uses `replacement`. The Lean adapter refuses `replacement` with `unsupported_construct` naming this question.
- Readings: (a) as Python: the right-hand side of the last equation defining `to`, of either kind, skipped when there is none; (b) the value: `to`'s algebraic definition becomes `to ~ e`, created when `to` is an unknown with no defining equation, and a `to` that has a tendency is refused (its value is the integrator's, not an expression's); (c) the tendency: like `multiplicative`, the last `D(to)` equation, `couple_multiplicative_no_tendency`-style refusal without one.
- Recommendation: (b), which matches "used for algebraic constraints", with a refusal (not a skip) for a target that has a tendency or is not an unknown, and a shared fixture.
- Ruling: Ruled 2026-12-21: a `replacement` connector replaces the algebraic value (reading b). DONE in PR #1129: the last bare `to ~ g` becomes `to ~ e`; an unknown with no equation gets `to ~ e`, appended after its component's equations, and becomes an observed; a target with a tendency, a parameter, or a name nothing declares is refused with the new code `couple_replacement_not_algebraic` (the code name is my call). All five bindings and the Lean adapter implement it; shared case `term_provenance_couple_replacement` and refusal fixture `tests/coupling/couple_replacement_not_algebraic.esm`. Lean: `Esm.Coupling.Couple.replacement_refused_iff_implicit` (as restated after Q-148), `replacement_sets_value`.

## Q-142 esm-spec.md §10.9: a coupling library with no roles or no edges
- Clauses: `spec.10.9.coupling-library-payload`
- Phase: 5
- Found by: hollow-proof review of PR #1122
- Problem: §10.9 says what a library MUST NOT declare and that every role must occur in an edge, but not whether an empty `coupling_roles` object or an empty `coupling` array is allowed. The Lean model (`Import.checkLibrary`) and Python refuse either with `coupling_library_illegal_payload`; with no roles, "every role is used" holds vacuously, so the refusal is not implied by the text.
- Readings: (a) refuse either with `coupling_library_illegal_payload` (as now); (b) allow both: an empty library imports nothing; (c) refuse an empty `coupling_roles` only, since a library with no roles names no components.
- Recommendation: (a), and say so in §10.9: an import of an empty library is almost certainly a mistake.

- Ruling: Ruled 2026-12-21: refuse both, as recommended. DONE in PR #1129: esm-spec §10.9 says an empty `coupling_roles` or an empty `coupling` is `coupling_library_illegal_payload`, checked before the role checks (so not also `coupling_role_unused` or `coupling_edge_unknown_role`). All five bindings and the Lean adapter already refused both; the shared fail fixtures `tests/coupling_libraries/lib_empty_roles.esm` and `lib_empty_coupling.esm` pin it.
## Q-143 esm-libraries-spec §4.7.1 step 3: a translation that names no equation of `A`
- Clauses: `spec.10.2.translate-var-redundant`, `spec.10.2.translate-bare-scoped-equivalent`
- Phase: 5
- Found by: hollow-proof review of PR #1122
- Problem: Step 3 tries a direct match, then the `translate` map, then the bare-name fallback. It does not say what happens when the map names `B`'s variable but its `A` endpoint has no equation in `A`. The Lean model (`Compose.findMatch`) leaves the variable unmatched and does not try the bare-name fallback; the Python binding does the same.
- Readings: (a) unmatched, no fallback (as now); (b) fall through to the bare-name fallback; (c) refuse the entry (a `translate` endpoint naming no equation is an authoring error).
- Recommendation: (a) or (c). An authored translation states intent, and a silent fallback to a different variable would override it; (c) is louder but needs a new code.

- Ruling: Ruled 2026-12-21: unmatched, no fallback, as recommended. DONE in PR #1129: esm-libraries-spec §4.7.1 step 3's translation bullet says so. All five bindings and the Lean adapter already behaved this way (`Esm.Coupling.Compose.findMatchWith`); the shared flatten case `operator_compose_translate_target_without_equation` (fixture `tests/coupling/compose_translate_target_without_equation.esm`, run by the five bindings and the Lean conformance script) pins it: `B.x` translates to the parameter `A.k`, stays unmatched, and is not merged into `A.x`.
## Q-144 esm-spec.md §10.2: which spellings of the placeholder a `translate` value may use
- Clauses: `spec.10.2.translate-var-redundant`, `spec.10.2.translate-bare-scoped-equivalent`
- Phase: 5
- Found by: hollow-proof review of PR #1122
- Problem: §10.2 calls a `translate` value of `_var` or `B._var` redundant. The Lean model's `isPlaceholder` (and so the adapter) accepts any value ending in `._var`, including `A._var` or `Other._var`, and drops it as redundant.
- Readings: (a) only `_var` and `B._var` are the placeholder; any other `X._var` is an ordinary name (and so unresolved, since `_var` is reserved); (b) any `X._var` is the placeholder (as now).
- Recommendation: (a). `A._var` names nothing, and silently dropping it hides the mistake.

- Ruling: Ruled 2026-12-21: only `_var` and `B._var` (B = `systems[1]`), as recommended. DONE in PR #1129: esm-spec §10.2 and esm-libraries-spec §4.7.1 step 2 name the two spellings and say any other `X._var` is an ordinary scoped reference that names no variable. Lean `Compose.isPlaceholder` now takes `B` and is exactly these two, and `qualify` exempts only the bare `_var`; the statements that mentioned the old `isPlaceholder` are retired and restated (see `formal/properties/coupling.json`). The five bindings' translate-endpoint qualifiers drop their redundant `._var` suffix test; no binding dropped an `X._var` value, so their behaviour does not change. No document is newly refused: an `X._var` value enters the translate map as an ordinary name and, like any translate endpoint that names nothing, matches nothing. Open: no binding or the Lean adapter refuses an unresolved translate endpoint at all, although `tests/invalid/expected_errors.json` pins `unresolved_scoped_ref` for one in three fixtures (reported to the coordinator, not filed).
## Q-145 esm-libraries-spec §4.7.1: does the plan run before or after placeholder expansion?
- Clauses: `spec.10.2.translate-var-redundant`, `spec.10.2.translate-bare-scoped-equivalent`
- Phase: 5
- Found by: hollow-proof review of PR #1122
- Problem: §4.7.1 lists the `translate` match (step 2) before placeholder expansion (step 3). The Lean adapter, like Python, expands `_var` first and then plans the matches over the expanded equations, so a cloned `_var` equation can match by translation. Under the written order the clones would exist only after matching was decided.
- Readings: (a) expand, then match (as the bindings do), and renumber the steps; (b) match, then expand, as written.
- Recommendation: (a): it is what every binding does, and under (b) a clone has no match decision at all.

- Ruling: Ruled 2026-12-21: expand, then match, as recommended. DONE in PR #1129: esm-libraries-spec §4.7.1 step 3 is now "Expand placeholders, then match equations", placeholder expansion is its first bullet, and step 2's redundancy paragraph, which required translation on B's dependent variable as authored, before expansion, now says the opposite: a clone is a direct match, and a direct match takes precedence over a translation. Steps are not renumbered. The bindings and Lean already expanded first.
## Q-146 esm-spec.md §10.2: what "the same flattened system" means for two `translate` maps
- Clauses: `spec.10.2.translate-var-redundant`, `spec.10.2.translate-bare-scoped-equivalent`
- Phase: 5
- Found by: hollow-proof review of PR #1122
- Problem: §10.2 says writing an endpoint bare or scoped, or adding a `_var` value, yields "the same flattened system", but the flattened output also carries `metadata.coupling_rules`, which prints the rule as authored, so the two outputs differ there.
- Ruling: Ruled 2026-12-21: the same equations and declarations; `metadata.coupling_rules` keeps the authored spelling and is excluded. DONE in PR #1129: §10.2 says so; `Compose.compose_of_plan` proves the merged equations depend on `translate` only through the plan, and the adapter merges through `Compose.composeTables`, proven equal to `compose` (`composeTables_eq_compose`); the declarations the adapter derives from the merge (`retarget`) are read from the code, not proved; the Lean conformance scorer compares the whole flattened output except `metadata.coupling_rules`.

## Q-147 esm-spec.md §10.10.2: is a bare `translate` endpoint in a coupling library a role occurrence?
- Clauses: `spec.10.9.coupling-library-payload`
- Phase: 5
- Found by: hollow-proof review of PR #1122
- Problem: The §10.10.2 table lists "each key and each value" of `translate` as an occurrence site. But §10.2 lets an endpoint be bare, relative to `systems[0]` or `systems[1]`, and a bare endpoint (`"O3"`, or the placeholder `_var`) has no top-level system segment. Read literally, a library with `"translate": {"O3": "ozone"}` is refused with `coupling_edge_unknown_role`, since `O3` is not a role. The same holds for `_var` on the left of an event affect.
- What the adapter does now: a bare `translate` endpoint and `_var` anywhere are not occurrence sites: they are neither checked against the roles nor substituted, and only scoped endpoints are. `formal/scripts/test_coupling_libraries.py` checks that such an import flattens like its inline form.
- Readings: (a) as the adapter: the table's "each key and each value" means the top-level segment of each scoped one; (b) literal: a library must write every endpoint scoped.
- Recommendation: (a), with the table row reworded to "the top-level segment of each scoped key and value".

- Ruling: Ruled 2026-12-21: scoped endpoints only, as recommended. DONE in PR #1129: the esm-spec §10.10.2 table rows for `translate` and for affect left sides say only the top-level segment of a scoped key, value or left side is an occurrence, and a paragraph after the table says a bare name (a `translate` endpoint, `_var`, a bare Expression operand or affect left side) is neither checked against the roles, counted as a use, nor rewritten. The Lean adapter already treated bare translate endpoints and expression operands this way; it now treats a bare affect left side the same. All five bindings now agree. Before this change Python, TypeScript and Go refused a bare translate endpoint with `coupling_edge_unknown_role`. Pinned by the shared pass fixtures `tests/coupling_libraries/lib_bare_translate.esm`, `assembly_bare_translate.esm` and `assembly_bare_translate_inline.esm` (import and inline flatten alike) and `formal/scripts/test_coupling_libraries.py`.
## Q-148 esm-spec.md §10.3, esm-libraries-spec §4.7.2: a `replacement` onto an unknown defined only implicitly
- Clauses: `spec.10.3.replacement-needs-algebraic-table`, `spec.10.3.replacement-not-algebraic`
- Phase: 5
- Found by: review of PR #1129
- Problem: Under the Q-141 ruling, `replacement` makes the last bare `to ~ g` equation `to ~ e`, and gives an unknown with no such equation a new `to ~ e`. An unknown can also be fixed by an implicit equation that is not a bare definition, such as `0 ~ f(to)` or `g(to) ~ h(to)`. Such an unknown has no tendency and no bare definition, so it gets `to ~ e` and keeps its implicit equation: the flattened system has one equation more than it has unknowns (CONFORMANCE §5.52), and `to` is defined twice.
- What the adapter does now: as the bindings: it adds `to ~ e` and leaves the implicit equation in place. No fixture covers the case.
- Readings: (a) as now: add `to ~ e`, and let the equation-count check refuse the result later, if it runs; (b) refuse with `couple_replacement_not_algebraic` when `to` appears in any equation other than a bare definition `to ~ …` that determines it (an unknown whose value comes from an implicit equation is not an algebraic definition a connector can replace); (c) replace the implicit equation by `to ~ e`.
- Recommendation: (b), as the reviewer suggests: refuse whenever the unknown has any defining equation other than a bare definition. Reading (c) needs a rule for which implicit equation defines `to`, which the format does not have.

- Ruling: Ruled 2026-12-21: refuse with `couple_replacement_not_algebraic` when `to` occurs anywhere, on either side, in an implicit equation of the pool the connector acts on. An implicit equation is one whose left-hand side is not a bare name, `D(…)`, `ic(…)`, an `index(…)` element or a `faq` definition (the ruling's crisp candidate). DONE in PR #1129: esm-spec §10.3, the esm-libraries-spec §4.7.2 paragraph and error table, and the §4.7.5 provenance row say so. The ruling listed `D(name)`; the text says `D(…)`, so `D` of an indexed element is also a tendency, not an implicit equation (otherwise any unknown an arrayed tendency reads would refuse a replacement). Lean: `Ops.implicitMention`, `replacement_refused_iff_implicit` (property `P-couple-replacement-refused-iff-implicit`, which replaces the Q-141 statement before it shipped); the adapter's instance tests the left side's `op` and the names on both sides, and `coupleOps_implicitMention` (property `P-couple-implicit-mention-adapter`) proves that it is exactly this test. All five bindings implement it; refusal fixture `tests/coupling/couple_replacement_implicit.esm` (`Atm.c` fixed only by `0 ~ c - k`).
## Q-154 esm-spec.md §10.2: a `translate` endpoint that names no variable
- Clauses: `spec.10.2.translate-endpoint-names-variable`, `spec.10.2.translate-var-redundant`
- Phase: 5
- Found by: implementing the Q-144 ruling in PR #1129
- Problem: Neither the Lean adapter nor any binding refused a `translate` key or value that names no declared variable, a misspelling say. The entry was inert: it matched nothing, so the composition silently lost the mapping its author wrote. Three `tests/invalid` fixtures nonetheless expected `unresolved_scoped_ref` for such an endpoint. After Q-144, an `X._var` value other than `_var` and `B._var` is such an endpoint too.
- Readings: (a) refuse with `unresolved_scoped_ref`, at validation and at flatten; (b) leave it inert.
- Recommendation: (a).
- Ruling: Ruled 2026-12-21: refuse, (a). DONE in PR #1129: esm-spec §10.2 "Every endpoint names a variable" and esm-libraries-spec §4.7.1 step 2 say that, once qualified, each key and value names a variable a component declares, the only exemption being a value of `_var` or `B._var`, and that any other endpoint is `unresolved_scoped_ref` naming it, by validation and by flatten. The Lean adapter (`applyCompose`, which also accepts an endpoint an earlier merge renamed away) and all five bindings implement it. In a coupling library validated on its own, resolution stays suspended (§10.9); flatten checks the substituted endpoints after `coupling_import`. Corpus: `tests/invalid/scoped_reference_resolution_errors.esm` and `comprehensive_coupling_resolution_errors.esm` now carry a refused endpoint (the latter's value objects were respelled from the schema-invalid `target` to `var`); `bare_reference_errors.esm` no longer expects one, since its bare key resolves and §10.2 admits it. Three valid fixtures had translate entries onto undeclared names, which had never done anything, and they were removed (`operator_compose_resolution_fixtures.esm` entries 2 and 3, `multi_step_coupling_chains_fixtures.esm` entry 3); `coupling_resolution_edge_cases.esm`'s edge case 7 (a translation onto a non-existent variable) moved to its own refusal fixture, `tests/coupling/compose_translate_endpoint_unresolved.esm`, so that the catalogue keeps a single refusal (its edge case 10) and no binding's check order decides which one is reported. Lean check: `check_translate_endpoints` in `scripts/run-lean-flatten-conformance.py`. Rust flatten no longer accepts a translate value object keyed `to` or `target`: the schema allows only `var`.

## Q-149 esm-spec.md §4.9.4: counting an arrayed unknown in the flatten-time balance
- Clauses: `spec.4.9.4.init-equations-separate-balance`
- Phase: 5
- Found by: the Q-134 work, counting the validate-time rule over the corpus
- Problem: §4.9.4 counts equations against unknowns. An arrayed unknown is often written by several region equations (an interior stencil and one equation per boundary), so one unknown has three equations: `tests/fixtures/faq/03_1d_stencil_mass_conservation.esm` (1 unknown, 3 equations), `04_weno_wide_stencil.esm`, `18_interface_bc_2domain.esm` and seven more have more equations than unknowns, and Python's `validate()` reports `03_1d_stencil_mass_conservation.esm` unbalanced today, yet these fixtures are simulated. Nothing says whether the count is per equation, per element or per region cover.
- Readings: (a) per element: each equation counts the elements its left-hand side covers and each unknown its extent, which needs shapes at validate; (b) per unknown: an arrayed unknown balances when its equations' regions cover it exactly once; (c) leave arrays out of the count.
- Recommendation: (b), checked at flatten where shapes are known. Until ruled, the flatten-time count applies only to systems whose unknowns are all scalars (esm-spec §4.9.4 says so), and the validate-time count is unchanged. The Go and TypeScript work found that the `tests/fixtures/faq/*` documents write their arrays element by element without declaring a `shape`, so §4.9.4 counts an unknown as arrayed when it has a shape, was lifted, or is written by an `index` or `faq` left-hand side.
- Ruling: (b), 2026-12-21. An arrayed unknown balances when its equations' left-hand regions cover its index space exactly once, checked at flatten; at validate its equations count as one. DONE in PR #1130: esm-spec §4.9.4 item 2 (the regions a left-hand side writes, the index space, gap and overlap refused with `equation_count_mismatch`, unanalysable regions not checked, the cost rule) and item 1; all five bindings; `tests/conformance/array_region_cover/` (an exact cover that flattens, a gap and an overlap refused, pinned in the flatten corpus's refusals). Amended 2026-12-23: a stepped range `[start, step, stop]` is analysed too. Its bounds and step are constants, so the elements it writes are known, and a gap or an overlap in stepped regions is refused like one in unit-step regions; before, Python and Rust silently kept the last of two overlapping derivative equations. Ragged `of` ranges and other subscripts stay unanalysed. The amendment is in esm-spec §4.9.4, all five bindings, `Esm/Flatten/Regions.lean` and the three `cover_stepped_*` fixtures.

## Q-150 esm-spec.md §4.6, §6.3.2: in which scope are update expressions and bounds read?
- Clauses: `spec.4.6.scoped-ref-walk-every-segment`
- Phase: 5
- Found by: the hollow-proof review of PR #1121
- Problem: the namespacing model (`Esm/Flatten/Namespacing.lean`) resolves a variable's `update` expressions and its `lb`/`ub` references in the scope of the component that declares the variable, by the same rule as that component's equations. §4.6 (as ruled in Q-132) speaks of references written in a component's equations only; §6.3.2 says a bound may be a reference to another variable, and §5.4 does not say where an update expression's names are looked up.
- Readings: (a) in the declaring component's scope, like its equations (what the model does); (b) from the top level.
- Recommendation: (a), and extend the §4.6 paragraph to every expression a component carries. Not decided here.
- Ruling: (a), 2026-12-21. DONE in PR #1130: the §4.6 paragraph "References inside a component" now covers every expression a component carries (equations, `update` fields, `lb`/`ub`, events, `guesses`), each read in the scope of the component that carries it; §6.3.2's reference form and the two passages (§4.8.4, §4.9.6) that still described an own-names-then-top-level precedence now point to it. The bindings were checked for agreement in the same PR.

## Q-151 esm-spec.md §6.3.2: is a reference-form bound an expression?
- Clauses: `spec.4.6.scoped-ref-walk-every-segment`
- Phase: 5
- Found by: the hollow-proof review of PR #1121
- Problem: the namespacing model carries `lb`/`ub` as terms of the same expression type as equation sides, so a bound may in the model be any expression. §6.3.2 allows a number or a reference to another variable, nothing else; §4.9.5's table lists the reference form as "a name, not an Expression".
- Readings: (a) a bound is a number or a single name, and the model should restrict it; (b) a bound may be an expression.
- Recommendation: (a). The flatten properties hold for the wider model, so restricting it changes no proof; the question is what the model claims to cover. Not decided here.
- Ruling: (b), 2026-12-21: a bound MAY be any expression. DONE in PR #1130: esm-spec §6.3.2 (expression form; validity rules 1 to 3 apply to every reference inside it; round-trip; flatten renaming), the §4.9.5 table row, `$defs/VariableBound` in the schema, all five bindings' load, validate, flatten and round-trip, `tests/valid/variable_bound_expression.esm`. The Lean model already carries bounds as terms; its documentation now says it covers expression bounds. DONE in PR #1130 as well (version floor, user ruling of a minor bump): esm 2.7.0. A file declaring less that writes a bound in the expression form is refused at load with `variable_bounds_version_too_old`, each file judged by its own version (esm-spec §6.3.2, "Version gate"; `tests/invalid/variable_bound_expression_version_too_old.esm`), and saving a document that carries one raises its version to 2.7.0 (the §4.7 save-time floors table), in all five bindings.

## Q-152 esm-spec.md §4.9.1: may a walked key be empty?
- Clauses: `spec.4.9.1.3.walked-maps`
- Phase: 5
- Found by: the hollow-proof review of PR #1121 (the flatten adapter's error code branched on an empty owner)
- Problem: `$defs/ComponentKey` allowed the empty string and nothing in §4.9.1 forbade it, yet an empty segment cannot be written in a scoped reference that starts or ends with it.
- Ruling: Editorial (2026-12-21, for the PR #1121 review): such a key MUST NOT be empty. DONE in PR #1121: esm-spec §4.9.1.6 and the code `empty_declaration_key`, `minLength: 1` on `$defs/ComponentKey`, all five bindings and the Lean adapter, `tests/invalid/empty_declaration_key.esm`.

## Q-153 esm-spec.md §4.9.4: coupled fixtures the flatten-time balance now refuses, and which coupling entries exempt a model at validate
- Clauses: `spec.4.9.4.flatten-refuses-imbalance`
- Phase: 5
- Found by: the five bindings' corpus sweeps after the Q-134 ruling
- Problem: validate skips a model that a coupling entry names, so several documents that validated cleanly are refused at flatten once the whole system is counted. `tests/valid/scoped_refs_coupling.esm` and `tests/coupling/complete_coupling_types.esm` were fixed in this PR (five dangling unknowns became parameters; `EmissionSources` declares the `NO` it integrates), and the corpus case `couple_multiplicative_tendency_first` was removed because it pinned a doubly-defined unknown (CONFORMANCE §5.52). Four documents outside `tests/valid` are still refused and were not edited: `tests/coupling/couple_examples.esm` (2 equations for 3 unknowns; `FluidFlow.pressure` has none), `tests/scoping/deep_nesting_scoped_references.esm` (4 for 8), `tests/scoping/nested_subsystems.esm` (7 for 6; `Turbulence` writes `D(u)` for an undeclared `u`) and `tests/scoping/scoped_reference_resolution.esm` (8 for 7). The template fixtures `expression_templates/fixpoint_nested_deriv` and `godunov_beats_inner_deriv` were already unbalanced at validate. Separately, only `systems`, `from` and `to` exempt a model at validate; nothing says whether a `coupling_import` `bind`, a `callback`, an `operator_apply` or an event target does too.
- Readings: fix each document's model (declare the missing equations or turn the dangling unknowns into parameters), or mark them as documents a flatten refuses; for the exemption, (a) only the three fields, (b) every coupling entry that names a component.
- Recommendation: fix the four documents in a fixture-only follow-up (they are scoping and coupling examples whose point is not the dangling unknowns), and (a) for the exemption until a document needs more.
- Ruling: fix the four documents, and only `systems`, `from` and `to` exempt a model at validate (2026-12-21). DONE in PR #1130: `couple_examples.esm` (`FluidFlow.pressure` is a parameter, a prescribed field), `deep_nesting_scoped_references.esm` (the four states with only an `ic` now have `D(x) ~ 0` equations, written with scoped left-hand sides from the top-level models), `nested_subsystems.esm` and `scoped_reference_resolution.esm` (`Turbulence` declares the `u` it writes; in the second, the additive `variable_map` now targets a new parameter `BiosphereModel.carbon_input` that the `carbon_pool` equation reads, since a `variable_map` replaces a parameter). esm-spec §4.9.4 item 1 says only those three fields exempt a model.

## Q-82 CONFORMANCE_SPEC.md §5.18.1: index extent below 2 24
- Clauses: `conf.5.18.1.index-extent-below-2-24`
- Phase: 7
- Found by: inventory
- Problem: Rejecting extents above 2^24 does not ensure index arithmetic stays exact: a flat-offset subscript such as layer · N_C + c (used in §5.5.7) can exceed 2^24 with every extent below it; and the sentence is unconditional, so it reads as also rejecting such extents in Float64 documents.
- Ruling: Ruled 2026-12-16: under Float32, refuse (`float32_unsupported`, naming the expression) any index expression whose build-time interval range reaches 2^24; keep the extent cap as the simplest case; the sentence gains "Under `"Float32"`". Rust gets a range pass and one fixture. DONE in the join-key rulings PR: §5.18.1 rewritten; Rust bounds every `index` subscript by interval arithmetic under Float32, pinned by `f32_flat_offset_subscript.esm`. Follow-up ruling 2026-12-16: the bound applies wherever a subscript is evaluated in binary32, not only under a document-wide `"Float32"`. DONE in the Float32 reach follow-up: §5.18.1 says the subscript's precision is the one §11.3.1 infers; Rust checks each equation at the precision of the variable it defines, re-armed at every marked precision boundary, pinned by `f32_per_variable_offset_subscript.esm` (a binary64 document, a `"Float32"` variable's offset subscript refused).

## Q-83 CONFORMANCE_SPEC.md §5.18.2a: no override matches document
- Clauses: `conf.5.18.2a.no-override-matches-document`
- Phase: 7
- Found by: inventory
- Problem: 'On the same code path' is an implementation constraint with no observable meaning; only the bit-for-bit part can be stated as a property.
- Ruling: Editorial (2026-12-16): §5.18.2a now requires only the observable part, "bit for bit"; running the document through the same path as before the field existed is a parenthetical note on how to keep it true. DONE in this PR.

## Q-84 CONFORMANCE_SPEC.md §5.18.2b: no binary32 evaluator refuses
- Clauses: `conf.5.18.2b.no-binary32-evaluator-refuses`
- Phase: 7
- Found by: inventory
- Problem: Says Julia and Python refuse such variables, but §5.18.4 says 'Julia, Python, Go and TypeScript ignore element_type'; the two statements of the bindings' current behaviour contradict each other (and §5.18.2b point 1 binds Go/TS to write and preserve the field, which 'ignore' also contradicts).
- Ruling: Editorial (2026-12-16): §5.18.4's "Julia, Python, Go and TypeScript ignore `element_type`" was stale. It now says Julia and Python refuse a build that needs binary32 evaluation (`float32_unsupported`) and Go and TypeScript carry and re-emit the field, matching §5.18.2b. DONE in this PR.

## Q-85 CONFORMANCE_SPEC.md §5.49.1: refusals
- Clauses: `conf.5.49.1.refusals`
- Phase: 7
- Found by: inventory
- Problem: The text says 'Seven fixtures' but enumerates eight: empty, reversed, conversion-only reversal, 02-30, 02-29 in 2100, unreadable origin, null origin, and the 1.2.0 document.
- Ruling: Editorial (2026-12-16): "Seven fixtures" is now "Eight fixtures" (the manifest has eight refusals), and §5.49.2's "Five further fixtures", which listed six, is now "Six further fixtures". DONE in this PR.

## Q-86 CONFORMANCE_SPEC.md §5.5.8: key comparison exact
- Clauses: `conf.5.5.8.key-comparison-exact`
- Phase: 7
- Found by: inventory
- Problem: Contradicts §5.18.1's table, which says 'every arithmetic, comparison and logical operator' has its operands narrowed to binary32 under "Float32"; §5.18.2a's comparison rule exempts only operands declared binary64, not a lowered join predicate over keys in a document-wide Float32 model.
- Ruling: Ruled 2026-12-16 (with Q-87): refuse a binary32 `join.on` key column (or `==`/`!=` operand variable) whose build-time values are not all exactly representable in binary32, extending esm-spec §11.3.3 P8 (reuse `key_precision_unspecified` or add `key_precision_insufficient`), naming the column. Rust gets a build check and one fixture. DONE in the join-key rulings PR: esm-spec §11.3.3 P8 extended with `key_precision_insufficient` (§9.6.6, registered in all five bindings); Rust refuses at problem build, pinned by `f32_key_not_representable.esm`. Follow-up ruling 2026-12-16: match key columns by fully scoped name only, and cover a variable that reaches the comparison through arithmetic. DONE in the Float32 reach follow-up: P8 defines the reach (a `join.on` column, or any variable read in an `==`/`!=` operand outside a nested comparison or logical operator and outside names the operand binds) and the fully scoped matching; Rust resolves host keys by the build's key rule and source data by fully scoped name, pinned by `f32_key_through_arithmetic.esm` (`(sccA + 0) == sccB` refused) and `f32_key_name_in_other_model.esm` (a same-named non-key in another model builds).

## Q-87 CONFORMANCE_SPEC.md §5.5.8: same lowering same check
- Clauses: `conf.5.5.8.same-lowering-same-check`
- Phase: 7
- Found by: inventory
- Problem: 'Check the same thing' has no stated referent (mark the comparison binary64? verify it at build?), and the follow-on conformance condition ('exactly when that precision separates its key values') depends on the data, so the clause cannot be stated precisely.
- Ruling: Ruled 2026-12-16: with Q-86. The sentence becomes: a binding that lowers `join.on` to a predicate MUST evaluate it exactly over the key values whatever precision context it is built in, and a key binary32 cannot represent is refused before evaluation (esm-spec §11.3.3). DONE in the join-key rulings PR: the §5.5.8 sentence replaced with the option-1 wording, and the esm-spec §11.3.1 sentence fixed.

## Q-88 esm-spec.md §11.3.1: mixed element type
- Clauses: `spec.11.3.1.mixed-element-type`
- Phase: 7
- Found by: inventory
- Problem: Operands are arbitrary sub-expressions whose precision is inferred from leaves, not necessarily variables, so 'naming both variables' is undefined when an operand is compound or when several variables of each precision feed it.
- Ruling: Editorial (2026-12-16): both documents now require `mixed_element_type` to name the operator (or the equation), both element types, and for each type one variable that supplies it. If an equation side uses the document default because no variable supplies its precision, Rust identifies the side and its element type, which suffices. DONE in this PR.

## Q-90 CONFORMANCE_SPEC.md §5.24.1: selectivity exact comparison
- Clauses: `conf.5.24.1.selectivity-exact-comparison`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: This MUST (and the tie-break MUST after it) sits inside an estimate the section calls 'explicitly NOT normative' that a binding 'MAY' replace or omit, and since the result cannot depend on the driver choice, a violation is unobservable; also the justification that a float division rounds 'differently in different languages' is doubtful, as IEEE-754 division is correctly rounded and gives identical results for identical binary64 inputs in every conforming language.
- Ruling: Editorial (2026-12-16): the two MUSTs are now conditional on using the estimate ("A binding that uses this estimate MUST compare it exactly", "… MUST also break ties on document position"), and the rationale no longer claims float division rounds differently in different languages: two distinct fractions can round to the same binary64 value. DONE in this PR.

## Q-91 CONFORMANCE_SPEC.md §5.24.2: both contracted driver intersects
- Clauses: `conf.5.24.2.both-contracted-driver-intersects`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: A MUST inside a SHOULD-level optimisation whose violation the section says cannot change any result (the lowered filter still decides every leaf), so it is not observable and reads as a SHOULD.
- Ruling: Editorial (2026-12-16): "it MUST then intersect" is now "it SHOULD then intersect"; not intersecting only enumerates more leaves, which the lowered filter still decides. The inventory clause `conf.5.24.2.both-contracted-driver-intersects` is removed, since the sentence no longer carries a MUST. DONE in this PR.

## Q-92 CONFORMANCE_SPEC.md §5.27: scope not mode switch
- Clauses: `conf.5.27.scope-not-mode-switch`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: This normative paragraph is placed in the middle of the binding table (between the Julia and Python rows) and names only Julia functions, so it is unclear whether it binds every binding or is a Julia-specific note; it also breaks the Markdown table.
- Ruling: Editorial (2026-12-16): the paragraph moved below the Binding/How table, unchanged except "For example, Julia's `_materialized_obs_scope` takes …" and a parenthetical that it is a performance rule (the values are the same either way). DONE in this PR.

## Q-93 CONFORMANCE_SPEC.md §5.5.6: three shapes driven
- Clauses: `conf.5.5.6.three-shapes-driven`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: The permitted fallback example ('a faq with additional contracted axes beside two contracted gated ones') is inside the first mandatory shape ('both gated symbols contracted ⇒ drive from the sorted candidate PAIRS, then take the cartesian product with any ungated ranges'); and driving pairs first then ungated ranges is not the full product's relative order when an ungated axis precedes the gated ones, so the 'same relative order' claim fails for that shape.
- Ruling: Editorial (2026-12-16): when the two gated axes are the node's only contracted axes, visit candidate pairs in the full product's fold order. With additional contracted axes, a driver walks the ranges in their usual order and restricts the later gated axis to the earlier one's partners, as Rust already does. This shape retains the full-product fallback while Python's scalar path relies on it. DONE in this PR.

## Q-94 CONFORMANCE_SPEC.md §7.1.2: schema errors pinned
- Clauses: `conf.7.1.2.schema-errors-pinned`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: Schema pins are {path, message, keyword} triples, so they pin message prose, which contradicts §5.19.5's 'What is pinned is the (code, path) pair, and NOT the diagnostic prose' and is fragile across validator libraries whose messages differ.
- Ruling: Editorial (2026-12-16): §7.1.2 now says `(keyword, path)` is the claim of a schema pin and `message` is never compared, and the harness sentence compares `(code, path)` pairs (structural) and `(keyword, path)` pairs (schema), which is what `scripts/compare-conformance-outputs.py` does. DONE in this PR.

## Q-95 esm-spec.md §8.9.1: unknown reader option
- Clauses: `spec.8.9.1.unknown-reader-option`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: Validity then depends on which format reader a binding binds, so the same document can be valid in one binding and invalid in another; no diagnostic code is named.
- Ruling: Editorial (2026-12-16): partly a misreading: the clause concerns the bound reader, so it is an ingest-time error, not a validation verdict. §8.9.1 now says the error is raised when the source is bound to its reader (the reader's own diagnostic; EarthSciIO's registry error), not by validation. No spec-level code is added. DONE in this PR.

## Q-96 esm-spec.md §9.6.1: param name author collision
- Clauses: `spec.9.6.1.param-name-author-collision`
- Phase: none (out_of_scope)
- Found by: inventory
- Problem: Phrased as an author MUST NOT, yet the same sentence requires bindings to accept and substitute such a body; a violating document is not rejected by anything, so this behaves as a SHOULD and a document can be non-conforming while every conforming tool accepts it.
- Ruling: Editorial (2026-12-16): "an author MUST NOT" is now "an author SHOULD NOT", because the same sentence requires every tool to accept and substitute such a body. The inventory clause `spec.9.6.1.param-name-author-collision` is removed, since the sentence no longer carries its MUST; `spec.9.6.1.param-shadows-literal-substitute` still covers "MUST still substitute". DONE in this PR.

## Q-97 esm-spec.md §9.2: interp endpoint and alternative-cell claims (editorial)
- Clauses: `spec.9.2.interp-fma-tolerance`
- Phase: 1
- Found by: phase-1 formalization (`Esm.Closed.Rounding.blend64_w_one_refuted`)
- Problem: §9.2 claimed `w = 1 ⇒ result = tᵢ₊₁` and that bilinear's alternative cell `i = k − 1` is bit-identical to the pinned `i = k`. In binary64 `1 ⊕ (1 ⊗ (2⁻⁶⁰ ⊖ 1)) = 0`, refuting both. Also: the "equivalent formulation" of the bilinear cell via `interp.searchsorted` picks `k − 1` at an interior knot; the linear composition rationale clamped the index but not the weight, so it extrapolated; `w = 0` exactness needs `tᵢ₊₁` finite; the `interp.searchsorted` row said `(1..N)` where it returns `1..N+1`.
- Ruling: Editorial (2026-10-26): text corrected to the proven facts (exact at `w = 0` for finite `tᵢ₊₁`; at `w = 1` exact under Sterbenz, else within 3/2 ulp; alternative cell equal over ℝ only; searchsorted formulation marked not equivalent; rationale clamps `x`; return range `1..N+1`).

## Q-98 esm-spec.md §9.5.3: nearest is decided on binary64 differences, not exact distance
- Clauses: `spec.9.5.table-lookup-bit-equivalent`
- Phase: 1
- Found by: phase-1 formalization (`nearest64_not_exact`, `nearest64_spec`)
- Problem: Ruling Q-13 says "true nearest knot". The §9.5.3 lowering written for it decides on the binary64 differences `A[hi] − x` and `x − A[lo]`. On axis `[−1, 1]` with `x = 2⁻⁶⁰` both round to `1.0`, so it returns the lower knot although the upper is nearer. Proven: it is otherwise exact, it errs only toward the lower knot, and only when the exact distances differ by at most `ulp(x − A[lo])`. Fixture `q_rounding_tie` pins the binary64 answer.
- Ruling: Keep the binary64 comparison as the definition (2026-10-26): nearest is decided on the two rounded differences; amends Q-13. The spec states the proven bound (it can err only toward the lower knot, and only when the exact distances differ by at most ulp(x − A[lo])).

## Q-99 esm-spec.md §9.2: julian_day before −4800-03-01
- Clauses: `spec.9.2.datetime-exact-integer`
- Phase: 1
- Found by: phase-1 formalization (`julianDay_ne_standard`)
- Problem: §9.2 names Fliegel–van Flandern with truncating division as the reference computation and the standard Julian Date (JD 0 at noon, 4713 BC Jan 1) as the convention. They agree from −4800-03-01 on and disagree by −2 to +1 days on most earlier dates (FvF is 1 day ahead on −4800-02-29). Python, Go, Julia and Rust use FvF; TypeScript the standard JD. No fixture pins a date before −4800-03-01.
- Ruling: The standard Julian Date everywhere (2026-10-26; the user chose the more scientifically accurate of the two): julian_day = t/86400 + 2440587.5 for every t. Fliegel–van Flandern becomes an informative note valid from −4800-03-01. Python, Go, Julia and Rust change for dates before −4800-03-01; fixtures there.

## Q-100 esm-spec.md §9.2: datetime of a non-finite t
- Clauses: `spec.9.2.datetime-exact-integer`
- Phase: 1
- Found by: phase-1 formalization
- Problem: No result or diagnostic is given for a NaN or ±Inf `t_utc`.
- Ruling: Raise closed_function_overflow (2026-10-26) for a NaN or ±Inf t in every datetime.* function; fixtures and a guard per binding.

## Q-101 esm-spec.md §9.2: datetime fields when the year overflows
- Clauses: `spec.9.2.datetime-exact-integer`
- Phase: 1
- Found by: phase-1 binding work
- Problem: "If a result would overflow" — only `year` can leave Int32. It is unspecified whether `month`, `day`, `hour`, … raise `closed_function_overflow` too for such a `t`. Go raises for |t| ≥ 2⁶²; the others return deterministic values.
- Ruling: All fields raise (2026-10-26): every datetime.* function raises closed_function_overflow when the year of t is outside Int32.

## Q-102 esm-spec.md §9.2: single floor-divmod "zero drift" (editorial)
- Clauses: `spec.9.2.datetime-exact-integer`
- Phase: 1
- Found by: phase-1 formalization (`fSecondOfDay_ne`)
- Problem: "A single floor-divmod gives zero drift on the integer outputs" is false for a binary64 floor-divmod: at `t = −1 − 2⁻⁵²`, `86400 ⊕ t` rounds to 86399.
- Ruling: Editorial (2026-10-26): the Q-3 text defines the day number and time of day exactly, as real numbers; reproducer `tests/closed_functions/datetime/second/expected.json` scenario `frac_pre_epoch_minute_1969_12_31T23_59_below_ulp`.

## Q-103 esm-spec.md §4.8.1: unit scales with no stated value
- Clauses: `spec.4.8.1.customary-scales-pinned`
- Phase: 1
- Found by: phase-1 formalization
- Problem: `cal`, `kcal`, `ppm`, `ppb` and `ppt` have no stated scale. The model uses cal = 4.184 J and ppt = 10⁻¹² (every binding agrees), but `ppt` reads as parts per trillion or per thousand.
- Ruling: Pin what the bindings do (2026-10-26): cal = 4.184 J (thermochemical), kcal = 4184 J, ppm/ppb/ppt and the v forms = 1e-6/1e-9/1e-12, ppt explicitly parts per trillion.

## Q-104 esm-spec.md §4.8.2: unit-string grammar edge cases
- Clauses: `spec.4.8.2.percent-symbol-token`
- Phase: 1
- Found by: phase-1 formalization (Python compared)
- Problem: Unspecified: (a) a whitespace-only string (Python: dimensionless; model: reject); (b) `m^+2` (Python accepts; model rejects); (c) `01/s` and `1.0/s` — the grammar's atom is literally `'1'`, the prose says "value exactly 1"; (d) whether `%h` is `%`·`h`; (e) whitespace inside a term (`m ^ 2`), accepted by both.
- Ruling: Strict grammar (2026-10-26): (a) a whitespace-only string is rejected (only "" is dimensionless); (b) no `+` sign on exponents; (c) only the literal `1` (`01`, `1.0` are scaling-factor errors); (d) `%h` is `%`·`h`; (e) whitespace is allowed around `^`, `*`, `/`. Python changes for (a)–(c).

## Q-105 esm-spec.md §9.2, §9.5.5: unnamed diagnostic codes and check order
- Clauses: `spec.9.2.searchsorted-xs-monotone`
- Phase: 1
- Found by: phase-1 formalization
- Problem: No code is named for an `interp.searchsorted` `xs` that is not a rank-1 const array, nor for a function-table axis with fewer than 2 values; the order of the §9.5.5 checks beyond Q-4 is unpinned (the model's order is in `Esm/Closed/Tables.lean`).
- Ruling: (2026-10-26) searchsorted's non-const xs reuses interp_axis_not_const; new code table_axis_too_short; the model's §9.5.5 check order is pinned in the spec. Fixtures; bindings fixed where they differ.

## Q-106 esm-spec.md §9.2, §9.5.5: when closed-function and table checks run
- Clauses: `spec.9.5.5.table-check-order`, `spec.9.2.searchsorted-xs-not-const`
- Phase: 1
- Found by: phase-1 binding work
- Problem: The spec says these errors are raised at load time; every binding raises them at build or evaluation instead, so an unreferenced broken table is never reported and none of these cases can be a `tests/invalid` fixture.
- Ruling: Bindings check at load (2026-10-27): every binding runs the closed-function argument checks and the §9.5.5 table checks in load/`validate()`, for every table whether referenced or not; the cases become `tests/invalid` fixtures.

## Q-107 esm-spec.md §9.5.5: lookup checks relative to the table checks
- Clauses: `spec.9.5.5.table-check-order`
- Phase: 1
- Found by: phase-1 binding work
- Problem: Unpinned whether a `table_lookup`'s own checks (args, axis keys, output) come before or after validating the table it names. The model and Julia check args first; the other four after.
- Ruling: Table checks first (2026-10-27): unknown table, then the ten table checks, then the lookup's args, axis keys and output. Julia and the model change.

## Q-108 esm-spec.md §9.2: empty searchsorted table; wrong-rank interp arrays
- Clauses: `spec.9.2.searchsorted-xs-not-const`
- Phase: 1
- Found by: phase-1 binding work
- Problem: (1) Whether `xs = []` is a valid rank-1 table (Python and the model return 1; TypeScript rejects). (2) The code for a wrong-rank `const` axis or table of `interp.linear`/`interp.bilinear` differs across bindings and the model.
- Ruling: (2026-10-27) (1) `[]` is valid and searchsorted returns 1; (2) a wrong-rank axis or table is `interp_axis_not_const` / `interp_table_not_const`.

## Q-109 esm-spec.md §9.5.1, §9.5.5: infinite table values (editorial)
- Clauses: `spec.9.5.5.table-check-order`
- Phase: 1
- Found by: phase-1 binding work
- Problem: §9.5.1 and the schema require finite values, but the codes only name NaN; bindings differ on infinities in tables built in memory.
- Ruling: Editorial (2026-10-27): a non-finite value (NaN or ±Inf) is reported by `table_axis_nan` / `table_data_nan`; the code descriptions say "not finite".

## Q-110 esm-spec.md §9.2: order of the interp.linear / interp.bilinear argument checks
- Clauses: `spec.9.2.interp-axis-no-nan`
- Phase: 1
- Found by: phase-1 binding work
- Problem: Beyond not-const first and Q-4, the order of too-short, length-mismatch, NaN and non-monotonic differs across bindings.
- Ruling: (2026-10-27) not-const/rank → too short → length mismatch → NaN → non-monotonic (the Lean/Python order).

## Q-111 esm-spec.md §9.2: an empty table for interp.bilinear
- Clauses: `spec.9.2.interp-axis-no-nan`
- Phase: 1
- Found by: phase-1 binding work
- Problem: `[]` as a bilinear table reads as rank 1 (Rust, Lean) or an empty rank-2 table (Go, TypeScript).
- Ruling: (2026-10-27) `[]` is rank 1, so `interp_table_not_const` (Q-108's wrong-rank rule).

## Q-112 esm-spec.md §9.2, §9.5.2: the remaining static checks run at load
- Clauses: `spec.9.5.5.table-check-order`
- Phase: 1
- Found by: phase-1 binding work
- Problem: After Q-106, a `table_lookup`'s own checks (unknown table, non-empty args, axis keys, output) and `interp.*` arity still run at lowering/evaluation in most bindings.
- Ruling: (2026-10-27) Both move to load and `validate()`, like Q-106; they become `tests/invalid` fixtures.

## Q-113 esm-spec.md §9.2, §9.5: editorial consequences of Q-106..Q-112
- Clauses: `spec.9.5.5.table-check-order`
- Phase: 1
- Found by: phase-1 binding work
- Problem: (a) which error a document with several failures reports; (b) an infinite `interp.*` axis entry has no code; (c) a `fn` inside an expression-template body.
- Ruling: Editorial (2026-10-27): (a) tables are checked before `fn` nodes, as all five bindings already do, and the spec says so; (b) a non-finite axis entry is `interp_nan_in_axis` (the Q-109 reading); (c) checked where the template is applied.

## Q-126 esm-spec.md §9.8.4: are the overlap formulas real-valued or a pinned binary64 order?
- Clauses: `spec.9.8.4.overlap-planar-definition`, `spec.9.8.4.overlap-planar-tolerance`, `spec.9.8.4.overlap-spherical-definition`
- Phase: 1 (the §9.8 contracts moved to phase 1 by the phase-5 audit)
- Found by: the phase-5 audit
- Problem: §9.8.1 and §9.8.2 pin "each operation rounded once in that order" for the interpolation and calendar templates; §9.8.4 pins no order for the overlap templates. Its planar on-the-line tolerance is written `1e-12 · L1(b − a) · (L1(p) + L1(q) + L1(a))`, while `lib/geometry.esm` and the model's `planarRef` compute `L1(b − a) · (…) · 1e-12` (comment in `Esm/Closed/Geometry/TemplateAst.lean`), which rounds differently.
- What the bindings do: every binding evaluates the shipped `lib/geometry.esm` template, so they agree with each other and with the model today; no probe distinguishes the readings.
- Readings: (a) the §9.8.4 formulas are real-valued definitions, and the shipped template is one admissible binary64 realization (a binding that spelled them differently would conform); (b) the template's operation order is normative, as in §9.8.1–§9.8.2, and §9.8.4 should say so (and write the tolerance in the template's order).
- Ruling: Ruled 2026-12-19: reading (a), real-valued definitions. DONE: §9.8.4 gains a paragraph saying the overlap formulas fix what is computed, not the binary64 order; the `lib/geometry.esm` bodies are one admissible realization, a binding that evaluates them in another order still conforms, and its areas are held to the geometry tolerance contract of CONFORMANCE_SPEC §5.8 (relative plus absolute band with a sliver floor, §5.8.2), while the candidate pair set and the conservation and partition-of-unity invariants stay exact. The padding clause compares two rings under one realization. The `planarRef` module comment in `Esm/Closed/Geometry/TemplateAst.lean` now says its operation order is the shipped template's, one admissible realization.

## Q-155 esm-spec.md §4.3, §6.3.1; CONFORMANCE_SPEC.md §5.5.6: component-prefixed loop symbols and index sets in the flatten corpus
- Clauses: `spec.4.3.loop-symbol-shadows-declaration`, `conf.5.5.6.no-namespace-loop-symbols`
- Phase: 5
- Found by: modelling array flattening (issue #573)
- Problem: Three goldens of `tests/conformance/flatten/cases.json` prefix names the text leaves bare. (a) `edge_enumeration_area_eff` defines `index(edge_exists, edge) ~ faq{edge}(…)`. §6.3.1 says the right-hand `output_idx` binds the left-hand subscript, and a loop symbol is not namespaced, yet the golden's subscript is `EdgeEnumerationAreaEff.edge` while the right-hand side keeps `edge`. (b) The same case names the index set `faces` in the `faq`'s `args`, and the golden writes `EdgeEnumerationAreaEff.faces`, though an index set is document-scoped. (c) In `advection_reaction_loaded_ic_bc` and `term_provenance_pointwise_lift` an operator `makearray` with no `output_idx` reads `i` free; the golden names the lift's loop `Advection.i`. The first two leave a name the flattened document does not declare.
- What the bindings do: Python, which generates the corpus, prefixes all three. 47 other documents under `tests/` differ from Lean the same way.
- Readings: (a) as the text says: bound subscripts, index-set names and the loops of an operator `makearray` stay bare (what Lean does); (b) as the goldens: they are prefixed, and the text needs an exception for each.
- Recommendation: (a), correcting the corpus and the bindings.
- Ruling: Ruled 2026-12-22: reading (a), the spec text. DONE: Python, Rust, Go and TypeScript leave the three kinds of name as written, and Julia, which already did for undeclared names, now also leaves a left-hand subscript the right-hand side binds when the component declares a variable of that name. The three goldens are regenerated and the Lean runner compares them as they are. A name the document declares as a variable and no enclosing node binds is still prefixed. (a) and (b) were already stated (esm-spec §6.3.1, CONFORMANCE_SPEC §5.5.6); (c) is now stated in esm-spec §4.3.2. The shared case `definition_symbol_shadows_variable` pins (a) with a declared variable of the same name, and (b).

## Q-156 esm-libraries-spec.md §4.7.5: is a composed tendency on a reaction species a conflict?
- Clauses: `spec.10.5.lift-two-grids-refused` (found through its corpus tier; the paragraph has no clause of its own)
- Phase: 5
- Found by: modelling array flattening (issue #573)
- Problem: "Conflict detection" refuses any document in which a species is both the left-hand side of an explicit `D(X, t)` in a model and a participant of a reaction. `tests/valid/advection_reaction_loaded_ic_bc.esm` writes `D(Chemistry.O3) ~ …` in `Advection` and composes `Chemistry` with `Advection` by `operator_compose`, and the flatten corpus pins it as flattening to the sum. `tests/conformance/scaling/fixtures/chemistry_grid/` does the same.
- Readings: (a) literal: such documents are refused, and the fixtures are wrong; (b) an equation whose component an `operator_compose` composes with the species' reaction system is exempt, because the composition sums the two and nothing is shadowed.
- Recommendation: (b), with a sentence in §4.7.5. The Lean adapter takes (b) because the fixtures support it (`checkReactionConflicts`); without the entry the refusal stands.
- Ruling: Editorial (2026-12-22): reading (b), settled from the fixtures. DONE: §4.7.5 exempts a species when one `operator_compose` entry names both the component of the explicit equation and the species' reaction system, the condition under which all five bindings and Lean flatten the document. Julia's check, which exempted any species whose reaction system some `operator_compose` named, now applies the same condition, and `validate` reports the conflict in every binding (`tests/invalid/conflicting_derivative*.esm`).

## Q-160 esm-spec.md §4.3.1.1: does the 64-bit limit apply inside one node of the coefficient walk?
- Clauses: `spec.4.3.1.1.recurrence-coefficient-walk`
- Phase: 3
- Found by: modelling recurrences
- Problem: "So is any coefficient or bound outside the signed 64-bit integer range" speaks of the coefficient and bounds the walk gives a node. It does not say whether a partial sum or product inside one n-ary node counts. In `+(k, −2^62, −2^62, −1, 2^62, 2^62)` the node's bounds are `[−1, −1]` but a left-to-right partial sum is not a 64-bit integer.
- What the bindings do: probed on that sum, Python admits the read at build and Rust rejects it (`recurrence_not_wellfounded`). No fixture distinguishes them.
- Readings: (a) only the node's own coefficient and bounds are checked; (b) every partial result is, in operand order.
- Model: (b).
- Ruling: Ruled 2026-12-22: reading (b), every partial sum and product, in operand order. DONE: §4.3.1.1 says so and names the order as the canonical form's; clause `spec.4.3.1.1.recurrence-walk-partials-fit`. Shared cases `partial_sum_outside_int64`, `partial_sum_in_canonical_order` and `partial_product_outside_int64` in `tests/conformance/recurrence/rejections.json`. The negated operand of a `-` is not a partial result, so subtracting −2^63 is admitted when the difference fits.

## Q-161 esm-spec.md §4.3.1.1: a recurrence axis that does not start at 1, or whose range is not declared
- Clauses: `spec.4.3.1.1.recurrence-rejections-table`
- Phase: 3
- Found by: modelling recurrences
- Problem: The rejections table asks only for a unit-step ascending interval, so an axis over `[2, 5]` is well founded. A self-read `index(V, k − 1)` then names a coordinate of the range, while §4.3.3 makes `index` a one-based position. Read as positions, the cell at `k = 2` is `V[1]`, and `V[k − 1]` at `k = 2` is the cell being written. Separately, §4.3.1 lets an output range be left out and implied by the gathers in the body; the table does not say whether such an axis is resolved.
- What the bindings do: over `[2, 5]` and `[0, 3]` with the base case at the first coordinate, Python's interpreter gives `1, 2, 4, 8`, the coordinate reading, and Rust's native compiler refuses the range. For an omitted range on the recurrence axis both answer `recurrence_not_wellfounded` when the model is built. No fixture covers either.
- Model: as ruled. A frame range off the recurrence axis that is not `1 … n` in steps of one is outside the model and refused as unsupported.
- Ruling: Ruled 2026-12-22: a recurrence axis is a unit-step ascending interval that starts at 1, and every output index of the frame declares its range; otherwise `recurrence_not_wellfounded`, from every validator and every build, for groups too. DONE: §4.3.1.1 *The frame's ranges* and the rejections table; clauses `spec.4.3.1.1.recurrence-frame-ranges-declared` and `spec.4.3.1.1.recurrence-axis-starts-at-one`. The other axes may start elsewhere, as those of any `faq` may: a self-read's index there is the axis's own symbol, so both readings name the written cell. Shared cases `axis_starts_at_two`, `axis_starts_at_zero`, `axis_range_omitted`, `off_axis_range_omitted` and `group_axis_starts_at_two`. The rest of the row, an axis that is ragged, derived or not in steps of one, is also reported by every validator: shared cases `axis_steps_by_two`, `axis_descends`, `axis_is_ragged`, `axis_is_derived` and `group_axis_steps_by_two`, with `[1, 1, n]` accepted.

## Q-162 esm-spec.md §4.3.1.2: which reads make a component a group candidate?
- Clauses: `spec.4.3.1.1.cycle-exemption-gated-on-candidacy`, `conf.5.19.5.exemption-gated-on-candidacy`
- Phase: 3
- Found by: modelling recurrences
- Problem: A component is a candidate when "every edge between two members is carried by at least one `index` read of the member it points to, and at least one of those reads has an index argument that is not a bare name". "Those reads" are the reads between two different members. The `group_same_cell_cycle` case of `rejections.json` has only bare same-cell reads between its members, expects `recurrence_not_wellfounded`, and explains that the group is a candidate because `a` also reads `a[k − 1]`.
- Readings: (a) as written, a self-read does not count, and the case is an `observed_cycle`; (b) any `index` read of a member by a member counts.
- Model: (b), which the fixture requires.
- Ruling: Editorial (2026-12-22): reading (b); the sentence in §4.3.1.2 now counts a member's reads of itself. Settled by the `group_same_cell_cycle` fixture.

## Q-163 esm-spec.md §4.3.1.2: is a peer read with a lag of exactly 0 that is not a bare symbol at the written cell?
- Clauses: `spec.4.3.1.1.recurrence-rejections-table`
- Phase: 3
- Found by: modelling recurrences
- Problem: Rule 1 describes a read at exactly the cell being written as "every index the bare frame symbol of its axis". The rejections table refuses only a peer read "whose lag is neither provably ≥ 1 nor exactly the cell being written". `index(a, k + 0)` and `index(a, k + z)` with `z` ranging over `[0, 0]` have a lag of exactly `[0, 0]` and are not bare symbols.
- What the bindings do: Python and Rust validate both, and Rust evaluates both as reads of the written cell. No fixture covers them.
- Readings: (a) a lag of exactly 0 on every axis is the written cell; (b) only the bare symbol is, perhaps after canonicalization.
- Model: (a). The two agree on every value: the read names the written cell either way.
- Ruling: Editorial (2026-12-22): reading (a); rule 1 of §4.3.1.2 now says a lag of exactly 0 on every axis by the coefficient walk. Fixture `18_recurrence_group_same_cell_spellings` requires it of every build that evaluates groups.

## Q-164 esm-spec.md §4.3, §6.3.1: does a left-hand frame's loop symbol shadow a declared variable on the right-hand side?
- Clauses: `spec.4.3.loop-symbol-shadows-declaration`
- Phase: 5
- Found by: fixing the flattening of definitions written per cell (issue #573)
- Problem: In `faq{k}(index(w, k)) ~ 2 * index(u, k)` the left-hand side's `k` is in scope on the right-hand side: §6.3.1 defines `y[i] ~ f(…)` "with `i` bound by a `faq`". The text does not say what a right-hand `k` is when the component also declares a variable `k`. §4.3 "Shadowing" gives the loop's meaning inside the node's children and says that "outside the binding node the name keeps its ordinary meaning", and the right-hand side is outside the left-hand `faq`.
- What the bindings do: Rust and Python read the loop, so the flattened equation keeps `k`. Julia, TypeScript, Go and Lean read the variable, and write `M.k`. When no variable `k` is declared, all of them keep `k` (the shared case `indexed_definition_loop_symbols`). No shared case declares one.
- Readings: (a) the left-hand frame binds its symbols over the whole equation and shadows a declaration there too; (b) it binds only names the component does not declare.
- Recommendation: (a), so that declaring an unrelated variable never changes what an equation means, and `faq{k}(index(w, k))` means the same `k` on both sides. It needs a sentence in §4.3.
- Ruling: Reading (a) (2026-12-23). DONE: §4.3 binds the left-hand `faq`'s output symbols over the whole equation, and they shadow a declaration there. The form with a `faq` on the left-hand side only is valid with the symbol read anywhere a number may stand (`2*k`, `k*u[k]`), in validation, flattening and evaluation; §6.3.1 no longer reads as requiring a `faq` on both sides. Flatten writes the right-hand side out as `faq{k}(…)` when it reads such a symbol (esm-libraries-spec §4.7.5 step 2). Pinned by `tests/conformance/array_expression_forms` (`left_hand_loop_symbols*`) and the flatten corpus.

## Q-165 esm-spec.md §9.6.11: is an elementwise application in a differential equation's right-hand side lifted?
- Phase: 5
- Found by: comparing the flattened equations of the bindings and Lean over every document under `tests/` (issue #573)
- Problem: The section defines the lift for "the equation `x = rhs`" and a field initial condition, and says a binding "MAY require" that an application sits in "the right-hand side of an equation that defines a variable". It then says "Every binding's flatten MUST therefore write the lift above into the flattened equations themselves", so that the bytes are "the same in every binding". It does not say whether `D(u) ~ half(u)`, with `u` over `[x]`, is lifted.
- What the bindings do: all five leave the equation as written; an application whose body is array arithmetic then still runs, and `D(u) ~ linear(table, axis, u, n)` is refused at build as `faq_bare_array_operand` (checked in Python). Lean lifts it. `tests/conformance/expression_templates/old_names/` shows the difference.
- Readings: (a) the lift covers defining equations and initial conditions only, and an application in a differential equation is written through a variable; (b) the lift covers it too, over the index sets `u` declares.
- Recommendation: (b). The meaning of the application does not depend on the left-hand side, and today a valid application is refused only because of where it stands. (a) needs no binding change, only a change to Lean.
- Ruling: Reading (b) (2026-12-23). DONE: §9.6.11 lifts `D(x) = rhs` over the index sets `x` declares. All five bindings and Lean write the lifted equation, byte for byte (`tests/conformance/flatten_wire/fixtures/derivative_application.esm`), and `D(u) ~ linear(table, axis, u, n)` builds (`array_expression_forms/derivative_elementwise_application`).

## Q-170 esm-spec.md §4.3.4: does an array without index sets broadcast when it is a whole right-hand side?
- Clauses: `spec.4.3.4.whole-rhs-broadcasts-by-position`, `spec.4.3.4.indexed-side-foreign-set-refused`
- Phase: 3
- Found by: the comparison of array definitions across the evaluators
- Problem: Rule 2 says that an operand without index sets broadcasts by position, one-element axes repeated and trailing axes padded. It said nothing of the same array as the whole right-hand side. `w ~ faq{i in [3,3]}(i)` on five cells gave 3 in every cell in Python and 3, 4, 5, 6, 7 in Julia, had no value past the first cell in Rust and was refused by the Lean adapter; under `D(w)` Rust left the other cells at a zero tendency.
- Readings: (a) the rule applies, so `w ~ X` equals `w ~ 1 * X`; (b) such an equation is `array_shape_mismatch`.
- Recommendation: (a).
- Ruling: (a), 2026-12-23. DONE: esm-spec §4.3.4 rule 2 says so, for `w ~ …`, `D(w) ~ …` and the cells an indexed left-hand side writes; Julia, Python and Rust under both compilers and the Lean static adapter (`Esm.Expr.broadcastToDims`, with `broadcastToDims_cell` and `broadcastToDims_misfit`); fixtures `whole_rhs_*` and `indexed_rhs_*` of `tests/conformance/broadcast_alignment/`. A `faq` over an index set the left-hand side's axes are not over is refused by rule 1 there too, whatever its size (`indexed_rhs_foreign_*`).

## Q-171 esm-spec.md §4.9.4, §6.3.1: may an evaluator refuse an array defined in pieces?
- Clauses: `spec.6.3.1.pieces-run-as-one-array`, `spec.6.3.1.pieces-unsupported-form`, `spec.4.9.4.build-checks-piece-cover`, `spec.4.3.1.1.lag-from-the-cell-written`, `conf.5.36.3.pieces-run-or-refused`, `conf.5.36.3.pieces-self-reads-validated`
- Phase: 3
- Found by: the comparison of array definitions across the evaluators
- Problem: §4.9.4 counts an observed array defined by several equations as balanced when they cover it once, but no evaluator ran one in general, and §6.3.1 did not say what one means.
- Readings: (a) such a definition runs, as the one array the pieces denote; (b) it is refused, and the author writes one `makearray`.
- Recommendation: none; (b) needed no new code.
- Ruling: (a), 2026-12-23. DONE: esm-spec §6.3.1 "Running a definition in pieces" (the left-hand sides a piece may have, what its right-hand side means, pieces that read the array as a recurrence) and §4.9.4 "At build" (the cover checked exactly, stepped ranges included); CONFORMANCE_SPEC §5.36.3; Julia, Python and Rust under both compilers, and the Lean static adapter for state-free pieces, those that read the array included (`Adapter/Pieces.lean`, with the cover decided by `Esm.Flatten.Regions.cover`); fixtures `split_definition_*` of `tests/conformance/broadcast_alignment/`, of which `split_definition_offset_first`, `split_definition_offset_last` and `split_definition_interleaved` used to expect a refusal. A piece that reads the array is judged by the cells it writes and reads (esm-spec §4.3.1.1, "Admitted lag"), so a renamed or shifted left-hand side validates in every binding: `split_definition_recurrence_*`, and the refusals `indexed_lhs_*` of `tests/conformance/recurrence/rejections.json`. The left-hand side's symbols name the cell inside a right-hand array too (esm-spec §4.3: a left-hand `faq` binds them over the whole equation): fixtures `indexed_rhs_reads_cell*`, `split_definition_descending` and `split_definition_recurrence_reads_cell`.

## Q-172 esm-libraries-spec.md §4.7.1: which per-element left-hand sides besides equal ones can `operator_compose` add?
- Clauses: `conf.7.1.composed-derivatives-same-elements`
- Phase: 5
- Found by: carrying out the ruling of 2026-12-23 that `operator_compose` merges derivatives written per element
- Problem: The ruling refuses "differing index ranges". Some pairs write the same elements, or a set of elements the sum is defined on, and still differ in their loops. (1) The same elements in another loop order: `faq{i,j}(D(w[i,j]))` against `faq{q,p}(D(w[p,q]))`, `[1, 3]` against `[3, -1, 1]`, or `w[k]` over `[1, 3]` against `w[m+1]` over `[0, 2]`. (2) Ranges over two different index sets of one size, `{"from": "x"}` against `{"from": "z"}`. (3) `D(w)` against equations that together cover w in regions, or one that covers part of it.
- What the bindings and Lean do: all refuse each of them with `conflicting_derivative`.
- Readings: (a) refuse them, and the author writes both sides alike; (b) rewrite B's right-hand side into A's loops for (1), and split the whole-variable equation at the regions for (3). (2) stays refused, because a `faq` aligns axes by the names of their index sets (esm-spec §4.3.4).
- Recommendation: (a). Every case has a one-line rewrite by the author, and the message says what it is. (1) can be added later without changing an accepted document.
- Ruling: (2026-12-23) (a): they are refused. It follows from the ruling that differing index ranges are refused.

## Q-173 esm-libraries-spec.md §4.7.1: does `operator_compose` merge definitions written per element?
- Phase: 5
- Found by: carrying out the ruling of 2026-12-23 that `operator_compose` merges derivatives written per element
- Problem: Step 1 now reads `faq{k}(D(w[k]))` as an equation for `w`. `faq{k}(w[k]) ~ …`, a definition with no derivative, is still "the LHS expression itself", so A's `faq{k}(w[k]) ~ 2*k` and B's `faq{m}(w[m]) ~ 3*m`, joined by `translate`, are not matched. Written `w ~ …` on both sides, they are summed.
- What the bindings did before the ruling: Rust merged the two. Python, Go, TypeScript and Julia kept both. Lean refused the document as `unsupported_construct`.
- Readings: (a) a definition written per element matches by its variable, as a derivative does; (b) only derivatives do.
- Recommendation: (a). It is the same reason as for derivatives: the spelling of the loop should not decide whether a coupling has an effect.
- Ruling: (2026-12-23) (a): they are added, by the same rule as derivatives, or refused with `conflicting_derivative`; two equations are never kept.

## Q-174 esm-spec.md §9.6.4 rule 1, §10.10.3: what does a mount keep for a coupling library's edges?
- Clauses: `spec.10.4.mounted-receiver-definitions`
- Phase: 5
- Found by: carrying out the ruling of 2026-12-23 that a coupling transform finds a mounted component's definitions
- Problem: A `coupling_import` edge resolves its transform at flatten, after the mount has dropped what nothing reaches. Which definitions the edge needs is only in the library file.
- What the bindings do: all five keep every definition without a `match` of a component that a `coupling_import` binds, so an unused one stays in that component's registry (the flatten case `transform_in_a_library_uses_a_mount` shows it). A component no import binds keeps only what is reached.
- Readings: (a) keep them all, as now; (b) read the library at load and keep only what its transforms reach.
- Recommendation: (a). An unused entry changes no value, and (b) reads a file at load that §10.10.3 reads at flatten.
- Ruling: (2026-12-23) (a): they are kept.

## Q-175 esm-spec.md §9.7.2, §9.6.4 rule 7: is an import of an inline subsystem visible to a transform into it?
- Clauses: `spec.9.7.2.inline-subsystem-imports`
- Phase: 5
- Found by: carrying out the ruling of 2026-12-23 that a coupling transform finds a mounted component's definitions
- Problem: A model `Asm` writes a subsystem `Sink` inline, and `Sink` has `operator_imports` for a library that defines `scale_by`. A coupling transform into `Asm.Sink.F_in` calls `scale_by`. With the same subsystem mounted from a file, or with `scale_by` declared in `Sink` itself, the call is found.
- What the bindings did before the ruling: all five refused it with `operator_unknown_definition`, because they did not resolve an inline subsystem's own `operator_imports`, so its own equations could not use them either. Lean found it.
- Readings: (a) an inline subsystem's imports are resolved like a component's; (b) they are not allowed there, and the document is refused at the field.
- Recommendation: (a), which makes the inline and mounted forms the same.
- Ruling: (2026-12-23) (a): an inline subsystem's imports are resolved like any component's, for its own equations and for a transform into it.

## Q-176 esm-spec.md §9.7.6: what does a negative index-set size mean?
- Clauses: `spec.9.7.6.index-set-size-not-negative`, `spec.9.7.6.index-set-size-open-not-checked`
- Phase: 4
- Found by: the comparison of arrays over empty index sets across the evaluators
- Problem: No text says what an `interval` whose size is negative means, for example `N - 3` at `N = 1`. Every binding's validation accepted it; Julia then ran it as an empty set, Python failed during the solve and Rust crashed. A size of 0 is a separate case, which all three run.
- Readings: (a) refuse it at load; (b) treat it as an empty set.
- Recommendation: (a).
- Ruling: (a), 2026-12-23. DONE: esm-spec §9.7.6 "Index-set size" and the §9.6.6 row `index_set_size_negative`, checked on the folded form as `makearray_region_inverted` is; all five bindings and the model (`Esm.Rewrite.Metaparameters`); fixtures `tests/invalid/index_set_size_negative_{literal,folded,mounted}.esm`, `tests/valid/index_set_size_zero_folded.esm` and `tests/valid/index_set_size_open_library.esm`.

## Q-177 esm-libraries-spec.md §4.7.5 step 4: is an arrayed observed with a bare definition in `state_variables`?
- Clauses: none
- Phase: 4
- Found by: the comparison of a `couple` `replacement` on an array across the bindings
- Problem: The text said that an arrayed observed "materializes into a buffer" and so is in `state_variables`. Every binding, the model and the flatten corpus put it there only when its definition is indexed (`y[i] ~ …`); one with a bare definition, `y ~ faq{i}(…)` included, is in `observed_variables` alone.
- Readings: none; the corpus and all the bindings agree.
- Ruling: Editorial (2026-12-23). DONE: the "solved-for vector" paragraph and the `state_variables` and `observed_variables` rows of §4.7.5 step 4 say which form of definition decides, and the `couple` replacement row of the step-3 table says that replacing an indexed definition takes the variable out of `state_variables`. No binding changes for the wording.

## Q-178 esm-spec.md §9.6.3, §9.6.12: which definition wins when a component and its inline subsystem both define an operator?
- Clauses: `spec.9.7.2.inline-subsystem-imports`
- Phase: 5
- Found by: carrying out the ruling of 2026-12-23 that an inline subsystem's imports are resolved like a component's
- Problem: Model `A` defines `tw(x)` as `2*x`. Its inline subsystem `S` defines `tw(x)` as `5*x` and calls `tw(F)`. Both are in scope in `S`. §9.6.3 selects by `priority`, then `where`, then declaration order, and does not order the definitions of an enclosing component against those of a subsystem.
- What the bindings do: Python, Go and Julia, run on it, give `5*F` when `S` applies `tw` by name (`apply_operator`), and `2*F` when it writes the operator, `{"op": "tw"}`, or when both levels write a `match` rule. Rust and TypeScript also select the component's rule first. In that form `S` cannot override a definition of `A` without a higher `priority`. Lean gives `5*F` in every form, and also when `A`'s definition has a higher `priority`.
- Readings: (a) the component's come first; (b) the subsystem's come first at equal `priority`; (c) as (b), and a definition of the subsystem also hides one of the same name around it.
- Recommendation: (b). The nearer definition is the one its author sees, and `priority` keeps its meaning. It changes the value of a document that defines one operator at both levels.
- Ruling: Ruled 2026-12-23: reading (b). At equal `priority` the nearest owner's definition is selected, at every depth and before a `where` is compared. A higher `priority` on a definition of an enclosing component still wins, and a definition of the subsystem with the same name does not hide it. A reference by name has no `priority` to compare and names the nearest definition of that name. Clause `spec.9.6.3.nearest-owner-selected`; fixtures `tests/conformance/expression_templates/subsystem_scope/`. `P-rewrite-declaration-order-tie` is superseded by `P-rewrite-declaration-order-tie-same-owner` and `P-rewrite-nearest-owner`.

## Q-179 esm-spec.md §9.6.1, §9.6.3 constraint 4: with whose declarations and rules is a component's own definition read inside its inline subsystem?
- Clauses: `spec.9.7.2.inline-subsystem-imports`
- Phase: 5
- Found by: carrying out the ruling of 2026-12-23 that an inline subsystem's imports are resolved like a component's
- Problem: A definition of model `A` is in scope in its inline subsystem `S`. (1) A rule of `A` with `where: {u: {shape: [cells]}}` meets `grid_sum(u)` in `S`, where `u` is `S`'s own variable. §9.6.1 says a `where` reads declared shapes, but not whether those of `A` or of `S`. (2) `S` calls `f(x)`, a definition of `A` whose body writes `measure(x)`, and only `S` has a rule for `measure`. §9.6.4 rule 3 applies "a component's rules" inside the body, but does not say whether `S`'s rule is one of them.
- What the bindings do: all five read `A`'s declarations and `A`'s rules in both cases. So in (1) the rule does not fire unless `A` also declares a `u` over `cells`, and fires on an unshaped `S.u` if it does; in (2) `measure` stays, and the build refuses it. Lean reads `S`'s in both cases, so the rule fires and `measure` is rewritten.
- Readings: (a) those of the component that owns the definition; (b) those in scope where the call stands.
- Recommendation: (b) for (1), because the name `u` in the matched node is `S`'s variable, as in every other reading of a name. Either for (2); (b) agrees with an expansion written out by hand.
- Ruling: Ruled 2026-12-23: reading (b) for both. The `where` of an enclosing component's definition reads the declarations in scope where the node stands, and its body is rewritten with the definitions in scope where it is used: the subsystem's, then those of the components around it, in the order of Q-178. One definition used in two scopes can have two rewritten bodies. A component mounted by `{ref}` keeps §4.7 and §9.7.10: its own definitions were applied in its own file, so they take no part in the body of a definition of the component that mounts it (Q-180). Clause `spec.9.6.3.outer-definition-read-where-used`; fixtures `where_declarations`, `definition_body`, `two_bodies` and `mounted_component` in `tests/conformance/expression_templates/subsystem_scope/`.

## Q-180 esm-spec.md §4.7, §9.6.3 constraint 4: which definitions rewrite the body of a mounting component's definition used in a mounted component?
- Clauses: `spec.9.6.3.outer-definition-read-where-used`
- Phase: 5
- Found by: carrying out the ruling of Q-179
- Problem: Model `A` has a rule for `probe(x)` whose body calls `tw(x)`, and defines `tw(x)` as `2*x`. The component `L`, mounted in `A` by `{ref}`, defines `tw(x)` as `5*x` and calls `probe(F)`. Q-179 resolves the calls in the body with the definitions in scope where it is used, the nearest first, which gives `5*F`. §4.7 lowers `L` in its own file, before `A`'s rules, so its definitions have been applied when `probe` is rewritten, which gives `2*F`.
- What the bindings do: all five and Lean give `2*F`, as they did before Q-179. An inline subsystem in the place of `L` gives `5*F`.
- Readings: (a) §4.7: the mounted component's definitions take no part, so `2*F`; (b) Q-179 without the exception, so `5*F`.
- Recommendation: (a). A mounted file is lowered once, in its own scope, and what a mounting document adds does not depend on the names its operators have.
- Ruling: Ruled 2026-12-23: reading (a), as the spec text and every implementation have it. Fixture `tests/conformance/expression_templates/subsystem_scope/mounted_component.esm`.

## Q-181 esm-spec.md §9.6.4 rule 3, §9.6.1: what does a `where` read for a body's free name that the calling `faq` binds?
- Clauses: `spec.9.6.3.free-name-not-captured`
- Phase: 5
- Found by: comparing `where` in the bindings and Lean on names that are both a declared variable and a loop symbol
- Problem: A component declares `z` over `[c]` and has a rule for `sin(p)` with `where: {"p": {"shape": ["c"]}}` and body `5 + p`. Its definition `f(p)` has the body `sin(z) + p`, where `z` is not a parameter. An equation calls `f(s)`, with `s` a scalar, inside a `faq` whose loop symbol is `z`. §9.6.4 rule 3 rewrites the body once per instance, "with the definitions in scope at the reference"; the instance holds what the call binds to the parameters, and nothing about the loop symbols around the call. In the body, `z` is then the declared array and the rule applies. §9.6.3 constraint 5 makes substitution "purely syntactic", so in the expansion `z` stands under the `faq` and is its loop symbol (§4.3, "Shadowing"), which has no declared shape. A `where` on it fails there (§9.6.1).
- What the bindings did when the question was asked: all five and Lean applied the rule, so the equation read `5 + z + s` with `z` the loop index. Written out by hand, `sin(z)` stays.
- Readings: (a) a body is read by itself, so a free name in it is the declared variable for a `where`, although the expansion binds it; (b) the instance also holds which of the body's free names the call's surroundings bind, so that the `where` reads what the expansion holds; (c) a call whose definition reads a declared variable that a `faq` around the call binds is refused.
- Recommendation: (c). The author of `f` means the variable and the expansion reads the index, so neither (a) nor (b) gives what was written. It newly refuses such documents, so the sharing of a loop symbol's name with a variable that a called body reads should first be searched for in existing models.
- Ruling: Ruled 2026-12-24: reading (c). A call is refused with `operator_free_name_captured` when the body spells a name that the component owning the call declares and a loop around the call binds. It holds for a reference by name, a call written as an operator, a reference a rule writes, and calls through nested definitions; the loops of a left-hand `faq` count. A free name that the component does not declare is the loop index of the caller and stays legal. Clause `spec.9.6.3.free-name-not-captured`; fixtures in `tests/conformance/expression_templates/captured_free_name/`.

## Q-182 esm-spec.md §9.8.2: which value do the calendar scenarios outside the domain, and `jd_plus_0_7_frac`, pin?
- Clauses: `spec.9.8.2.calendar-domain`, `spec.9.8.2.julian-day-formula`
- Phase: 1
- Found by: comparing `tests/closed_functions/datetime/*/expected.json` with the Lean model, when it became their reference (issue #573)
- Problem: 19 expected values contradicted the text. In each of the nine files, `int32_year_max_last_double` and `int32_year_min_first_instant` (`|t|` about 6.8e16 s) held what the removed 1.x function returned, where §9.8.2 gives NaN. `julian_day`'s `jd_plus_0_7_frac` held 0.7000014234472204, the correctly rounded Julian Date, where the formula of §9.8.2 gives 0.7000014234472205. The files also still said that a function "MUST raise `closed_function_overflow`" (Q-100, Q-101).
- Ruling: The specification's values (2026-12-25): NaN for the 18, and 0.7000014234472205. The definitions of esm 2.0.0 raise nothing, so Q-100 and Q-101 no longer apply and the files' error scenarios are ordinary scenarios with the value NaN. DONE: the nine files, their generator and the Python, Julia and Rust harnesses, which no longer replace a stored value outside the domain. Lean owns every calendar scenario.

## Q-183 esm-spec.md §9.6.1, §9.6.3 constraint 5: may a call be passed for a parameter that names a scalar field?
- Clauses: `spec.9.6.3.field-takes-no-call`, `spec.9.6.3.substituted-scalar-admissible`
- Phase: 5
- Found by: proving that the order of expansion does not matter (§9.6.4 rule 2)
- Problem: `total(v, S)` has a `faq` with `ranges: {"k": {"from": "S"}}` as its body, and `which()` has the body `"cells"`. A model calls `total(v = a, S = which())`. §9.6.1 and §9.6.3 constraint 5 say that the value bound to a scalar-field parameter "MUST be a literal", and a call is none. They also say that substitution does not check it and that validity is judged on the expanded form, where the call has become the literal `cells`. The result depends on the order: with `which()` expanded first the range reads `cells`, with `total` expanded first a call stands in a field that holds a name, and nothing expands it there. §9.6.4 rule 2 says that the order does not matter.
- What the bindings did when the question was asked: Python, Go, TypeScript and Lean accepted the call and summed over `cells`. Rust's validator refused it with an undeclared index set `S`. Julia reported it as valid and then wrote the text of the whole call as the name of the index set.
- Readings: (a) the expanded form decides, so the call is valid, and an argument is expanded before it is placed in a scalar field; (b) the bound value itself must be a literal, so the call is refused where it stands.
- Recommendation: (b). It is what "MUST be a literal" says, and the order of expansion then does not matter.
- Ruling: Ruled 2026-12-26: reading (b). A call bound to a parameter that fills a scalar field, directly or through a nested call, is refused with `operator_field_bound_to_call`. It holds for calls in equations, definition bodies (used or not), subsystems, mounted components, references a rule writes and coupling transforms. Operands and the bounds of a dense range still take calls. Clause `spec.9.6.3.field-takes-no-call`; fixtures in `tests/conformance/expression_templates/call_in_scalar_field/`. Extended 2026-12-29, on the same words "MUST be a literal": every other expression node is refused the same way, such as `3 + 3` for a `reshape` size, which Julia, Python and Go accepted.

## Q-184 esm-spec.md §9.6.3 constraint 5: may a call pass a variable into a loop of the same name?
- Clauses: `spec.9.6.3.argument-not-captured`
- Phase: 5
- Found by: comparing what an argument reads at the call with what it reads in the expansion, after Q-181
- Problem: `f(p)` has the body `faq{k}(p * k)`, and a component that declares a variable `k` calls `f(k)`. Constraint 5 makes substitution "purely syntactic", so the expansion is `faq{k}(k * k)`, and `k` is the loop index there (§4.3, "Shadowing"). The author of the call named the variable. This is Q-181 the other way round: there the body names the variable and a loop around the call binds it.
- What the bindings did when the question was asked: all five and Lean read the loop index, without a warning.
- Readings: (a) the expansion decides, so the call sums `k * k`; (b) the argument is read where the call stands, and the loop is renamed; (c) the call is refused.
- Recommendation: (c), as for Q-181.
- Ruling: Reading (c). A call is refused with `operator_argument_captured` when its argument reads a variable, species or parameter that the component owning the call declares, and the expansion puts that read inside a loop of a called body that binds the name. The index of a loop around the call may be passed (`tests/conformance/static_array_semantics/fixtures/captured_argument.esm`), and so may a name that the call itself gives the loop. Clause `spec.9.6.3.argument-not-captured`; fixtures in `tests/conformance/expression_templates/captured_argument/`.

## Q-185 esm-spec.md §4.3.1, §4.3.4: what does an array in the body or filter of a `faq` mean?
- Clauses: `spec.4.3.1.array-in-reduction-refused`, `spec.4.3.1.array-read-at-cell`
- Phase: 3
- Found by: checking what a definition applied to a computed array gives in the body of a `faq` (Q-184)
- Problem: §4.3.1 called `expr` "the scalar body evaluated at each index point" and refused a shaped variable read there by bare name. It said nothing about a computed or literal array: a nested `faq` with output indices, a `makearray`, a shape op or a `const` array.
- What the bindings did when the question was asked: with no output index, Rust gave NaN for a literal and Python `native` folded the array into the sum. With output indices, Julia and Rust read the element at the cell, the Python interpreter and JAX failed, and Python `native` gave the whole sum in each cell. Where a contracted index ranged over the array's index set, Julia refused, Rust read the array at the output index and Python `native` gave another number.
- Readings: (a) an array stands for its element at the cell the output indices name, and is refused where there are none; (b) any array there is refused, and the author writes `index`; (c) a contracted index over the same set makes the read ambiguous.
- Recommendation: (a). A nested `faq` that rebinds the outer index name is an ordinary spelling. Reading (c) has no support in the text: the axes of the result are the output indices (§4.3.4), and index symbols are local to their `faq` (§4.3).
- Ruling: Ruled 2026-12-27: reading (a). `faq_array_body` with no output index; with output indices the array is aligned as in §4.3.4, or refused with `array_shape_mismatch`. Clauses `spec.4.3.1.array-in-reduction-refused` and `spec.4.3.1.array-read-at-cell`; fixtures `faq_body_array_*` in `tests/conformance/array_expression_forms/` and the refusals in `tests/conformance/build_refusals/`.

## Q-186 esm-spec.md §4.3.1: what is the range of an output index that `ranges` leaves out?
- Clauses: `spec.4.3.1.output-symbols-have-ranges`
- Phase: 3
- Found by: comparing the evaluators on arrays in the body of a `faq` (Q-185)
- Problem: §4.3.1 said that indices not listed in `ranges` "are inferred at runtime from the operand shapes", without saying how: from `index(a, i)` alone, or also from `index(a, i + 1)`, and what two arrays of different sizes give.
- What the bindings did when the question was asked: Python and Rust failed when the model was evaluated; Lean took the extent from a bare subscript into a known array. Of about 4,170 documents in three repositories, none relied on the inference.
- Readings: (a) the range must be written; (b) every evaluator infers it, by rules the spec would have to add.
- Recommendation: (a).
- Ruling: Ruled 2027-01-01: reading (a). An `output_idx` symbol without a range is refused with `output_index_without_range`, except in a node with a `key` or `distinct`. Fixtures `tests/invalid/faq/output_index_without_range.esm` and `definition_output_without_range` in `tests/conformance/declared_shape_cover/`.

## Q-187 esm-spec.md §4.8.2: is a unit exponent with a zero denominator refused?
- Clauses: `spec.4.8.2.grammar-exact`
- Phase: 2
- Found by: comparing the prose grammar with the Lean grammar before naming Lean the definition
- Problem: The prose grammar had `exponent := … | '(' '-'? integer '/' '-'? integer ')'` and said that a parser resolves exactly the strings the grammar derives. It derives `m^(1/0)`, which denotes no unit.
- What the bindings do: Rust and Go refuse it, as Lean does (`zero denominator in a rational exponent`). Python's `parse_unit` raises a bare `ZeroDivisionError` instead of a unit error. Julia and TypeScript were not run.
- Readings: (a) refused with `unit_parse_error`; (b) the second integer is meant to be nonzero, which is the same thing.
- Recommendation: (a), and then the sentence in §4.8.2 that points here goes.

## Q-188 esm-spec.md §4.9.2: may `operator_compose` name a nested system?
- Clauses: `spec.4.9.2.scoped-ref-arbitrary-depth`
- Phase: 5
- Found by: comparing §4.9.2 with the Lean flattener before naming Lean the definition
- Problem: §4.9.2 says the walk along a dotted path also applies to the system position of a coupling entry (`systems`, `from`, `to`), so `"EarthSystem.Atmosphere.Chemistry"` names a subsystem. The Lean flattener's `operator_compose` accepts only top-level systems and refuses any other with `unresolved_scoped_ref`. That refusal is in `formal/Adapter/Flatten.lean` (`applyCompose`), not in a definition the spec names.
- What the bindings do: not compared.
- Readings: (a) as the prose says, and the Lean flattener is to be extended; (b) `operator_compose` takes top-level systems only, and the prose is to be narrowed.
- Model: (b), without a ruling. The prose holds.
