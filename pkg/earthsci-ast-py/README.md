# ESM Format - Python Package

A Python package for handling Earth System Model serialization and mathematical
expressions.

## Installation

```bash
pip install -e .
```

The base install is the **format** library — parse, validate, serialize,
display, canonicalize, graph, edit, flatten, classify — and pulls no netCDF or
solver stack. The heavier tiers are opt-in extras:

```bash
pip install "earthsci-ast[data]"      # xarray + netcdf4: the grid/static readers
pip install "earthsci-ast[simulate]"  # scipy: the ODE solver behind `solve`
pip install "earthsci-ast[jax]"       # JAX: `compiler="jax"` (Python 3.12 or newer)
pip install "earthsci-ast[plot]"      # matplotlib: Solution.plot
```

This mirrors the Rust crate's non-default `esio` / `solve` features and Julia's
package extensions. `earthsci_ast.data_sources` itself ships in the base
install: URL templates, time resolution, mirror fallback, the cache index, unit
conversion and the CSV/JSON `points` loader all work without `[data]` — only
the xarray-backed openers need it, and they say so by name if it is missing.

## Features

- Type definitions for mathematical expressions and equations
- Model variable and equation representations
- Chemical species and reaction system modeling
- Event system for continuous and discrete events
- Data loading and mathematical operators
- Coupling between model components
- Computational domain and solver specifications
- Comprehensive metadata support

## Usage

```python
from earthsci_ast import Equation, ExprNode, Model, ModelVariable

# Create mathematical expressions
expr = ExprNode(op="+", args=[1, 2])

# Define model variables: an `unknown` the solver solves for, or a `parameter`
var = ModelVariable(type="unknown", units="kg/m^3", description="Concentration")

# Build models: dc/dt = -0.1 c
decay = Equation(
    lhs=ExprNode(op="D", args=["c"], wrt="t"),
    rhs=ExprNode(op="*", args=[-0.1, "c"]),
)
model = Model(name="MyModel", variables={"c": var}, equations=[decay])
```

## Simulation interface contract

The Python binding's simulation surface is one noun and one verb —
`esm_problem(input, tspan, ...)` builds, `solve(prob, ...)` runs
(esm-libraries-spec §2.5): the per-document build is kept apart from the
per-run integration, so one Problem can be solved many times.

This is **not** a 0-D-only ODE solver. It is a runner for the post-discretize
canonical AST: spatial dimensions are folded into array dimensions, and the
only independent variable that remains at run time is `t`. Once a system has been discretized, the binding
evaluates `faq`-rich ASTs end-to-end (reshape / transpose / concat /
broadcast / index / elementwise stencils), so PDEs, 2-D and 3-D grids, and
mixed ODE/algebraic systems are all in scope.

### Running inline tests through a derivative discontinuity

SciPy's default LSODA method can take many tiny steps around a hard clamp.
When LSODA makes negligible progress in a self-contained inline test, the
runner retries the same problem with BDF at the requested tolerances. You can
also select BDF directly. For example, from the root of EarthSciModels:

```python
from earthsci_ast.inline_tests import run_inline_tests

results = run_inline_tests("components/environmental_transport/puff.esm", method="BDF")
```

This runs all 28 Puff assertions, including the two vertical boundary tests.

### What `esm_problem()` accepts

`esm_problem(input, tspan, ...)` enforces a single rule on its input:

- `flat.independent_variables == ['t']`.

If any spatial independent variable is still present (`x`, `y`, `z`, or any
named axis other than `t`), `esm_problem()` raises
`UnsupportedDimensionalityError` (`problem.py` — the dimensionality guard).

This rejection is **not** a tier limit — it is an interface contract. The
contract is: if your system has a spatial axis, **discretize it first**.

### What "discretize" means here

Spatial discretization is expressed as **template expressions** —
`expression_templates` carrying `match` rewrite rules, applied via
`apply_expression_template`. A continuous-form ESM document — equations using
`grad`, `div`, `laplacian`, `flux_1d_ppm`, and the rest of the spatial-operator
vocabulary — carries the discretization templates (authored inline or imported
from a discretization template library such as the EarthSciDiscretizations
catalog) that rewrite those operators into the canonical post-discretize form:

- spatial operators are replaced with explicit stencils built from `faq`,
  `index`, and the elementwise op set;
- the spatial axis becomes an array dimension on each state variable;
- the only remaining independent variable is `t`.

This is **not** a separate external pass: the binding runs
the template rewrite itself, at load time (the §9.6 rewrite fixpoint), and
Python, Julia, and Rust all do it identically. The discretized document is what
`esm_problem()` consumes. Inside the Python binding, the array-op path is
`_simulate_with_numpy` in `simulation_array.py` (delegates to the NumPy AST
interpreter in `numpy_interpreter.py`). It walks the AST per cell against a flat
state vector and integrates with SciPy's `solve_ivp`.

### What you do not do

- You do **not** write the PDE form (with `grad` / `div` / `laplacian`)
  directly into a fixture and build a Problem from it. That fails the
  guard.
- You do **not** need a separate "PDE backend" — the same `esm_problem()` /
  `solve()` pair handles 0-D ODEs, mixed ODE/algebraic systems, and post-discretize
  PDEs of arbitrary dimensionality, because the post-discretize AST is
  uniform in shape regardless of the original spatial topology.

