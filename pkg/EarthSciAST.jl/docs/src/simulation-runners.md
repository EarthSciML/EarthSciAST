```@meta
CurrentModule = EarthSciAST
```

# Simulation Runners

A simulation runner is the machinery that turns canonical-form AST into a
right-hand side. EarthSciAST.jl has several, and which one runs is an explicit
argument: `esm_problem(…; compiler = …)`, over a closed vocabulary
shared with the Python and Rust bindings. `API_SPEC.md` §5.8 is the contract and
`esm-libraries-spec.md` §2.5.10 is the normative text; this page says what each
value means in Julia and how much of it is reachable today.

| `compiler` | Role | Julia runner | Status |
|---|---|---|---|
| `:native` | The universally fast option, with no heavy external dependency — hence the default. Every kernel lands on a codegen, affine or whole-array tier, never a quiet demotion to a per-cell tree walk. It covers the whole evaluable core and refuses by name only the constructs outside its scope: events, implicit equations and SDE noise (`unsupported_construct`; `:mtk` runs the first two) and a spatial operator with no discretization rule (`unlowered_operator`, which every compiler refuses). Any other refusal under `:native` is a defect in this package. | the tiered tree-walk build (`RuntimeGeneratedFunctions` codegen, already a package dependency) | **live.** It is what you get when you name nothing |
| `:interpreter` | Deliberately simple: the correctness check for the other compilers. Every fast tier off, complete over the evaluable core, no performance promise of any kind. | the same tree walk with the per-cell runner for every kernel | **live.** Ask for it by name; no environment variable selects it |
| `:xla` | Specialty: needs a heavy external dependency. StableHLO emitted directly and compiled through Reactant; a hard error on anything it cannot lower. | the direct emitter in the Reactant extension | **live.** `esm_problem(…; compiler = :xla)` with `using Reactant` in the session; `compiler_unavailable` naming Reactant without it |
| `:mtk` | Specialty: only some documents — but it is the one runner that executes **events and implicit equations**. Data handed in at the call, a continuous spatial dimension, a geometry operator and a time derivative of an expression are refused by name. | `ModelingToolkit.System` → `mtkcompile` → `ODEProblem`, through the package extension | **live** with `ModelingToolkit` loaded. `esm_problem(…; compiler = :mtk)`; without the package it is `compiler_unavailable` naming it |
| `:sympy` | Specialty: Python only, and there only for scalar documents. | — | `compiler_unavailable` |
| `:jax` | Specialty: Python only, and needs a heavy external dependency. A right-hand side compiled through JAX. | — | `compiler_unavailable` |

**What is reachable today.** `esm_problem` / `solve` build the tree-walk
evaluator under `:native` or `:interpreter`, the compiled StableHLO program
under `:xla` when Reactant is loaded, and the ModelingToolkit system under
`:mtk` when that package is loaded. Every Julia member of the vocabulary is
reachable from the stable entry point.

No environment variable selects an evaluation strategy. The variables below
are the complete list the package and its extensions read. Each is read at
build (or emission) time; an unset or unparseable value keeps the default.

| Variable | Default | Effect |
|---|---|---|
| `ESS_CODEGEN_NODE_BUDGET` | 64000000 | Cumulative emitted-node budget of one `:native` build. A kernel past it is refused (`compiler_refused_rule`). |
| `ESS_CODEGEN_FN_NODE_CAP` | 20000 | Emitted-node cap of one generated function; larger loop nests are split into sub-functions. `0` disables splitting. |
| `ESS_CODEGEN_SPLIT_TRANSPORT` | unset | `definition` keeps split sub-functions as inner definitions on Julia 1.12 and later; otherwise they are carried by value. |
| `ESS_THREADS_MIN_WORK` | 6000 | Least work (node evaluations) per thread chunk; a section with less than two chunks' worth runs serially. Does not change results. |
| `ESS_CONTRACTION_LOOP_MIN` | 8 | Reduction length at and above which a scalar reduction loops at run time instead of being unrolled. |
| `ESS_ARRAY_CONTRACTION_MIN` | 1024 | Reduction length at and above which the out-of-place build emits a whole-array contraction nest. |
| `EARTHSCI_JULIA_XLA_DEVICE` | `cpu` | The XLA client `compiler = :xla` compiles on (`cpu` or `gpu`); see below. |
| `ESM_DIRECT_EMIT_READ` | `gather` | The `:xla` direct emitter's read lowering (`gather`, `runs`, `always`). Changes the program's shape, not its values. |
| `ESM_DIRECT_GATHER_INDEX_BITS` | 32 | Element width (32 or 64) of the `:xla` emitter's gather indices. |
| `ESM_DIRECT_EMIT_CALLS` | `functions` | How the `:xla` emitter places a template reference: one private function per instance and a call at each use (`functions`), or the body at each use (`inline`). Changes the emitted module's shape, not its values. |
| `ESS_RX_LOCATE`, `ESS_RX_LOCATE_LADDER_MAX` | `auto`, 8 | The traced comparison-count lowering of the Reactant extension and its ladder/affine cut. All lowerings compute the same values. |
| `ESM_TESTS_EXCLUDE` | unset | `run_esm_tests`: `;`- or `:`-separated substrings of document paths to skip. |

