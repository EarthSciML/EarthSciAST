---
title: "Named, switchable optimization passes"
description: "Every transformation a build applies to make a program faster becomes a named pass with a place in a fixed order, a default and a statement of what it may change. Document passes rewrite the tree every backend consumes and are part of the spec; backend passes belong to one backend and never change a result. Switches are a construction argument in every binding (wasm32 included), and every Problem reports which passes ran and for which backend."
---

> **Status:** implemented in Rust, Julia and Python (document passes only in
> Python). Normative text: `esm-libraries-spec.md` §2.5.14 and `API_SPEC.md`
> §5.8, "`passes`".

## 1. Why

The builds had grown a number of optimizations, each with its own way to turn
it off: a `CompilerRewrites` struct in Rust holding one flag, a hidden
`--no-count-fold` command-line flag, compiler-plan fields in Julia, an opt-in
`pushdown_rewrite` keyword, and several environment variables. None of them
said what it could change in a result, and none of them reported whether it
ran. Two kinds of work need that:

- A rewrite that changes the last bits of a result (lowering an integer power
  to repeated multiplication is the first planned one) can only be added if
  every runtime applies it identically, so that two runtimes given the same
  document still agree bit for bit. That needs a specified list of such
  rewrites with specified defaults, and a record in every build of which ran.
- Measuring what an optimization is worth, or finding which one broke a
  result, needs every optimization to be switchable one at a time, from the
  same place, in every binding and on every platform, including `wasm32`
  (where there are no environment variables).

## 2. The interface

A pass has:

| field | meaning |
|---|---|
| `name` | the name a switch and a report use, unique across both levels |
| `level` | `document` or `backend` |
| `backends` | for a backend pass, the backends that implement it |
| `default_on` | whether it runs when no switch names it |
| `may_change` | `nothing`; `last_bits` (document passes only); or `nan_payload` (a NaN result stays NaN, but which NaN it is may differ) |
| `summary` | one sentence on what it does |

Each binding exposes the list as `optimization_passes()`, in the order a build
runs the passes: document passes first, then backend passes.

### 2.1 Document passes

A document pass is a function from a document to a document, run before any
compiler sees the document. Every compiler of every binding consumes the
rewritten tree, so the rewrite is part of what the document means for that
build. That is why the list of document passes, their order and their
defaults are in the spec (§2.5.14) and not left to bindings: a binding that
skipped one would compute something else.

Today there is one: `projection_pushdown`, the existing projection-pushdown
desugar, default off. The existing `pushdown_rewrite` argument is kept as the
same switch; naming the pass off while `pushdown_rewrite = true` is refused as
a contradiction rather than resolved silently.

A document pass works on the document as written. A template or operator
reference stays a reference: a pass that needs to rewrite a template body
rewrites the definition once, and every call site keeps pointing at it. A pass
never expands references to find work and then tries to share the expanded
copies afterwards.

### 2.2 Backend passes

A backend pass changes how one backend executes a program. Every value keeps
its bits except that passes declaring `nan_payload` may change the sign and
payload of a NaN. A pass belongs to the backends listed in its `backends`
field. The backends today are:

| backend | binding | where its passes run |
|---|---|---|
| `tape` | Rust | the tape lowering (`simulate_array/tape/lower*`) and `finish_program` |
| `xla` | Rust | the same lowering, emitted without the passes that exist only for the tape executor |
| `native` | Julia | the native compiler's build pipeline (`tree_walk/`) |

Nothing forces every backend to implement a pass: a pass is on for the
backends that list it and absent for the rest. A backend pass may also act at
run time as well as at build time, subject to its declared result effect.

### 2.3 Order

Document passes run in registry order, on the document. Backend passes run in
registry order within each backend's build. In Rust, the lowering passes
(`value_numbering`, `count_fold`, `static_select`, `sparse_contraction`,
`covered_regions`) run while the tape is lowered; the others run
in `finish_program` in this order: `const_dedup`, `scan_reads`, `state_layout`,
`sum_layout`, `sweep_layout`, `reroll`, `narrow`, `read_axes`, `shared_constants`,
`table_sum`, `prune`, `fuse`, `taken_branch`, `decided_select`, `unread_rows`,
`call_batching`. This is the order the build already used; making them passes
did not reorder anything. `shared_constants` (§4.6), `read_axes` and `sum_layout`
were added later, as were `covered_regions` (§4.7), `sweep_layout`, `table_sum`,
`decided_select` and `unread_rows`.
`taken_branch` (§4.2) was added later; it acts on each fused group as `fuse`
finishes it. `kept_reach` (§4.3) runs after the slab is colored because it
reads which values keep their storage across sections.