### Worked example: 1-D diffusion (post-discretize)

This example uses an already-discretized document (assume the discretization
templates have already been applied) and shows the shape `esm_problem()`
actually consumes. The model
is a 1-D diffusion stencil on a 10-cell grid where the spatial axis has
been folded into the array index of `u`:

```python
from earthsci_ast import ReturnCode, esm_problem, load_path, solve

# Load a post-discretize PDE fixture (the path is relative to the repository
# root). The 1-D spatial axis has been folded into the array dimension of u,
# so `independent_variables == ['t']`.
file = load_path("tests/fixtures/faq/03_1d_stencil_mass_conservation.esm")

# A delta spike at u[5]; everything else zero.
u0 = {f"u[{i}]": (1.0 if i == 5 else 0.0) for i in range(1, 11)}

prob = esm_problem(file, (0.0, 0.5), u0=u0)
sol = solve(prob, alg="RK45")

assert sol.retcode is ReturnCode.Success
# A solution is indexed BY NAME: sol["Diff1D.u[5]"] is that cell's trajectory.
# sol.vars still lists "Diff1D.u[1]" .. "Diff1D.u[10]" and sol.y is the
# positional block, shape (n_vars, n_times). Mass should be conserved to
# interior tolerance: sum_i u[i](t) ≈ sum_i u[i](0) = 1.0.
```

Inside the fixture, the interior stencil is a `faq` over `i in 2..9`
with body `u[i-1] - 2*u[i] + u[i+1]`, plus scalar boundary equations for
`u[1]` and `u[10]`. That is the canonical post-discretize shape: every
spatial term is an explicit `faq`, no `grad` / `div` / `laplacian`
nodes survive. The full pipeline for a user-authored continuous PDE is:

```
.esm (continuous form + discretization templates, with grad/div/laplacian)
  → load-time template rewrite (§9.6 fixpoint lowers spatial ops to `faq` stencils)
  → earthsci_ast.esm_problem() / solve()  (NumPy interpreter integrates with SciPy)
```

For more end-to-end discretized fixtures, see the repository's
`tests/fixtures/faq/` (1-D, 2-D, makearray, reshape, transpose,
concat, broadcast); `tests/test_faq_simulation.py` runs every
fixture's declared assertions through `esm_problem()` / `solve()` and is the
conformance contract for the array-op path.

### Vocabulary

`solve` takes the SciML spellings in every binding (API_SPEC §4), not SciPy's:
`alg` (not `method`), `abstol` (not `atol`), `reltol` (not `rtol`), `saveat`
(not `t_eval`). Defaults are `reltol=1e-4`, `abstol=1e-6`, shared by every
binding; pass tighter tolerances when accuracy matters. A run reports
`sol.retcode`, a `ReturnCode` — `Success`, `MaxIters`, `Unstable`,
`Terminated`, `Failure` — never a boolean beside a sentence.

Other verbs on the same noun: `remake(prob, p=..., u0=..., tspan=...)` rebuilds
a Problem with substitutions and shares everything the substitution cannot have
invalidated; `callbacks(prob)` reads back the Problem's callback set (a
`callback` passed to `solve` REPLACES it, so this is how you extend it);
`init` / `step` / `solve_all` expose the stepping lifecycle; `EnsembleProblem`
sweeps a family; `observed_field(prob, name)` reads a build-time observed.

The solver is optional (esm-libraries-spec §2.5.9): `pip install
earthsci-ast[simulate]`. Building a Problem never needs SciPy — only `solve`,
`init`, `step` and `solve_all` do.

### The `jax` compiler and its programs

`esm_problem(..., compiler="jax")` compiles the right-hand side through JAX, which
needs the `jax` extra and 64-bit mode (`JAX_ENABLE_X64=1`). It is the compiler for a
host that runs its own integrator:

- `rhs_program(prob)` is the right-hand side as an immutable, thread-safe value,
  `prog(u, aux, p, t, forcing)`. `select`, `restrict`, `lanes` and `cell_program`
  derive from it the program of one operator, of a tile, and of a list of cells;
  `halo` and `element_reads` say what a program reads.
- `compile_kernels(prob, specs)` compiles single expressions, and what
  `esm_problem(..., strip=...)` took out of the document, with the same arguments.
- `initial_state(prob)` is the state a solve starts from.
- Every program has a `fragment`: the same computation as a pure function that is
  not compiled, for use inside another JAX computation. A call checks its
  arguments; the caller of a fragment checks that parameters and forcing in
  `baked_parameters` and `baked_forcing` keep their values, that cells lie in the
  domain, and the record of run-time checks the fragment returns.
- `runtime_array_parameters` makes shaped parameters inputs of a call.
- Variables declared `"Float32"` are evaluated and stored in binary32. The other
  compilers refuse them (`float32_unsupported`).

A rule the compiler cannot lower is refused when the Problem is built
(`compiler_refused_rule`), and under another compiler the entry points above raise
`compiler_unavailable`. The guide
[`docs/api/guides/python-jax.md`](../../docs/api/guides/python-jax.md) shows each of
them, and API_SPEC §5.8 is the specification.

## Development

Install development dependencies:

```bash
pip install -e .[dev]
```

Run tests:

```bash
pytest
```
