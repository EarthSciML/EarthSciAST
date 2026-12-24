# earthsci-ast-wasm

EarthSciAST in the browser: the `earthsci-ast` WebAssembly API (the library's
`wasm` feature), served at `/ast/wasm/` by earthsci.dev
(`scripts/build-docs-wasm.sh`). This crate is built from source for the site.

The 0.23.0 bundle omits `IntegratorPlan` while the released
[EarthSciIntegrator](https://github.com/EarthSciML/EarthSciIntegrator) requires
EarthSciAST 0.22.

It is a crate of its own, not a feature of `earthsci-ast`, because
EarthSciIntegrator depends on `earthsci-ast`: linking it into that crate would
be a dependency cycle.

## Build

```bash
RUSTFLAGS='--cfg getrandom_backend="wasm_js" -C target-feature=+simd128' \
  wasm-pack build pkg/earthsci-ast-rs/wasm --release --target web \
  --out-dir out --out-name earthsci_ast --no-pack
```

`simd128` builds with WebAssembly's 128-bit vectors. Leave the flag out (or run
`scripts/build-docs-wasm.sh` with `WASM_SIMD=0`) to build without them. Either
module needs a host with WebAssembly SIMD, because dependencies hold vector
code of their own.

Test (from `pkg/earthsci-ast-rs`, whose `.cargo/config.toml` names the test
runner, with `wasm-bindgen-cli` at the version `wasm/Cargo.lock` resolves).
The crate is a workspace of its own, not a member of the library's, so it is
named by its manifest:

```bash
RUSTFLAGS='--cfg getrandom_backend="wasm_js" -C target-feature=+simd128' \
  cargo test --locked --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml --tests
```

## The integrator API

This API requires the `integrator` feature and compatible dependencies.
Run `scripts/check-browser-wasm-deps.sh --features integrator` from the
repository root to check their resolution before enabling the feature.

```js
import init, * as esm from "/ast/wasm/earthsci_ast.js";
await init();

// Plan a run configuration (EarthSciIntegrator spec/run-config.md) against
// the model its `model` names, both as JSON text. An optional third
// argument, a JSON `time` object, replaces the run configuration's interval.
const plan = esm.IntegratorPlan.plan(runConfigText, modelText);

// Run it. Optionally name the states to return: plan.run(["Chem.O3"]).
const { time, index_sets, states, stats } = plan.run();
// states["Chem.O3"] = { shape: ["x", "y"], values: [[...], ...] }: one array
// per output time (the start and every macro-step boundary), column-major
// over the shape (first index fastest), as `esm run --format json -o` writes.

plan.planJson();   // plan.json
plan.report();     // plan.report.json
const files = plan.files();  // the plan directory: { "plan.json": "...", ... }
plan.free();       // wasm handles are not garbage collected

// A plan made elsewhere (for a large model, `esm plan` natively), from its
// files' text:
const again = esm.IntegratorPlan.fromFiles(files);
```

Errors are thrown as strings: a planner refusal starts `Plan refused:` and
names its code.

Without a filesystem, threads or EarthSciIO, a model must be one document (no
references to other files) with no data-fed parameters; a plan whose model
reads data is refused when it is run. Scoped leaves run on one thread, with
the same results.
