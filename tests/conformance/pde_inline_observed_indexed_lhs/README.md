# `pde_inline_observed_indexed_lhs`

The INDEXED LHS spelling of an ARRAY-shaped observed (esm-spec §6.3.1;
CONFORMANCE_SPEC §5.36). Normative prose lives in CONFORMANCE_SPEC — this file
records what the fixture is for, and the one thing about this category that is
unusual.

**Sibling category.** `tests/conformance/classification_indexed_lhs/`
(CONFORMANCE_SPEC §5.34, PR #268) pins the same §6.3.1 rule one level up: does
`observed_unknowns` *credit* the indexed spelling? That is a pure-function
question all five bindings answer, against a spec-written golden. This category
asks whether a binding then *runs* such a document and produces the right
numbers — three executing bindings, against a Julia-minted golden. Julia already
passed the classification question on `main` and still refused to build the
document, which is why both categories exist.

## What it pins

§6.3.1 admits **two** LHS spellings for the equation that DEFINES an unknown —
bare (`y ~ f(…)`) and indexed (`y[i] ~ f(…)`, "which defines the whole array
`y`") — and states the criterion semantically: the defining form is read through
the LHS's **base name**, so "an arrayed definition is observed exactly as its
scalar counterpart is". Neither spelling is restricted by rank.

`fixtures/observed_indexed_lhs.esm` writes **every** array observed the indexed
way, and asserts those observeds **directly** — not merely the states they
drive. Asserting the observeds is the point: it is what makes the fixture state
the §6.3.1 contract rather than the weaker intersection the bindings happened to
agree on. The states are asserted alongside, so a binding that answers the
observeds but drops them out of the dynamics (or the reverse) still fails.

The two observeds are a **controlled pair**, and both halves must be kept:

| | class | definition | routed by a binding as |
|---|---|---|---|
| `wf` | STATE-FREE | `wf[k] ~ 2·k` | build-materialized |
| `ws` | STATE-DEPENDENT | `ws[k] ~ 3·u[k]` | evaluated at the sampled state |

Those are the two paths bindings route differently, so fixing one does not pass
the category.

Both right-hand sides are exactly integrable — `D(u) = wf = 2k` is a per-cell
constant, so `u[k](t) = 2·k·t`; `D(v) = ws = 3·u` is then linear in `t`, so
`v[k](t) = 3·k·t²` — hence every pinned solver family of order ≥ 2 reproduces
the goldens to machine precision. **A divergence in this category is a semantics
divergence, never an integrator one.**

Julia is the reference binding; `golden/observed_indexed_lhs.json` was minted by
its `run_pde_tests` (Tsit5, reltol 1e-12, abstol 1e-14).

## The Python half, and where it landed

Julia, Python and Rust all pass all fourteen assertions.

Python did not, when this category was authored. Three symptoms, one root
cause: `flatten._collect_model` read observed-ness from
`classification.inlined_unknowns` — the strict `y ~ f(…)` set that §6.3.1
sanctions **for inlining specifically** — and used it as if it were the
classification. §6.3.1 says that set "does not narrow the partition".

That is the same mistake, in a different binding, that this PR fixes on the
Julia side: there the tree-walk build's owner buckets each tested the syntactic
`eq.lhs isa VarExpr`. Two bindings, one wrong substitution, found
independently.

The three symptoms were:

1. **An indexed-LHS array observed is not readable by an assertion.** `wf` and
   `ws` answered `0.0` at every time instead of their field values. (Assertions
   1–6 and 8 catch this. Assertion 7 passed even then, because `ws(0)` is
   genuinely zero — see the note on assertion 7 below.)
2. **An indexed LHS with a PER-CELL right-hand side is silently dropped.**
   `faq{k}(w[k]) ~ 2*u[k]`, with no `faq` on the right, raised
   `RuntimeWarning: unrecognized algebraic equation … was not applied to the ODE
   RHS; any state it constrains stays frozen at its initial value` — and the
   state did stay frozen at its initial value.
3. **An indexed-LHS observed feeding a WHOLE-ARRAY derivative is dropped the
   same way.** `D(u) ~ wf` left `u` at its initial value; spelling the
   derivative `faq{k}(D(u[k])) ~ faq{k}(wf[k])` — which is what this
   fixture does — makes it integrate.

All three are closed on `main` by **PR #276** (commit `bac8a6197`,
cherry-picked from #237's `57b72acad`), whose
`flatten._normalize_indexed_observed_lhs` is the mirror of the Julia normalizer
this PR adds. Complete reproducer documents for all three are in the body of
**PR #250**, which introduced this category.

### One acceptance difference remains between the two halves

The two normalizers agree on every document in the corpus and on this fixture,
but not on one edge: an LHS faq shell spelling `"distinct": false`. The
schema says an absent `distinct` **means** `false` ("Absent ⇒ false (ordinary
array-producing reduction), exactly as today"), so the two spellings must
behave alike. Julia declines to normalize only when `distinct` is **true**;
Python declined whenever the field was **present**, so `"distinct": false`
silently returned `0.0` for the observed. That one-word difference is corrected
in `pkg/earthsci-ast-py/src/earthsci_ast/flatten.py` by this PR and pinned by
`tests/test_indexed_lhs_array_observed.py`.


## A note on assertion 7, and one on `_comment`

**Assertion 7 (`ws` at `t = 0`) is deliberately non-discriminating** — a binding
that always answers zero passes it, and Python did on `main`. It is kept because
it pins the state-dependent observed at the trajectory START, a distinct sample
from the mid- and end-trajectory ones. **Assertion 8 (`ws` at `t = 0.5`) is its
discriminating partner**, added so that `ws` is checked at three distinct times
and only one of them can be passed by accident. Do not read assertion 7 alone as
evidence of conformance.

**The schema rejects `_comment` inside an `assertion` object.** It is fine on an
`equation`, but inside an assertion it fails the `oneOf` and the diagnostic dumps
the entire model rather than pointing at the offending key. Put per-assertion
prose in the test's `description` instead.

## Runners

| Binding | Adapter |
|---|---|
| Julia | `pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl` |
| Python | `pkg/earthsci-ast-py/tests/test_pde_inline_observed_indexed_lhs_conformance.py` |
| Rust | `pkg/earthsci-ast-rs/tests/pde_inline_observed_indexed_lhs_conformance.rs` |

Go and TypeScript are rewrite-only ports with no simulator and no inline-test
runner, and are `scope_excluded` in the manifest.

## The bare-index spelling (CONFORMANCE_SPEC §5.36.2, issue #291)

Everything above is about the SHELLED spelling, `faq{k}(index(V, k)) ~ …`,
whose `ranges` bind `k`. §6.3.1's worked example writes the other one, a bare
`index(V, k) ~ …`, which binds nothing. It runs when the right-hand side is a
`faq` whose `output_idx` names the left side's subscripts in order, because that
`faq` supplies the range. Anything else is refused.

| Fixture | What it pins |
|---|---|
| `fixtures/observed_bare_index_lhs.esm` | The runnable form, on the shelled fixture's numbers: `wb` state-free, `wbs` state-dependent, and `wn` with no declared `shape`, read through the state `z` it drives. Golden minted by Julia's `run_inline_tests`. |
| `fixtures/observed_called_index_lhs.esm` | A call on the right, `index(V, k) ~ f(…)`, which denotes its expansion (esm-spec §9.6.4 rule 2): `wd` calls the definition whose body is the `faq`, and `wn` reaches it through a second definition. |
| `fixtures/refuse_scalar_rhs.esm` | `w_scalar[k] ~ 5.0`: no `faq` on the right, so nothing binds `k`; `unbound_index_symbol`. |
| `fixtures/refuse_offset_subscript.esm` | `w_offset[k+1] ~ faq{k}(2*k)`: a shifted window, not the whole array. Structurally valid (the right-hand `output_idx` binds `k`), refused at build; `tests/valid/bare_index_offset_subscript.esm` pins the validation verdict. |
| `fixtures/refuse_nested_index.esm` | `index(index(w_nested, j), k) ~ faq{k}(2*k)`: its base name is `w_nested`, but it addresses a cell of a cell rather than the whole array, and nothing binds `j`; `unbound_index_symbol`. |
| `fixtures/refuse_called_other_symbol.esm` | `w_called[k] ~ doubled(g)`, where the body of `doubled` is a `faq` over `m`: the expansion binds no `k`; `unbound_index_symbol`. |
| `fixtures/refuse_derivative_bare_subscript.esm` | `D(u[k]) ~ faq{k}(k)`: a derivative is not a bare-index definition, so the right-hand `output_idx` does not bind its `k`; `unbound_index_symbol`. |
| `fixtures/refuse_index_of_derivative.esm` | `index(D(u), k) ~ faq{k}(k)` also leaves `k` unbound. |

These refusal fixtures sit under the manifest's `refusals` key. A runner must
see every assertion unpassed, with no actual, and a message carrying the
fixture's `diagnostic` (`unbound_index_symbol` for those whose subscript
nothing binds, `indexed_definition_unsupported_form` for the shifted window) and
the variable's name. Each asserts
a value an inventing binding could plausibly produce.

**Why `wn` is not asserted directly.** An inline assertion addresses a
variable's declared axes, and Rust reports an unshaped array observed as having
no cells. Reading it through a shaped state still proves the value ran.