The `smaller_batches` pass (EarthSciIntegrator#282) builds cell programs
at the full capacity, a quarter of that capacity, a sixteenth, and so on
down to one cell. Each batch runs on the smallest program that holds it,
reducing the work spent on padding lanes. Each program keeps a fixed shape,
so an accelerator build can leave the pass off and run every batch at the
full capacity.

### 2.4 Switches

A switch is a construction argument (`passes`) in every binding: a map from
pass name to on or off. The Rust type is `PassSwitches`, a pair of bit sets
(which passes were named, and their values), cheap to copy and part of the tape
cache key; it parses and prints the text form `name=on,name=off`, which is also
what the `esm` command line takes (`--passes`). Julia accepts a dictionary, a
named tuple, a vector of pairs or the same text; Python a mapping or the text.
An unknown name is always refused: a misspelled switch would otherwise measure
nothing. Rust also accepts two numeric settings in the text form:

- `read_axes.min_saved=<elements>` sets the fewest elements a value the
  pass moves must save.
- `state_layout.min_row=<elements>` sets the minimum row length for axis
  reversal on the tape. Among sums over several axes or over a list of terms
  evaluated on each call, the sum with the most terms determines the row
  length (the number of lanes in a lane program). If all such sums run
  outside calls, the minimum does not apply. With `sum_layout=off`, any such
  sum anywhere in the program prevents reversal.

With `sweep_layout=off`, a recurrence anywhere in the program prevents reversal
too. Reversal changes where a recurrence stores its cells, not their order.

Switches reach every program built from the Problem, however long after it:
in Rust they are stored on the Problem and on every program (`RhsProgram`
keeps them, and a selection, a tile, a lane or cell program, a kernel set and
an `xla` program from `rhs_program_compiled` are compiled with them); in Julia
the Problem keeps them, and every later build or evaluation of it (a program,
a re-lowered tile or lane program, an operator's program, an observed read, an
initial state seeded again) runs under `_problem_plan`, the compiler's plan with
the Problem's switches applied. A Julia test fails when a source file takes the
default plan of a computed compiler, so a new site cannot miss the switches.
Julia and Python check a set of switches without building (`pass_switches`);
Rust's `PassSwitches::parse` is the same check.

Because the switch is an argument, a caller that builds documents for a plan
(EarthSciIntegrator) can pass the same switches to every document it builds,
and the switches work identically on `wasm32`.

### 2.5 What a build records

Every Problem's compiler report carries one record per pass, in pass order:
`name`, `level`, `backend` (the backend the pass ran for; none for a document
pass), `ran` and `fired` (how often it changed something, in the pass's own
unit). The interpreter runs no backend pass, and its report lists only the
document passes.

In Rust, a Problem built with `compiler = xla` reports the document passes and
the backend passes of the `xla` backend (the program the emitter consumed);
every other compiler reports the `tape` backend's. In Julia the backend is
`native`.

A program built from a Problem carries its own records in the same form: the
Problem's document passes, then the backend passes of the backend that built
that program, as they ran for its build (Rust `passes()` on each program type,
Julia `pass_records`). An `xla` program cut from a `native` Problem reports the
XLA lowering's records, not the tape's. A program whose build runs several
tapes or builds (a lane program's lane and gather tapes) reports a pass as ran
when it ran in any of them, with the firings summed.

## 3. Which existing transformations became passes

### Rust (`tape` and `xla`)

| pass | backends | what it was before |
|---|---|---|
| `value_numbering` | tape, xla | always on |
| `count_fold` | tape, xla | `CompilerRewrites::count_fold`, `--no-count-fold` |
| `const_dedup` | tape, xla | always on |
| `scan_reads` | tape | always on |
| `state_layout` | tape, xla | always on where the compiled model asked for it |
| `sum_layout` | tape | new (EarthSciIntegrator#521); before it, `state_layout` alone decided, for both backends |
| `sweep_layout` | tape | new (EarthSciIntegrator#264); before it, a program with a recurrence was never reversed |
| `reroll` | tape | always on for a fused build |
| `narrow` | tape | always on for a fused build |
| `read_axes` | tape | new (EarthSciIntegrator#321); before it, arithmetic was computed over the whole box of its readers |
| `prune` | tape | always on for a fused build |
| `fuse` | tape | on for a fused build (`build_tape_layout(Some(cfg), …)`) |
| `decided_select` | tape | new (EarthSciIntegrator#264); before it, every row of a group ran the operations of every case |
| `unread_rows` | tape | new (EarthSciIntegrator#264); before it, every row of a value was computed whether or not anything read it (esm-spec §4.3.3 says when it may be left out) |
| `call_batching` | tape | always on |
| `taken_branch` | tape | new (§4.2), off by default |
| `smaller_batches` | tape | new (EarthSciIntegrator#282); cell programs only |
| `kept_reach` | tape | new (§4.3); before it, a kept section ran again whole whenever any parameter changed |
| `static_select` | tape | new (§4.4) |
| `sparse_contraction` | tape | new (§4.4) |
| `covered_regions` | tape, xla | new (EarthSciIntegrator#533, §4.7); before it, every region of a `makearray` was lowered and written |
| `shared_constants` | tape | new (§4.6); before it, every execution context copied each constant table into its own storage |
| `table_sum` | tape | new (EarthSciIntegrator#264); before it, the table's reads were written over the whole box of the sum |

`CompilerRewrites` is gone; `ProblemOptions.passes` replaces it.

### Julia (`native`)

| pass | compiler-plan field | what `fired` counts |
|---|---|---|
| `interning` | `intern` | sub-trees merged into an earlier equal one |
| `count_fold` | `count_fold` | folds emitted as a count |
| `cadence_tiers` | `tiered` | prelude values computed once per solve |
| `time_cadence_tier` | `tcadence` | prelude values computed once per time |
| `cross_kernel_sharing` | `xcse` | prelude values shared across kernels |
| `class_merge` | `oop_merge` | kernels merged away |

A switch turns the plan field off for the build. A switch never turns a field
on that the compiler's plan has off, so `:interpreter` stays the reference.

### Not passes

- **Slab coloring** (Rust `slab::color_slab`) lays out storage; a program does
  not run without it.
- **Tuning thresholds** (node budgets, box caps, `ESS_TAPE_EXTPAIR_DISABLE`
  and the rest of `SuperopCfg::from_env`, `ESS_ARRAY_CONTRACTION_MIN`) bound a
  pass rather than switch it (§2.5.10 keeps them).
- **Executor choices** (`ESS_TAPE_SWEEP_ROWS`, `ESS_TAPE_SIMD_*`) choose how
  a finished program is run, not what is built. They stay environment settings
  for now; a later change can move them under backend passes.
- **Julia compiler tiers** (`codegen`, `stencil`, `array_contraction`,
  `contraction_loop`, `join_on_gate`, `geom_overlap_gate`, `share_subtrees`,
  `setup_map_compile_once`) choose among evaluators, which is what
  `compiler = interpreter` is for; turning one off under strict `native` can
  make the build refuse a rule. They are not passes.
- **Rust row deduplication** (`ESS_ROW_DEDUP`) is an evaluation choice of the
  build pipeline; it stays as it is.
- **Standalone tapes** that construction builds for its own evaluations run at
  the default passes; they are not part of a Problem's program. Each is run
  once for a value and dropped; none is handed to a caller.

## 4. Planned passes

### 4.1 Power lowering (a document pass that changes last bits)

Implemented as `power_lowering` (esm-libraries-spec §2.5.14, "Power
lowering"), default on in every binding. A `^` whose exponent is a literal
multiple of one half between −4 and 4 becomes multiplications, a division,
`sqrt` and `abs`, in one fixed form per exponent. It runs on the flattened
system a build compiles, so the tape, the native compiler, the interpreter, the
XLA emitter and every derived document (a Jacobian built into a Problem of its
own) evaluate the same rewritten tree, and its record in the report is what
tells two runs apart. The choices it settles, with the counts behind them, are
in the pull request that added it (EarthSciML/EarthSciAST, "Power lowering as a
document pass"): the set of exponents and its bound, the forms that keep
`pow`'s value at `−0`, the one special value they do not keep (a half power of
−∞), and why the base is repeated rather than named.

### 4.2 Evaluating only the taken branch (a backend pass for some backends)

Evaluating only the branch of a conditional that some cell of a batch takes is
a backend pass that changes how a program runs, not what it computes. The
design covers it as follows:

1. **It belongs to backends, not to the document.** Its `backends` field lists
   `tape` (and, in Julia, `native`); it is absent for `xla`. The registry says
   which backends implement it, and nothing requires a backend to. The AST,
   every derived document and the XLA emission keep the select form, because
   the pass never touches the document.
2. **It may act at run time.** Its build-time decision (which instruction
   ranges belong to which branch, and the condition that selects them) is
   stored in the program the build hands the executor: in Rust a table on the
   `TapeProgram` next to the instruction stream (as `call_batches` and the slab
   coloring are today), in Julia in the compiled kernel. The executor reads that
   table; nothing is kept in process or thread state.
3. **Switches are per pass and per build.** The same document can be built
   twice with different switches: once with the pass on for a CPU run, once
   with it off. For an `xla` build the pass does not exist, so a switch that
   turns it on changes nothing there and the GPU program keeps the select form.
   Because no pass may introduce data-dependent control flow or shapes into a
   program an accelerator runs, the pass is never listed for `xla`.
4. **The report names the backend.** Its record says `backend = tape` (or
   `native`), so a report from a run that used it cannot be confused with a
   report from an `xla` run.

**In Rust (`tape`).** The pass acts inside fused groups. As `fuse` finishes
a group, the pass finds the micro-operations every use of which leads
through one operand of one select of the group (the operand's exclusive
cone; cones nest as selects do), places them in one contiguous span just
before the select, and records the span, with the select's condition and
operand, in the group's `skips`. The executor runs the group a chunk of
elements at a time and steps over a span when no element of the chunk takes
that operand. A chunk in which every element takes one operand therefore
skips the other whole; a chunk with both computes both, as without the pass.
A span is made only for an operand with enough work per element (a fixed
threshold; `pow`, `exp` and `log` count for more), since the test reads the
chunk's condition once. Groups with a scan or an absorbed reduction are left
as they are; with `fuse` off the pass does nothing. An executor that does not
read `skips` (the recurrence-frame and lane executors) computes every span,
with the same bits. The XLA build neither fuses nor runs the pass.

Guarding branches as instruction ranges before fusion was built and measured
first. Every guarded range ended a fused group, and the extra groups,
dispatches and slab round trips cost more than the skipped operands saved:
the kernel benchmark was 5 to 50 percent slower per call with the pass on,
and more so the lower the threshold. Compacting the elements of a mixed
chunk was not chosen either: in the column's documents many selects are
mixed inside one cell (over sections and species), and compaction would
have to gather every input of the cone.

The pass is off by default for `tape`. On the chemistry column it gains
nothing: the cells of a chunk rarely agree on a select's side, so few spans
are skipped, and the condition checks and the changed operation order cost
9 to 19 percent on two of the column's documents. It stays registered so
that it can be switched on and measured.

### 4.3 Running a kept section again only as far as a change reaches (`kept_reach`)

A tape's CONST section (values of the parameters alone) and SEGMENT section
(values of the parameters and the forcing) are computed once and kept across
calls. Without the pass the executor runs both again, whole, whenever any
value of the parameter vector it is handed differs by a bit from the last
call's, and runs the SEGMENT section again, whole, when the forcing epoch
moves. A host that binds a parameter to a step size (EarthSciIntegrator's
`bind_dt`) changes that parameter at nearly every call, and so paid for every
kept instruction at every call, including in documents that never read it.

**What the build records.** After the slab is colored, the pass divides the
kept sections into parts: one instruction, or the instructions that execute as
one (a recurrence sweep with its body, a branch with both its regions, a batch
of calls). It records direct edges from parameters and SEGMENT forcing to
the parts that read them, and from slot definitions to the later parts that
read them. It also records the parts that must run
again with it: the part defining a value it reads whose storage is recycled
(a value whose life lies inside one section shares its storage, so it is gone
after the call), and the other parts defining a slot it defines (a branch's
two definitions). The table lives on the `TapeProgram` (`kept_reach`).

**What the executor does.** It keeps the values of the parameters the kept
sections read and compares only those. When some differ, or the forcing epoch
moved, it follows the edges from the changed inputs. It runs the reached parts
and the parts they must run with in program order, and keeps every other
part's values; a change no kept part reads runs nothing again. The choice of
parts is made once per set of changed inputs and kept by the executor (a few
sets). The parts run are a subset of the program's own sequence in its order,
so each reads what it read in a whole run and every value keeps its bits. The
tables refilled from the kept sections (folded gathers' positions, compacted
chains) are all refilled after first priming. After partial replay or a cached
forcing epoch restore, only tables reading the slots written or restored are
refilled. With exports active the sections run whole, so that every `Export`
publishes.

The pass is on by default for `tape` and absent for `xla`: the tape keeps its
instructions and shape, and the decision is made between calls, outside the
kernels.

### 4.4 What the build knows: decided selects and listed contractions

Two lowering passes of the `tape` backend share one analysis: the value of an
expression over a box of loop indices, when everything it reads is fixed when
the program is built (Rust `tape/lower/known.rs`). That is a literal, a loop
index, an array written in the document, a shaped parameter the build bakes
because it is not a run-time input, an observed the build folds from those,
and arithmetic, comparisons, logical operators, `ifelse`, `min`, `max`, `abs`
and the elementary functions of them, evaluated with the executor's own
kernels so a value known here is the value the program would compute. A state,
the time, a parameter, a forcing input or a run-time array parameter is not
known, nor is anything computed from one. An operator body is compiled once
for every call site, so an argument the call passes as a value (an array it
reads by reference, a scalar) is not known inside it either; an argument
whose values the build knows (an array written in the document, an observed
it folds) is part of the instance and is known inside the body as it is in
the caller. The body defines such a payload only if one of its instructions
reads it whole: a read at positions the build knows (a gather at the tuples
of a join-gated contraction, the overlap gate's envelopes) is the values
read, so a function passed a large table it reads at a few positions holds
those positions' values, not the table. A `pow`
is not evaluated (power lowering may compute it otherwise). The analysis only
declines: a read outside its array, an operator it does not follow, a box over
2^20 elements, or a program built in single precision is not known.

What is known therefore follows the build's own rule for what is a constant:
with `runtime_array_parameters` on, an array parameter is a run-time input and
nothing read from it is known. A rule that names which array parameters a host
will set (and bakes the rest) would change what is known without any change
to the passes.

**`static_select`.** An `ifelse` over a box whose condition is known and the
same for every element of the box is decided when the program is built: only
the operand it takes is lowered, by the instructions the select would have
run there, so every value keeps its bits (`may_change = nothing`), NaN
payloads included. The untaken operand is not computed, as the oracle does
not compute it either. A condition that differs across the box leaves the
select to the general lowering. The condition is looked at only over the axes
it reads (it is the same along the others): first through bounds on what it
reads (a loop index's range, the least and largest entry of a table it reads),
which decide most conditions on indices without visiting an element. The
bounds step skips a table scan if its rectangle contains more entries than
there are condition evaluations. Next the pass samples the corners and the
middle and stops if they differ. It checks every element only if needed.
The pass does not change the program an accelerator runs: it is
listed only for `tape`, and the XLA emitter keeps the select.

Cutting a non-uniform box into boxes on which the condition is uniform, each
lowered on its own and written into the result by one `Assemble`, was
measured and is not part of the pass: over the whole column it made the
documents 1 to 9% faster, but at the one-cell calls the integrator makes it
made them up to 25% slower, because every piece is instructions of its own.
It would pay if the pieces ran inside one fused group, adding no
instructions.

**`sparse_contraction`.** A sum or product over static ranges is lowered over
its whole box (output cells by tuples) and folded. The pass lists instead, when
the program is built, only the terms that can change the result, and folds
them with the tuple-list form (one `SegReduce` per output cell's run). A term
is left out when:

- its filter is known and excludes it, or it is a sum's `ifelse(c, t, 0)` (or
  `ifelse(c, 0, t)`) with `c` known, at an element the select gives `0`: the
  oracle skips a filtered tuple and does not evaluate an untaken operand;
- it is a sum's product (`a * b / c …`, folded left as the oracle folds it)
  with a factor known to be zero that multiplies it (not a divisor);
- it is a product's `x ^ e` with `e` known to be zero and a base that cannot
  fault. The power evaluates to one even when the base is NaN.

A minimum or maximum is never listed (a NaN term decides it), nor a fold from
the top of its window.

The kept terms are first tried as a short fixed pattern, at any share of kept
terms up to half the window. Where at most four terms per output cell count,
and which ones depends on one output axis alone, the fold becomes that many
elementwise terms, each reading its contracted position from a table over
that axis. Where every output cell keeps the same terms, the fold stays a
fold, over the kept positions alone. In both forms the other axes stay
contiguous. A cell with fewer terms than its pattern folds dropped ones to
fill up.

Any other contraction is listed, and only when it keeps at most 3% of its terms
(`ESS_SPARSE_CONTRACTION_MAX_KEPT_PERMILLE`, a tuning value, default 30 per
mille). A listed term costs more than a term of the dense fold (its indices
are read from the list, and runs are short), so a contraction that keeps much
of its box gains nothing and makes the build slower. The value comes from the
chemistry column's documents with the tables baked, at the whole column,
relative to both passes off (median of the fastest call over repetitions;
`static_select` on in every column):

| Document | 3% | 10% | 20% | 50% | repeat spread |
|---|---|---|---|---|---|
| electrolyte formation (`form_elec.map`) | −44% | −42% | −41% | −29% | 5% |
| ASTEM right-hand side | −22% | −22% | −19% | −5% | 18% |
| MESA frozen residual | −18% | −11% | −12% | +7% | 11% |
| ASTEM Jacobian | 0% | −4% | −9% | +1% | 1% |
| MESA Jacobian | +5% | +7% | +1% | +24% | 5% |

At 3% no document is slower beyond its repeat spread. In the MESA Jacobian
the pass lists 14 sums per program at 3%: the electrolyte sum (2.9% of its
terms kept, the rest behind a guard) and small sums of products of two tables
(3 to 40 terms kept, no guard). Taken one at a time, none changes the time of
a call beyond the repeat spread; at 50% the sums that keep 20 to 45% of their
terms are listed too, and those make it 24% slower.

For a contraction that needs a guard, the pass also counts its distinct guard
tuples. It keeps the dense fold if the guard tuples and one unit of work per
output cell together reach the dense term count.

The analysis costs build time, so it is bounded. Loop indices and reads of a
known array at loop indices and constants are rules evaluated where needed,
not arrays the size of the box; an expression is first evaluated at one
element, and one that reads a run-time value there is not evaluated over the
box; and a contraction is first analysed at eight of its output cells, and one
whose sampled cells keep more than twice the limit is not analysed over its
whole box (the sample only decides whether to look further; the limit is
applied to the whole box). The fates depend only on the known expressions
that decide them, so along an output axis none of them reads every slice has
the same fates: the analysis runs with those axes cut to their first index,
and its fates are repeated along them.

What the results keep (`may_change = nan_payload`): every finite and infinite
result has the same bits. A sum's fold starts from `+0`, and under
round-to-nearest adding `±0` to an accumulator changes nothing (a `+0`
accumulator stays `+0`), so a term that is zero can be left out; a factor of
exactly one changes nothing. A term with a known zero factor is zero only
while the factors the build does not know are finite (a divisor: nonzero and
not NaN); otherwise it is NaN. So that a NaN is not lost, the dropped terms
are summed again in a guard: per output cell, the product before the zero
times zero, then each later factor the build does not know by its own step
(`(p * 0) * u / v`); known factors that cannot make it NaN are left out, and a
term with a known factor that can is kept. The guard is `+0`, or NaN where a
dropped term was NaN. At every call it is summed once across all cells, over
each distinct value of the indices it reads (for a table `S[i, j]` times
`u[j]`, once per `j`, not once per `(i, j)`). Only when that sum is NaN does a
jump, as a scalar `ifelse` takes, lead to the contraction folded over its
whole box as without the pass, which is then the result; otherwise the result
is the kept sum. A NaN result stays a NaN; its sign and payload are not
promised. A backend without data-dependent control flow (an accelerator's
static program) would compute both and select by the guard sum, with the same
results; the pass is listed only for `tape`.

The fallback was first a per-cell sum of the guards over a second list. That
list held, in the electrolyte sums of the MESA documents, twelve times as many
tuples as the kept terms, and made most of the pass's build time; folding the
whole box behind the jump needs no list and is what the program does without
the pass. For the electrolyte formation document it took the build from 1.06
to 0.70 s (0.19 s without the pass); laying out the known factors once over
the box and listing every guard in one pass over it then took it to 0.54 s.
The program holds the whole fold as well as the kept terms: the benchmark
process's peak memory at the whole column is 116 MB (69 MB without the pass,
97 MB with the per-cell guard list), and at one cell 58 MB (53 MB). Measured again with this fallback at 3%, the MESA
Jacobian at the whole column is 1% faster than with the pass off with the
array parameters at run time and 3% faster with them baked, within the
repeat spread.

**Where they find work in the chemistry column.** With run-time array
parameters on, as the integrator builds its documents, the stoichiometric and
mass-transfer tables are run-time inputs and `sparse_contraction` finds no
known zero in them; it lists the index-filtered sums of the Jacobians.
`static_select` decides the Jacobians' selects on indices. Operator bodies are
reached only for what they know on their own (their literals and indices); a
census of the selects inside calls by condition class is printed by the
kernel benchmark (`--selects`).

**Julia (`native`).** Not yet implemented. The fixtures in
`tests/fixtures/known_at_build/` are the documents both bindings test the
passes on, against the interpreter, at states holding signed zeros,
infinities, NaN, subnormals and values whose products overflow.

### 4.5 Simplification (a document pass that changes no value)

Implemented as `simplification` (esm-libraries-spec §2.5.14,
"Simplification"), default on in every binding, after `power_lowering`. It
rewrites expressions by twelve rules, each exact: every result that is not NaN
keeps its bits, so the pass declares `nan_payload` and a golden computed
without it still holds. The rules remove double negations, move a negation out
of a product, a quotient, a comparison or both branches of an `ifelse`, turn a
sum of a negation into a difference, drop a multiplication or division by one
and a subtraction of `+0`, fold two literals when binary64 computes the result
without rounding, and decide an `ifelse` whose condition is a literal or is
repeated in a branch, or whose branches are equal, where the `ifelse` cannot
give the expression its shape.

**What is left out, and why.** A rewrite that changes a value at some input is
not a rule, however much it would save. On the derivative documents of the
ReSEACT plan (`chemistry.*` and `transport.*`, the derivatives EarthSciASTDiff
writes for the integrator) the candidates buy little: no product there has a
literal zero factor and no sum a literal zero term (EarthSciASTDiff's own
`simplify` already removes them), extracting a common factor from a sum
(`a·b + a·c`) would save about 730 of the 62,065 nodes of the second-order
parameter product, `(x^2)^2 → x^4` about 400 (and after power lowering the
first is two multiplications where the second is three), and deciding an
`ifelse` and grouping same-condition terms of a sum under one `ifelse` about
240. Moving a negation out of a sum is not exact (`(-a) - b` is `+0` where
`-(a + b)` is `-0`, at `a = -b`), nor is dropping a literal `+0` term
(`-0 + 0` is `+0`). Merging a nested first operand into its parent
(`(a·b)·c → *(a, b, c)`) is the same computation (esm-spec §4.2) and would save
about 620 nodes, but it hides the shared sub-tree `a·b` from a backend's
sharing of equal sub-trees, which can cost a multiplication per use; it is not a
rule.

**What it buys.** Expression nodes, counted over the whole document (operator
definitions included) before and after `simplify_expressions`:

| Document | nodes | simplified | distinct sub-trees | simplified |
|---|---|---|---|---|
| chemistry right-hand side | 4,106 | 4,078 (−0.7%) | 1,782 | 1,769 |
| chemistry Jacobian | 3,777 | 3,736 (−1.1%) | 1,486 | 1,469 |
| chemistry VJP | 11,678 | 11,497 (−1.5%) | 5,603 | 5,433 |
| chemistry time derivative | 14,817 | 14,604 (−1.4%) | 4,027 | 3,902 |
| chemistry second-order product, states | 12,161 | 11,933 (−1.9%) | 5,679 | 5,563 |
| chemistry second-order product, parameters | 62,065 | 58,309 (−6.1%) | 20,224 | 18,710 |
| chemistry Hessian, parameters | 12,432 | 12,243 (−1.5%) | 5,850 | 5,684 |
| transport right-hand side | 1,904 | 1,762 (−7.5%) | 954 | 911 |
| transport Jacobian | 15,983 | 15,747 (−1.5%) | 8,417 | 8,255 |

Most of what it removes in the second-order product are the double negations
and the negations of products that differentiating twice writes (`-(-(x))` 908
times), inside the guard `ifelse(x == 0, 0, x·y)` that differentiation writes
for a product. In the transport documents it is the folds of index arithmetic
(`72 - 1`). The documents are large for another reason: their trees hold three
times as many nodes as they have distinct sub-trees (62,065 against 20,224),
because the guard repeats its operand and the branches of a model are
differentiated into each term. Sharing definitions between documents, not
simplification, is what shrinks those.

**End to end.** The Rust integrator ran the ReSEACT plan (an 1,800 s window,
8 threads) with the pass on and off, twice: once at the pass's first version
and once after the first review round (`ce0eb242a`). Every run took the same
143 accepted and 19 rejected steps, and the objective and every component of
the parameter and initial-state gradients (52 and 85,176 values) have the same
bits in all four. The pass fired 6,684 times over the 16 builds.
`simplify_expressions` on the largest document (62,065 nodes) takes 0.24 s in
Rust. The timings, first pair then second:

| | pass on | pass off |
|---|---|---|
| load (builds every document) | 124.4 s, 128.8 s | 123.1 s, 129.8 s |
| forward run | 26.6 s, 28.3 s | 27.5 s, 28.5 s |
| gradient | 97.8 s, 102.9 s | 115.5 s, 103.3 s |

The first pair's gradient gap did not repeat in the second pair, where the two
are 0.4 s apart. Every difference is within the run-to-run noise: the pass
neither slows the load nor speeds up the run.

### 4.6 Reading constant tables where the program holds them (`shared_constants`)

A constant array (an `Instr::ConstArray`, the table of a `const` node) used
to be copied into its slot in the slab before anything read it. A function
program's slab is its execution context's storage, so every context of a
function held its own copy of every table the function reads: a new batched
frame copied frame 0's tables, and a priming call (a call in the CONST or
SEGMENT section, whose context is dropped after it returns) filled the table
again for each call. With `n` such calls into functions reading `O(n)`-entry
tables the copying and the storage were both `O(n²)`.

The pass rewrites every read of a constant array's slot into
`Operand::Const(d)` / `SrcRef::Const(d)`, a read of payload `d` of the
program's constant pool, and deletes the `ConstArray`. A payload is
immutable and shared by every context of the program (`Arc`), so nothing is
copied and no slab storage is colored for it. Each reader resolves the payload
once per instruction (or once per fused group's run), as it resolves a state
variable read in place: whole reads, run-time gathers, fused inputs (an
`InputAt::Const` pointer, the same for every frame and split share), chains,
scalar blocks, row-wise sweeps, call arguments and fault scans. No
per-element indirection is added.

The pass takes a `ConstArray` only when its slot is defined once, outside a
conditional, is an array whose box is the payload's shape at origin 1, is not
exported, and every instruction that reads it reads it through an operand or
a source (not as a raw slot of a lane program, a region base, a scatter or a
`dy` write). Values are unchanged: the reads see the same elements.

A gather of such a payload (or of a slot another such gather defines) whose
value is no larger than the table it comes from — a slice, a reshape, a
permutation, such as `narrow`'s narrow copy of a broadcast table — is
evaluated at build time into a payload of its own, held once on the program,
and read the same way; a value equal to a payload the program already holds
shares it. A gather that broadcasts a table into a larger box stays: fusion
reads it with stride 0, or, for a read that repeats (`ChunkGather::repeat`),
lays one period out per window in the worker's own chunk registers, whatever
the number of execution contexts.

The pass is for the tape only. The XLA emitter can still emit a payload
operand as a literal, but the pass does not run for it.

### 4.7 Regions no element is read from (`covered_regions`)

Regions of a `makearray` may overlap, and later entries overwrite earlier ones
(esm-spec §4.3.2). A generated Jacobian uses this for every entry: a literal
zero over the box, then the entry over the same box. Lowered as written, each
entry is an `Assemble` of two parts, and an `Assemble` closes the fused group
its value is computed in. The program then holds a group, an assembly and a
write for every entry, and pays the fixed cost of each at every call.

The pass does not lower a region whose value is a literal when one later region
covers it entirely. When a region was dropped and the one left covers the whole
array, the lowering returns that region's value, with no assembly. The array's
extent does not change, because the covering region reaches at least as far on
every axis. `fired` counts the dropped regions.

Only literals are dropped. Another covered value could raise a fault, and
§4.3.2 does not say whether an overwritten value's fault must still be raised,
so such a value is lowered as before. A literal that only several later regions
cover together also stays, as does one whose first covering region is more than
eight regions later: the bound keeps the search linear in the regions.

What is dropped depends on the document's form alone, so the pass serves both
backends: the XLA emitter reads the same tape and emits fewer operations of the
kinds it already has.

## 5. Tests

- Rust: unit tests of the registry and the switch syntax
  (`passes.rs`), and a test per backend pass that builds a document with the
  pass off and compares every derivative to the default build bit for bit and
  checks the report (`tests/optimization_passes.rs`).
- Julia: `test/optimization_passes_test.jl`, one testset per backend pass off,
  every pass off, a range-restricted program under the Problem's switches,
  and the refusals.
- Python: `tests/test_optimization_passes.py`, and the pushdown end-to-end test
  run with both spellings of the switch.
- Every binding: the document passes' corpora (`tests/conformance/power_lowering/`,
  `tests/conformance/simplification/`), and for `simplification` a test that
  evaluates random expressions and the corpus's expressions before and after
  the rewrite at signed zeros, infinities, NaN and subnormal values and finds
  the same bits wherever the result is not NaN.
