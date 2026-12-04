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

`esm simulate` integrates a document's differential equations on one of two
backends. Each is a cargo feature, and they are additive:

| feature | backend | `--backend` |
| --- | --- | --- |
| `diffsol` (default) | [diffsol](https://crates.io/crates/diffsol), the solver `earthsci-ast` links | `diffsol` |
| `integrator` | [EarthSciIntegrator](https://github.com/EarthSciML/EarthSciIntegrator) | `integrator` |

```bash
# diffsol only (the default)
cargo install earthsci-ast-cli
# EarthSciIntegrator only
cargo install earthsci-ast-cli --no-default-features --features integrator
# both; pick one per run with --backend
cargo install earthsci-ast-cli --features integrator
```

Without `--backend`, `esm simulate` uses diffsol when the build has it and
the integrator otherwise. Naming a backend the build lacks is an error that
names the feature to build with. A build with neither still evaluates a
document with no differential equations.

The integrator plans a **run configuration** against the document (how the
right-hand side splits into operators, how they are scheduled, the macro
step) and then runs the plan:

```bash
# Default: the integrator's own schedule ("auto"), inside fixed macro steps
# of --dt seconds (default: a hundredth of the run)
esm simulate model.esm --time 3600 --backend integrator --dt 60 -o out.json

# Your own run configuration; its `model` must name model.esm
esm simulate model.esm --time 3600 --backend integrator --run-config run.json

# Keep the plan to inspect it (by default it is written to a temporary
# directory and removed)
esm simulate model.esm --time 3600 --backend integrator --plan-dir plan/
```

The integrator's runtime needs a fixed macro step, so a `--run-config` must
give `step.dt`.

With a fixed macro step, the integrator reports the state at the start and
at every macro-step boundary; otherwise at the end of the run. The diffsol
backend alone evaluates `--observed` fields along the trajectory, and
`esm test` runs on diffsol only.

EarthSciIntegrator 0.4.0 reads models with `earthsci-ast` 0.17. For Typst or
Markdown documents that use the new `#operator(…)` or `:::operator{…}`
notation, run `esm convert model.typ -o model.esm` (substitute the input
filename for Markdown) and point the run configuration at `model.esm`.

Because the integrator reads the document from disk itself, it also refuses
what it cannot match with the Problem `esm` builds: `--observed`,
`--compiler`, a document whose data sizes an index set differently from the
document's own declaration, and a state it cannot label element by element.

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

# Write the states at the start and every macro-step boundary; --state
# selects which (repeat for several), and --url SOURCE=TEMPLATE replaces a
# data source's URL template.
esm run plan/ --state Chem.O3 -o out.json
```

`esm run` finds the model the plan reads data for from `--model`, else the
path `esm plan` recorded, else the plan's `inputs.model.path`. Its download
cache is `--cache-dir`, else `$ESM_CACHE_DIR`, else EarthSciIO's data
directory (`$EARTHSCIDATADIR`). `esm simulate --backend integrator` reads the plan's data
through the same cache (`$ESM_CACHE_DIR`, else EarthSciIO's data directory).

`-o` writes JSON:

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
`esm plan` adds `states.json` (each state's index sets, their sizes, and the
model's path), which `esm run` reads to label its output. A plan directory
written by another planner has no `states.json`, and `esm run` then writes each
state's values with `"shape": null`.

## Other features

- `esio`: read the parquet, netcdf and zarr files a document's `data_sources`
  name.
- `xla`: the XLA right-hand-side compiler (`--compiler xla`); see the
  `earthsci-ast` README.

## License

AGPL-3.0-only.
