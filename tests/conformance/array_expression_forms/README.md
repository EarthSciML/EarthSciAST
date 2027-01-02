# Array Expression Forms (`array_expression_forms`)

Array expressions and equation spellings that are relabellings of cells.
Normative text is `CONFORMANCE_SPEC.md` §5.45.4; the runner contract is
`CONFORMANCE_SPEC.md` §5.45 and the shared [`../README.md`](../README.md)
adapter discipline.

This tier is one of the **inline-test** family: each fixture is a document that
carries its own §6.6 `tests` block, and each binding runs it through its OWN
inline-test runner under a NAMED compiler. It is driven by
`scripts/run-inline-tests-conformance.py`.

## Why it exists

Four forms name elements of an array without computing anything new:

* `index(reshape(X), k…)`, `index(transpose(X), k…)` and `index(concat(…), k…)`
  (esm-spec §4.3.5) are elements of an operand at other subscripts. `reshape` is
  column-major, `transpose`'s `perm` is 0-based with output axis `d` reading
  operand axis `perm[d]`, and `concat`'s `axis` is 0-based;
* a `broadcast` of anonymous operands of different shapes (§4.3.4) aligns them
  positionally, left-aligned, the lower rank padded with trailing singletons;
* an arrayed definition `faq{i}(index(v, i)) ~ rhs` (§6.3.1) defines the whole of
  an observed `v`, including one whose `shape` was never declared, whose extent
  the frame then gives;
* a `makearray` (§4.3.2) has extent `1 … max stop` on each axis over its
  non-empty regions: `makearray_extent` pins a first region starting at 2,
  which leaves an uncovered 0 at position 1, and an empty region whose bound
  `[101, 100]` must not grow the array.
* a complete gather of a `makearray` outside its extent reads the zero ghost,
  0 (§4.3.3): `makearray_past_extent` reads position 3 above and position 0
  below a two-element array, singly and per cell.
* a gather of a state or a computed array outside its extent reads 0 as well
  (§4.3.3, CONFORMANCE_SPEC §5.5.5): `reads_outside_extent` reads before the start
  and past the end, at subscripts known at build and at run time, along one axis
  and two, in a conditional and in a sum. The same for a
  field refreshed during the run is in `../provider_forcing`.
* a gather of an expression that also reads a loop symbol (§4.3.1, §4.3.3) reads
  an array that is different at each cell: `index_of_cell_value` pins that the
  subscripts choose an element of the arrays in it, while each number stays the
  reading cell's own.
* the same holds for a complete gather of any other computed array (§4.3.3), and
  what the arrays in it would do there does not decide it: a constant array read
  by its own name past its end is an error. `computed_array_past_extent` reads
  past the end or before the start of a `faq` over a loop symbol, a `faq` that
  reduces, a two-axis expression, an array passed to an operator and one built
  in an operator's body, singly and inside a sum.
  `computed_array_past_extent_operands` does so where the arrays in the expression
  read by a table, a state or a conditional, or have an extent of their own.
* a `faq` on an equation's left-hand side binds its loop over the whole equation
  (§4.3), so `faq{k}(w[k]) ~ 2*k` needs no `faq` on the right-hand side, and a
  declared `k` is shadowed there: `left_hand_loop_symbols` (definitions, one and
  two axes, a declared parameter, an inner loop), `left_hand_loop_symbol_unknown`
  (a declared unknown, which must not make a cycle) and
  `left_hand_loop_symbols_derivative`;
* a definition written for scalars and applied to an array in `D(u) ~ rhs` is
  evaluated once per element (§9.6.11): `derivative_elementwise_application`;
* an `operator_compose` adds the right-hand sides of two derivatives written per
  element (esm-libraries-spec §4.7.1): `compose_per_cell` and the five fixtures
  named after it, one per way the two left-hand sides can be spelled, and of two
  definitions, or a definition and a derivative: the `compose_definition*` fixtures.

Rust and Python ran the six corpus documents here. Julia refused every one of
them under both of its compilers: the shape ops reached its evaluator with a
bare operand and failed with an unbound variable or a wrong subscript count, and
an arrayed definition of an undeclared-shape observed was an unsupported
equation. Julia now lowers each shape op under an `index` to a gather of its
operand at build time, and normalizes the arrayed definition to `v ~ faq(…)`,
so every compiled tier sees an ordinary gather.

