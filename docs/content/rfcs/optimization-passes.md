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
| `may_change` | `nothing`, or `last_bits` (document passes only) |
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

A backend pass changes how one backend executes a program and never what it
computes: every value keeps its bits. It belongs to the backends listed in its
`backends` field. The backends today are:

| backend | binding | where its passes run |
|---|---|---|
| `tape` | Rust | the tape lowering (`simulate_array/tape/lower*`) and `finish_program` |
| `xla` | Rust | the same lowering, emitted without the passes that exist only for the tape executor |
| `native` | Julia | the native compiler's build pipeline (`tree_walk/`) |

Nothing forces every backend to implement a pass: a pass is on for the
backends that list it and absent for the rest. A backend pass may also act at
run time and not only at build time, as long as the bits do not change.

### 2.3 Order

Document passes run in registry order, on the document. Backend passes run in
registry order within each backend's build. In Rust, the lowering passes
(`value_numbering`, `count_fold`) run while the tape is lowered; the others run
in `finish_program` in this order: `const_dedup`, `scan_reads`, `state_layout`,
`reroll`, `narrow`, `prune`, `fuse`, `taken_branch`, `call_batching`. This is
the order the build already used; making them passes did not reorder anything.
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
nothing.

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
| `reroll` | tape | always on for a fused build |
| `narrow` | tape | always on for a fused build |
| `prune` | tape | always on for a fused build |
| `fuse` | tape | on for a fused build (`build_tape_layout(Some(cfg), …)`) |
| `call_batching` | tape | always on |
| `taken_branch` | tape | new (§4.2), off by default |
| `smaller_batches` | tape | new (EarthSciIntegrator#282); cell programs only |
| `kept_reach` | tape | new (§4.3); before it, a kept section ran again whole whenever any parameter changed |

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