Under a strict `:native` the node budget and the function cap are **refusal
boundaries**: crossing one produces `compiler_refused_rule` rather than a quiet
demotion. Moving one off its default can therefore make `:native` refuse an
in-scope document, which the conformance tiers report as a defect.

ModelingToolkit is reached BOTH ways: `compiler = :mtk` builds a problem
through it, and the `ModelingToolkit.System` constructor remains
the direct route for a caller who wants the symbolic system itself. Neither
`:mtk` nor `:xla` is the default — a document run through `esm_problem` with no
`compiler` is run by the tree-walk build.

Each runner consumes canonical-form AST, after the document's rewrite rules
have discretized it, and walks it generically — none contains per-rule-shape
dispatch — and each meets
the [criteria for an official ESS simulation runner](#official-runner-criteria).

## Pathway

The pathway is the same whichever runner builds the right-hand side:

```
.esm JSON
  → load                     # JSON → AST, applying the rewrite rules (esm-spec §9.6)
  → flatten                  # coupled components → one system
  → SIMULATION RUNNER        # the tree-walk build, MTK.System(...), or the emitter
  → solve                    # SciML solver of choice
```

Rule application — the expression-template rewrite rules of esm-spec §9.6,
which is where a spatial operator is discretized — happens while the document
loads ([`lower_expression_templates`](@ref)). After it, the document carries
canonical-form AST. The runner walks that AST generically; it never inspects
rule kinds.

## `tree_walk` — when MTK's compile time becomes prohibitive

[`esm_problem`](@ref) is the entry point, and the Problem it returns carries
everything a run needs:

```julia
using EarthSciAST
using OrdinaryDiffEqTsit5

prob = esm_problem("model.esm", (0.0, 10.0))   # load → flatten → build → seed
sol  = solve(prob, Tsit5())

x_final = sol[Symbol("Model.x")][end]          # indexed BY NAME
```

`prob.var_map` is the state-name → index lookup, for a caller that wants to
probe the raw state vector rather than index the solution by name; `prob.f!`,
`prob.u0`, `prob.p` and `prob.tspan` are the right-hand side, initial state,
parameters and time span the solver receives.

### Reading observeds — `observed_field`

A `Solution` carries the state only. An observed — a variable an algebraic
equation defines — is read off the Problem with [`observed_field`](@ref), which
returns the field as a flat vector in row-major cell order (last index fastest):

```julia
observed_field(prob, "Model.flux")                     # the build-time field
observed_field(prob, "Model.flux"; u = sol.u[end], t = sol.t[end])
```

Without `u` it is the field the build defines, which is only meaningful for a
state-free observed; one that reads the state raises and asks for `u`. With `u`
(any state vector laid out like `prob.u0`) and `t`, it is the observed at that
point of a trajectory. Under `compiler = :native` both come from a program
compiled once per problem and name through the same array cascade as the
right-hand side, so a read costs one pass over the field; the first read of a
name adds an `:observed` row to [`compiler_report`](@ref) (`:output_compiled`),
and an observed native cannot compile is refused by name. Inline-test
assertions and the observed fields a streaming-output sink names
(`sink_observed_names`) are read through the same program, at each saved or
written state. `compiler = :interpreter` answers from the build-time cellwise
evaluator instead, the oracle the compiled program agrees with bit for bit.

Rust's `observed_trajectory(prob, sol, name)` answers the same question for
every saved point of a solution at once (API_SPEC §5.8).

!!! note "`build_evaluator` is removed"
    Use [`esm_problem`](@ref) (`API_SPEC.md` §8 item 23): `prob.f!`,
    `prob.u0`, `prob.p` and `prob.var_map` are what it returned, and
    [`forcing_buffers`](@ref) / [`compiler_report`](@ref) take the Problem.

## `:xla` — the compiled StableHLO right-hand side

With `using Reactant` in the session, `compiler = :xla` builds the document out
of place — the compiled tree-walk intermediate representation is what the
direct emitter lowers — emits StableHLO from it op by op, compiles that program
ONCE per build on an XLA client, and wraps the executable in the in-place
`f!(du, u, p, t)` every Problem carries:

```julia
using EarthSciAST, Reactant, OrdinaryDiffEqTsit5

prob = esm_problem("model.esm", (0.0, 10.0); compiler = :xla)
sol  = solve(prob, Tsit5())                    # every step runs the compiled program
compiler(prob)                                 # :xla
compiler_report(prob)                          # …the rhs_program row names the device
```

`u`, `p` and `t` are program INPUTS, so one compile serves every step, every
stage and every save, and `remake(prob; p = …)` re-parameterizes without a
retrace. The integrator owns `u` and `du` as ordinary host vectors, so each call
copies the state onto the device and the derivative back; keeping the state
resident across steps would mean owning the time loop, which is an integrator
rather than a right-hand side.

`EARTHSCI_JULIA_XLA_DEVICE` picks the client — `cpu` (the default, always
available) or `gpu` — and the build's `compiler_report` records which one ran,
as the tier `:xla_direct_cpu` / `:xla_direct_gpu` on the row for the assembled
program. It is not an evaluation strategy and nothing else reads it: the same
StableHLO module compiles on either platform. Both of its failures are answered
before the document is loaded: any other value is an `ArgumentError` (a typo is
a configuration error, not a missing compiler), and `gpu` in a process with no
GPU client is `compiler_unavailable`.

**A stiff algorithm needs no setting.** A compiled device program cannot be
differentiated on the host, so an `:xla` Problem hands `solve` its own
finite-difference Jacobian and time derivative through the compiled program
(n + 1 calls per Jacobian for n states). `solve(prob, Rosenbrock23())` runs as
written, and so does `run_inline_tests(doc; compiler = :xla)` on a document
that declares `solver.stiffness: "high"`.

**It refuses rather than falls back**, always with a `compiler_refused_rule`
naming the rule and the reason:

* anything the emitter cannot lower, with the construct and the rule it came
  from taken straight off the emitter's own hard error;
* a call whose element type is not `Float64`. `solve` on the Problem never
  makes one, but a caller who builds its own `ODEProblem` from `prob.f!` and
  lets a stiff algorithm forward-differentiate it does; name a finite-difference
  Jacobian there (`autodiff = AutoFiniteDiff()`) or build `compiler = :native`;
* a document binding LIVE FORCING BUFFERS (`param_arrays`, or a discrete data
  provider). The compiled program takes those as arguments and needs them
  re-synced to the device at each cadence boundary, which this entry point does
  not wire yet; the buffer-free form would bake the build-time forcing in as a
  constant and run the whole simulation against it, which is a wrong number with
  nothing in the result to say so. Refused before the build starts.

`compiler = :xla` builds only through `esm_problem`. The lower-level build asked
for `compiler = :xla` in the in-place form is an `ArgumentError`, because the
in-place evaluator is `native`'s and returning it under an `:xla` report would
be a fallback.

### Single-expression entry point — `evaluate_expr`

For callers that need to evaluate one AST expression at a given set of
numeric bindings (e.g. units fixture consumption tests, or `simplify`'s
constant-folding step), [`evaluate_expr`](@ref) reuses the same compile
+ walker pipeline the Problem's build uses:

```julia
val = evaluate_expr(expr, Dict("x" => 2.0, "y" => 3.0))
```

Adding an op to the walker transparently extends `evaluate_expr` — there
is no parallel dispatch table. Unbound variables raise
`UnboundVariableError`; everything else surfaces as `TreeWalkError`.

### Performance characteristics

- **Each equation is lowered once, at build time,** to a compact IR (`_Node`)
  with state slots, parameter positions and literals resolved. Array
  equations become access kernels; under `:native` those are compiled to
  Julia functions (RuntimeGeneratedFunctions) and threaded when Julia runs
  with more than one thread. Array observeds are materialized into buffers
  the right-hand side reads.
- **The right-hand side does not allocate** at `Float64` and is eltype-generic,
  so ForwardDiff runs through it.
- **No structural simplification.** Trade-off: MTK can eliminate observed
  variables, alias-equate states, and tear DAEs; `tree_walk` does not. If
  your model benefits from structural simplification and fits comfortably in
  MTK's compile budget, prefer MTK.

### Supported ops

`tree_walk` consumes canonical-form AST, scalar and `faq` array equations. It
supports the full arithmetic, comparison, logical and elementary-function op set per
`esm-spec` §4:

- Arithmetic: `+`, `-`, `*`, `/`, `^` / `pow`
- Comparison: `<`, `<=`, `>`, `>=`, `==`, `!=`
- Logical: `and`, `or`, `not`, `ifelse`
- Elementary: `sin`, `cos`, `tan`, `asin`, `acos`, `atan` (1- and 2-arg),
  `atan2`, `exp`, `log`, `log10`, `sqrt`, `abs`, `sign`, `floor`, `ceil`,
  n-ary `min`, n-ary `max`
- Constants: `pi` / `π`, `e`

Interpolation, calendar and geometry are `esm:std/*.esm` expression templates
built from these ops, so they need no evaluator support of their own.

Array-typed ops outside a position that consumes them (`faq`, `makearray`,
`reshape`, `transpose`, `concat`) and the value-invention op `distinct` are
refused while the evaluator is
built with `unevaluable_operator`; a spatial `D` or a user op no rewrite rule
lowered is refused with `unlowered_operator` (esm-spec §9.6.6). Either way they must be
discretized, scalarized or materialized **before** the build. The `D` op is only
permitted in equation LHS (the time-derivative marker).

### Errors

[`TreeWalkError`](@ref) is raised when the walker encounters an
unsupported construct. Codes are stable (`E_TREEWALK_*`, plus the two
cross-binding operator codes):

| Code | Cause |
|---|---|
| `unevaluable_operator` | An evaluable-core op the walker has no rule for (an array or value-invention op an earlier stage should have eliminated). Cross-binding code, raised at build (esm-spec §9.6.6). |
| `unlowered_operator` | A rewrite-target op (a spatial or right-hand-side `D`, a user op) that no rewrite rule lowered. Cross-binding code (esm-spec §9.6.6). |
| `E_TREEWALK_UNSUPPORTED_OP` | An internal pipeline defect: a `call` op built in code (it is not part of the format), or an `index` that reached compilation unresolved. |
| `E_TREEWALK_UNSUPPORTED_SHAPE` | Array data that does not fit a variable's declared `shape` (or array data for an unshaped variable), or an array-shaped observed the build cannot own. |
| `unsupported_construct` | The model declares a continuous event, a discrete event, an implicit equation (an expression LHS such as `s - f(s) ~ 0`), or Wiener noise (a parameter whose `update.kind` is `wiener`). The walker runs none of them, so `:native` and `:interpreter` both refuse; `compiler = :mtk` runs the events and implicit equations, and no compiler integrates an SDE (esm-spec §9.6.6). |
| `E_TREEWALK_UNSUPPORTED_EQUATION` | Any other equation LHS that is neither `D(state, wrt=t)` nor an observed-variable assignment. |
| `E_TREEWALK_UNBOUND_VARIABLE` | Free variable is neither a state, parameter, nor `t`. |
| `E_TREEWALK_DUPLICATE_DERIVATIVE` | More than one equation defines `D(state, wrt=t)` for the same state. |
| `E_TREEWALK_OBSERVED_CYCLE` | Observed variables form a substitution cycle. |

## `compiler = :mtk` — events, implicit equations, structural simplification

The `EarthSciASTMTKExt` package extension activates automatically when
`ModelingToolkit` is loaded. It is the one runner that executes continuous
events, discrete events and implicit equations — the constructs the tree walk
refuses with `unsupported_construct` — and the one that performs structural
simplification.

```julia
using EarthSciAST, ModelingToolkit, OrdinaryDiffEqTsit5
prob = esm_problem("sawtooth.esm", (0.0, 2.5); compiler = :mtk)
sol  = solve(prob, Tsit5())           # the event fires; the tree walk refuses this document
```

The build is `ModelingToolkit.System(flatten(file))` → `mtkcompile` →
`ODEProblem`, and `solve` integrates THAT problem, so the compiled system's
events, mass matrix and observed equations are all in force. The
[`EsmProblem`](@ref) around it is the ordinary one: `u0`, `p`, `tspan`,
`var_map`, `callbacks`, `remake`, [`compiler_report`](@ref) and
[`observed_field`](@ref) all work, and streaming-output sinks compose with the
compiled system's own event callbacks rather than replacing them.

ModelingToolkit uses Julia's native operators for symbolic lowering. At poles,
on overflow, and outside the real domain, the IEEE special-value guarantees
in esm-spec §4.2 exclude this runner. For example, a runtime `sqrt(-1)` may
raise `DomainError`.

**What it refuses, by name.** "Only some documents" is a statement about
refusals, not about coverage that drifts. `compiler_refused_rule` names the rule
and the reason for:

* a parameter or field fed by LOADED DATA — a `providers` entry, a
  `const_arrays` / `param_arrays` array handed in at the call, or
  `pushdown_rewrite = true`. A ModelingToolkit system carries symbols and
  equations; a loaded field has nowhere to land in it.
* a CONTINUOUS spatial dimension. That is a PDE, and this binding has no PDE
  constructor. A document already discretized into a `faq` stencil has no
  spatial independent variable and builds normally.
* `D(<expression>)` — a time derivative of an expression credits no state, so it
  is an implicit equation spelled wrong; ModelingToolkit rejects the system and
  this names the equation instead.
* a parameter recomputed by its own `update` rule (`schedule`, `condition`,
  `crossing` with an `expression`) or loaded by a `data` update, a
  coupling-level event, a `faq`-valued initialization equation, and an
  operator the lowering has no arm for. Each would otherwise be dropped or
  fail inside ModelingToolkit.

**Two differences from the other compilers, both deliberate.**

1. **Parameters bake at build.** Every parameter is `:structural` in
   [`parameter_classes`](@ref): its value is read where `mtkcompile` can see it
   and is baked into the compiled problem, so `esm_problem(…; p = …)` sets it
   and `remake(prob; p = …)` refuses, naming the parameter. That is the class's
   ordinary meaning, not a special case.
2. **Solution indexing is ModelingToolkit's own.** A solution carries the
   compiled system as its index provider, so `sol[sym]` takes that system's
   symbols — a flattened `Chem.A` is `Chem_A` there, because a dot is not a
   Julia identifier character. The DOCUMENT's spelling reaches you through
   `prob.var_map` (name → the slot that indexes `sol.u[i]`) and through
   `observed_field(prob, name)`, which answers out of the compiled system's
   observed equations. Substituting a translating index provider breaks
   ModelingToolkit's own initialization, which reads that field back as a
   `System`.

`ModelingToolkit.System(model)` remains the direct route to the symbolic system
itself (ODE systems only; a system with a continuous spatial dimension is
refused). See
[ModelingToolkit / Catalyst integration](index.md#ModelingToolkit-/-Catalyst-integration)
in the manual home page.

## [Official-runner criteria](@id official-runner-criteria)

A simulation runner qualifies as an *official ESS Julia simulation runner*
if and only if all of:

1. It is **documented as such** in the binding's official docs.
2. It **consumes the AST directly** — no shortcut to imperative compute, no
   materialized rule output that bypasses the AST.
3. It has **no per-rule-shape dispatch** in the runner itself. Rule
   application happens while the document loads; the runner receives canonical-form
   AST and walks it generically. There is no `if rule.kind == "..." then ...`
   branching inside the runner.
4. It has a **documented use case** — when to choose it over the other
   runners.
5. It is **invokable as a public simulation API** by users (not just by
   tests).

The tree-walk build and the MTK path both meet all five.