## Shape

| Comparison | Shape (see [`../README.md`](../README.md)) |
|---|---|
| each binding's `actual` vs the document's `expected`, by the runner's own §6.6.3 predicate | **reference-comparing**: every probe integrates a constant tendency (or a linear decay with a closed form), computed outside every binding |
| each binding's `actual` vs `golden/<id>.json` | **reference-comparing**: the golden is the Julia `interpreter` |
| Rust / Python `actual` vs the golden | additionally **cross-binding-agreeing** |

## The fixtures

Six are referenced from `tests/fixtures/faq/` (`11`–`14`, `02`, `04`), which
use literal subscripts. `fixtures/shape_ops_symbolic_subscripts.esm` is authored
here: the same gathers with an `faq` loop symbol as a subscript — through a
`transpose`, a `reshape` that inserts a unit axis, a `broadcast` of a vector
against a reshaped row, and a `concat` whose joined-axis subscript is literal.
Every source value is distinct, so a wrong axis order, element order or operand
reads a different number.

`fixtures/empty_index_set.esm` is authored here: states, elementwise results and
a transpose over an index set of size 0 have no cells, a reduction over it is the
identity of its operation, and a state laid out after the empty ones keeps its
own values.

`fixtures/computed_array_argument.esm` is also authored here: a definition's
array parameter bound to a COMPUTED array — a `makearray` whose interior region is
an array-valued application (face fluxes, zero at both walls), and an
array-valued application read at other subscripts. A binding evaluates such an
argument once, in the caller, and passes it whole, as it passes a named array;
the reference is not expanded. Julia refused it until it learned to (an
internal array observed the call reads as its argument); Rust and Python
already passed it.

The `fixtures/faq_body_array*.esm` documents read an array in the `expr` or
`filter` of a `faq` at the cell the output indices name (esm-spec §4.3.1): by
index set, by position, computed by an operator definition, and under a contracted
index over the same set. The documents such a `faq` refuses are in
`../build_refusals/`.

The `fixtures/running_sum_*.esm` documents sum over the elements on one side of
each cell (`j <= i`, `<`, `>=`, `>`). When the body reads the output index `i`, every
term is different at each cell and the sum is no running total (esm-spec §4.3.1);
there, `i` is read only where a binding may forget to look: in an argument of a
definition (scalar, or beside a whole array), or in a definition that applies another.
The `fixed_*` sums of the same documents do not read `i`.

The `fixtures/region_application*.esm` documents fill regions of a `makearray`
with a definition that reads an argument inside its own sum. A region value is an
array expression (esm-spec §4.3.2), so the application denotes the array over its
arguments' index sets (§9.6.11) and its operands align by index-set name
(§4.3.4); the two index sets have one size, so that a wrong alignment is a wrong
number and not a shape error. Each has a `_written_out` twin: the same model with
every cell written out and no definition, which gives the expected values.

A symbolic subscript through a `reshape` that reorders elements needs integer
division, which has no gather form; Julia refuses it by name
(`E_TREEWALK_SHAPE_OP`), and no fixture here asks for it.

## Named exclusions

Every fixture is required under `interpreter` and `native` in Julia, Rust and
Python, but for `region_application` and
`region_application_initial_and_derivative`. Julia and Rust refuse those two,
which are valid documents: a gap to close, not a rule.

The bare-operator spelling of the positional broadcast (`a + reshape(b, [1, 2])`
with no `broadcast` node) is not a fixture: Python aligns it the NumPy way
(right-aligned) and fails, where §4.3.4 says the bare and `broadcast` spellings
follow one rule. A wrong answer is a failure, not a refusal, so it cannot be a
named exclusion; it is recorded for the cross-binding follow-up instead.

## Running it

```bash
# The always-on guard: no binding needed.
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/array_expression_forms/manifest.json --self-test

# Mint the goldens (reference only).
EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \
  python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/array_expression_forms/manifest.json \
    --write-golden --bindings julia --compiler interpreter
```

`scripts/test-conformance.sh` runs the self-test plus one producer stage per
binding per compiler, each naming its `--compiler` explicitly
(`CONFORMANCE_SPEC.md` §5.44.5).
