# earthsci-ast-cli

The `esm` command-line tool for [EarthSciML](https://github.com/EarthSciML)
Abstract Syntax Tree Format (`.esm`) documents: validate, convert,
pretty-print, inspect, test and simulate them. The library underneath is
[`earthsci-ast`](https://crates.io/crates/earthsci-ast).

```bash
cargo install earthsci-ast-cli --features esio
esm --help
```

Prebuilt binaries are attached to each
[GitHub release](https://github.com/EarthSciML/EarthSciAST/releases).

## Math and source formats

`esm pretty` (alias `esm display`) prints a document's equations and
reaction rates as math, in the notation of one of the two ESM source formats:
`--format typst` (Typst math, the default) or `--format markdown` (LaTeX math,
as the ESM Markdown format writes it). `esm convert --to markdown` and
`esm convert --to typst` print the whole document in the ESM Markdown or
Typst source format; `--to json` (the default) and `--to compact-json` write
it as JSON.

```bash
esm pretty model.esm --format markdown
esm convert model.esm --to typst -o model.typ
```

## Time integrators

`esm simulate` integrates a document's differential equations, and `esm test`
its inline tests, on one of two backends. Each is a cargo feature, and they
are additive:

| feature | backend | `--backend` | `esm simulate` | `esm test` |
| --- | --- | --- | --- | --- |
| `diffsol` (default) | [diffsol](https://crates.io/crates/diffsol), the solver `earthsci-ast` links | `diffsol` | yes | yes |
| `integrator` | [EarthSciIntegrator](https://github.com/EarthSciML/EarthSciIntegrator) | `integrator` | yes | yes, [below](#inline-tests-on-the-integrator-esm-test---backend-integrator) |

```bash
# diffsol only (the default)
cargo install earthsci-ast-cli
# EarthSciIntegrator only
cargo install earthsci-ast-cli --no-default-features --features integrator
# both; pick one per run with --backend
cargo install earthsci-ast-cli --features integrator
```

Without `--backend`, `esm simulate` and `esm test` use diffsol when the build
has it and the integrator otherwise. Naming a backend the build lacks is an error that
names the feature to build with. A build with neither still evaluates a
document with no differential equations.

The integrator plans a **run configuration** against the document (how the
right-hand side splits into operators, how they are scheduled, the macro
step) and then runs the plan:

```bash
# Default: the integrator's own schedule ("auto"), inside fixed macro steps
# of --dt seconds (default: a hundredth of the run)
esm simulate model.esm --time 3600 --backend integrator --dt 60 -o out.zarr

# Your own run configuration; its `model` must name model.esm
esm simulate model.esm --time 3600 --backend integrator --run-config run.json

# Keep the plan to inspect it (by default it is written to a temporary
# directory and removed)
esm simulate model.esm --time 3600 --backend integrator --plan-dir plan/
```

For a dynamic simulation on the integrator, `-o` streams to a local Zarr v3
store by default. Use `--format flat` (alias `json`) or `--format grid` for
JSON. The CLI samples the initial state and every fixed macro-step boundary,
including the end. With variable macro steps it samples the initial and final
states. Diffsol supports `--observed` along the trajectory.

EarthSciIntegrator 0.7.0 uses `earthsci-ast` 0.20.

Because the integrator reads the document from disk itself, it also refuses
what it cannot match with the Problem `esm` builds: `--observed`,
`--compiler`, a document whose data sizes an index set differently from the
document's own declaration, and a state it cannot label element by element.

### Inline tests on the integrator: `esm test --backend integrator`

```bash
esm test model.esm --backend integrator
```

Each test that has something to integrate is planned and run by the
integrator; a document with nothing to integrate is evaluated by
`earthsci-ast` as under diffsol.

- **Run configuration.** A document that names its own run configuration
  (`solver.external`) is planned with it. The test's `time_span` replaces the
  configuration's interval; its operators, schedule, methods and tolerances
  are kept, even when they are looser than the test tolerances. When a fixed
  `step.dt` does not land on an assertion time inside the span, and the
  schedule's root does not land on it itself, the macro step is shortened to
  a common divisor of the original step and the required time offsets.
  Inline tests sample in memory and start from each test's initial conditions,
  leaving the run configuration's output and restart destinations alone.
  A document with no run configuration is planned
  with one adaptive leaf over every term (a `coupled` node when it has
  algebraic equations) at the test tolerances (`--reltol`, `--abstol`, the
  document's `solver` block, else `1e-10` and `1e-14`), so nothing is split.
- **Overrides.** Tests over the same interval normally share a plan. The
  integrator builds the initial state with the test's values as defaults
  when evaluating `ic` equations, then applies explicit initial conditions.
  Scalar parameters use the run's parameter vector, and array parameters use
  the documents' runtime slots. If a whole state or shaped parameter has no
  declared default, the test's value can supply it in a temporary document
  copy. The CLI refuses overrides of data-fed parameters and changes to
  parameters the AST build has baked in, such as one a join key reads.
- **Observeds** are read from the integrator's states by the shared
  `earthsci-ast` readout. When a schedule's map updates a parameter, tests can
  still check direct state values. Other assertions after the initial time
  are refused because the integrator's trajectory carries states only.
- `--solver` picks diffsol's method and is refused with the integrator.

A test that injects a discretization (`operator_imports`) is planned from a
copy of the document the runner derived for it, written beside the source
file while the test runs. When the document names a run configuration, the
test uses a temporary copy of that configuration pointing to the derived
document.

### Inline analyses on the integrator: `esm analyze`

```bash
esm analyze model.esm [more.esm ...] [--component NAME] [--analysis ID] [-o results.json]
```

Runs the inline analyses of each document (esm-spec §6.7) on the integrator
(needs the `integrator` feature) and prints their results as one JSON array,
in the shape of esm-spec Appendix A: each analysis's output grid (101 times
over its `time_span`), its runs in sweep order, and the data of each plot.
Each run is planned and integrated as a test is above, with the analysis's
`parameters`, `initial_state` and sweep values as its overrides, at the
document's `solver` tolerances when it gives them, else the planner's.
A parameter the AST build bakes in, which a test may not change, is written
into a temporary copy of the document instead, so a sweep over one plans
each of its values.

A run that fails inside a parameter sweep leaves `null`s in the plot data and
is listed in the analysis's `failures`; it does not change the exit code. An
analysis that fails as a whole (an override key that names nothing, a run
the planner refuses, the failed run of an analysis without a sweep) is
reported in its place as `{"component", "analysis", "error"}`, and `esm
analyze` exits 1. A plot that cannot be drawn carries its own `error`.

### Planning and running separately: `esm plan` and `esm run`

For a large model, planning (deriving each operator's right-hand-side and
Jacobian documents) can take many minutes, and one plan serves every run of
the same configuration. `esm plan` and `esm run` (both need the `integrator`
feature) do the two steps separately, and `esm run` reads the data a model's
`data_sources` name:

```bash
# Plan the run configuration into a plan directory. Optionally replace the
# run configuration's interval (seconds of model time; --duration also takes
# "1 h", "30 min", ...).
esm plan run.json -o plan/
esm plan run.json -o plan/ --start 5400 --duration "2 h"

# Run it. Without -o, prints each state's min, mean and max at the end.
esm run plan/ --cache-dir /path/to/earthsci-data

# Stream states to Zarr. --state selects which (repeat for several),
# and --url SOURCE=TEMPLATE replaces a
# data source's URL template.
esm run plan/ --state Chem.O3 -o out.zarr

# Write the same samples as JSON.
esm run plan/ --state Chem.O3 --format json -o out.json
```

`esm run` finds the model the plan reads data for from `--model`, else the
path `esm plan` recorded, else the plan's `inputs.model.path`. Its download
cache is `--cache-dir`, else `$ESM_CACHE_DIR`, else EarthSciIO's data
directory (`$EARTHSCIDATADIR`). `esm simulate --backend integrator` reads the plan's data
through the same cache (`$ESM_CACHE_DIR`, else EarthSciIO's data directory).

`esm run -o` streams to a fresh local Zarr v3 destination by default. Each
array has time first, followed by the state's declared dimensions. The
integrator writes samples as the run advances and retains only the initial
and final samples in the returned trajectory. Forward-only runs discard each
macro step's tape records and return only the initial and final solver checkpoints.

A run configuration can also define `output.sinks` with a path, optional
group, selected variables, and a sampling cadence. These sinks run with or
without a CLI output path. Relative sink paths resolve from the run
configuration's directory. See the [EarthSciIntegrator output specification](https://github.com/EarthSciML/EarthSciIntegrator/blob/v0.6.0/spec/run-config.md#73-output-and-restart).

With `--format json`, the integrator keeps the requested samples in memory
and the CLI writes them one row at a time. The output has this structure.

```json
{
  "time": [5400, 5700, ...],
  "index_sets": {"lon": 13, "lat": 7, "lev": 72},
  "states": {
    "Chem.O3": {"shape": ["lon", "lat", "lev"], "values": [[...], [...], ...]}
  }
}
```

with one `values` array per output time, column-major over the state's shape
(first index fastest). The plan directory is EarthSciIntegrator's own format;
`esm plan` adds `states.json` with state layout, coordinate metadata, and the
model's path. With plans that lack this file, Zarr takes the state dimensions
from the derived documents and reuses coordinate metadata recorded by configured
sinks. JSON writes `"shape": null`.

## Other features

- `esio`: read the parquet, netcdf and zarr files a document's `data_sources`
  name.
- `xla`: the XLA right-hand-side compiler (`--compiler xla`); see the
  `earthsci-ast` README.

## License

AGPL-3.0-only.
