# EarthSci Toolkit - Rust Implementation

Rust implementation of the EarthSciML Abstract Syntax Tree Format (ESM).

## Features

- **Core**: Parse, serialize, Markdown and Typst source text, substitute, validate (schema + structural)
- **Analysis**: Unit checking, stoichiometric matrices, structural validation, component graphs
- **Simulation**: diffsol-backed ODE integration plus a vectorized array/PDE runtime
- **CLI Tool**: `esm` command-line interface for validation, conversion, analysis, and simulation
- **WASM**: WebAssembly compilation for in-browser loading, validation, and 0-D simulation
- **Conformance**: Adapter binaries for the cross-language conformance harness

## Installation

### As a Library

Add this to your `Cargo.toml`:

```toml
[dependencies]
earthsci-ast = "0.3"
```

### As a CLI Tool

The `esm` tool is its own crate, `earthsci-ast-cli` (in `cli/`):

```bash
cargo install earthsci-ast-cli --features esio
```

(`esio` links the EarthSciIO data readers, so `esm` can run documents whose
parameters read `data_sources` (parquet, netcdf, zarr, ...); without it `esm`
refuses such a document. The prebuilt binaries attached to each GitHub release
include it. For the time integrators `esm simulate` can run on, see
[`cli/README.md`](cli/README.md).)

### For WASM

```bash
wasm-pack build --target web --features wasm
```

That is the library's API alone. The module earthsci.dev serves adds
EarthSciIntegrator's plan and run; it is the crate in [`wasm/`](wasm/README.md)
(`earthsci-ast-wasm`).

## Usage

### Library

```rust
use earthsci_ast::{load_path, to_json, validate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Load an ESM file (parses, schema-validates, and runs the load-time
    // lowering passes). `load_string` does the same from a JSON string.
    let esm_file = load_path("model.esm")?;

    // Validate it (structural checks on the typed representation)
    let validation_result = validate(&esm_file);
    if !validation_result.is_valid {
        for error in &validation_result.structural_errors {
            println!("Error: {}", error.message);
        }
    }

    // Serialize it back (`write_path` writes it to a file)
    let json = to_json(&esm_file)?;
    println!("{json}");
    Ok(())
}
```

To simulate, build a problem and solve it:

```rust
use earthsci_ast::{ProblemOptions, SolveOptions, esm_problem, solve};
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let prob = esm_problem(
        Path::new("model.esm"),
        (0.0, 10.0),
        ProblemOptions::default(), // parameter and initial-condition overrides go here
    )?;
    let sol = solve(&prob, &SolveOptions::default())?;
    println!("{} output points", sol.time.len());
    Ok(())
}
```

The Rust diffsol backend defaults to the implicit BDF solver, including for
documents with `"solver": {"stiffness": "high"}`. The stiffness hint leaves
the selected algorithm in place. Library callers can select another method
through `SolveOptions::alg`. The `solver.abstol` and `solver.reltol` fields
supply integration tolerances when the caller leaves them unset.

### CLI

```bash
# Validate an ESM file
esm validate model.esm

# Convert to compact JSON
esm convert model.esm -o model_compact.json --to compact-json

# Print the equations as math: typst (the default) or markdown (LaTeX)
esm pretty model.esm -f markdown

# Run a simulation
esm simulate model.esm --time 10 -o results.json

# ... on EarthSciIntegrator instead of diffsol (a build with the
# `integrator` feature; see cli/README.md)
esm simulate model.esm --time 10 --backend integrator -o results.zarr

# ... or plan an EarthSciIntegrator run configuration once and run the plan
# (for large models, whose planning takes minutes; see cli/README.md)
esm plan run.json -o plan/
esm run plan/ -o results.zarr

# Write GRIDDED output: dimension-labeled, row-major [time, ...spatial]
# arrays with CF coordinates, plus the named observed fields alongside the
# state (repeat --observed for several). On a document with nothing to
# integrate, only the named fields' dependency cone is evaluated.
esm simulate model.esm --time 10 --observed flux --format grid -o results.json

# Batch-validate a directory of fixtures
esm validate-fixtures tests/valid --recursive

# Show file information
esm info model.esm
```

Run `esm --help` for the full command list.

## Examples

Runnable examples live in `examples/` (`cargo run --example <name>`):
`pde_conformance`, `canonical_expand`, `segmented_refresh_solve`,
and `unit_validation`.

## Building

### Library and CLI

```bash
cargo build --release
```

### WASM

```bash
wasm-pack build --target web --features wasm
```

## Development

Run tests (`cargo test` in this directory selects the library; the `esm`
tool's tests are the `earthsci-ast-cli` package's):

```bash
cargo test
cargo test -p earthsci-ast-cli
```

Run tests with all features:

```bash
cargo test --all-features
```

Run benchmarks (the bench target is gated behind the `benchmarks` feature, so
a plain `cargo bench` builds nothing):

```bash
cargo bench --features benchmarks
```

Format code:

```bash
cargo fmt
```

Lint:

```bash
# The default lint workflow covers features that build without XLA.
cargo clippy --all-targets --features \
  conformance-adapters,wasm,benchmarks,esio,integrator \
  -- -D warnings

# Run the XLA workflow's lint after configuring the extension and libclang.
cargo clippy --all-targets --features conformance-adapters,xla -- -D warnings
cargo clippy -p earthsci-ast-cli --all-targets --features xla -- -D warnings
```

## Cargo features

- `default`: `solve`
- `solve`: the diffsol ODE solver behind `solve` / `init` /
  `solve_to_completion` (building an `EsmProblem` and computing its
  `initial_state` never need it)
- `wasm`: WebAssembly bindings (requires wasm-bindgen)
- `benchmarks`: enables the criterion bench target
- `conformance-adapters`: the cross-language conformance adapter binaries
- `esio`: the EarthSciIO data-provider bridge
- `xla`: the compiled right-hand-side backend (see below)

## Join-gate tuning (`ESS_*` environment variables)

An aggregate carrying a `join` clause (`CONFORMANCE_SPEC.md` §5.5.6 / §5.5.8)
drives its contraction from a candidate pair index instead of walking the full
product. Five variables tune that, read once per thread on first use. **They
change cost, never an answer** — every `on` clause is also lowered into the
node's `filter`, so switching any of this off widens the walk and the filter
still decides. That is what the differential tests assert, arm against arm.

| variable | default | effect |
|---|---|---|
| `ESS_JOIN_GATE_DISABLE` | unset | `1` turns the driver off entirely: every gated aggregate walks the untouched full product. The "before" arm of the gate benchmarks. |
| `ESS_JOIN_GATE_STATS` | unset | `1` reports each node's gates, and each gate the planner declined, on stderr. |
| `ESS_GATE_CACHE_PAIRS` | `4000000` | Resident-pair budget for each gate-index cache, counted in pair-equivalents of 16 B — roughly 64 MB per cache. `0` retains nothing beyond what a live gate holds, so every evaluation rebuilds. |
| `ESS_GATE_PLAN_RATIO` | `4` | How far a gate may overshoot the pair-space it could narrow before the planner declines to build it. A gate is weighed only against what SIBLING gates left reachable, so one whose symbols nothing else touches is never declined. |
| `ESS_GATE_PLAN_FLOOR` | `1000000` | A gate matching fewer pairs than this is never declined, whatever the ratio says. The reachable-space estimate is an upper bound, and being wrong about a small gate costs more than it saves. |

Everything else spelled `ESS_*` in this crate (the tape, vectorizer and CSE
switches) is an undocumented escape hatch for bisecting a suspected codegen
bug, not a supported knob.

## Compiled right-hand side (`xla` feature)

`simulate_array::tape` compiles a model's observed + RHS rules into a flat
instruction program. With the **non-default** `xla` feature that program can
also be emitted as an XLA computation

```text
rhs(u: f64[N], p: f64[M], t: f64[]) -> du: f64[N]
```

and run through PJRT (`earthsci_ast::xla_runtime`), instead of being
interpreted by the slab executor.

**A caller reaches it by NAME.** `esm_problem` with `compiler:
Some(Compiler::Xla)` builds an `EsmProblem` whose right-hand side is that executable
(API_SPEC §5.8), and `solve` on it integrates through XLA:

```rust
let prob = esm_problem(path, (0.0, 1.0), ProblemOptions {
    compiler: Some(Compiler::Xla),
    ..Default::default()
})?;
assert_eq!(prob.compiler(), Compiler::Xla);
let sol = solve(&prob, &SolveOptions::default())?;
```

Which passes go through XLA, and which do not:

| Pass | Under `compiler = Xla` |
|---|---|
| the right-hand side `f(u, p, t)` | the emitted XLA executable |
| the finite-difference Jacobian an implicit solve differences | the same executable, twice per Jacobian call |
| constants and static observeds materialized at construction | the tape the emitter was built from |
| the per-segment seed, and the build-inspection snapshot | the same tape |
| the observeds reported at output times | the same tape |

The emitted program's only output is `du`, which is why the observed passes
are not in it. They are served from the *same* lowered form rather than from
the whole-array overlay beneath it, so there is one evaluator and not two —
and a rule that did not lower to the tape is refused before the emitter is
reached, so the refusal names the rule and its cadence tier.

Four properties are deliberate:

* **No fallback.** A model carrying any rule the emitter cannot lower is a
  hard error naming the rule and the reason, never a partly-interpreted run.
  The `compiled_rhs` conformance tier records such a model as a named
  refusal, and under `compiler = Xla` it is a `compiler_refused_rule` at
  construction. An `EsmProblem` that names `xla` and carries no compiled program
  refuses too; the tape is never run under another compiler's name.
* **Availability is a fact about the build, not the document.** Without the
  `xla` feature, or without an XLA runtime this process can start,
  `esm_problem` answers `SimulateError::CompilerUnavailable` naming what to
  build — before it looks at the document.
* **Numerical, not bitwise, agreement.** XLA's `exp`/`log`/`pow` are not
  Rust's libm, and XLA's `reduce` does not pin a summation order. The
  tolerance classes of `tests/conformance/compiled_rhs/README.md` (one
  right-hand side) and `tests/conformance/compiler_agreement/README.md` (a
  whole run) are the contract. Rust is `bindings_required` for `xla` in the
  latter, on a build that has the feature and the extension.
* **One compile per `EsmProblem`.** The executable is emitted and compiled at
  construction and shared by every segment and every Jacobian call; nothing
  recompiles per step.

### Setup

The feature links a prebuilt `xla_extension` release (144 MB for CPU), which
this repository does **not** vendor. Fetch it once, outside the checkout:

```bash
scripts/fetch-xla-extension.sh --variant cpu        # or --variant cuda12
export XLA_EXTENSION_DIR=$HOME/.cache/earthsci/xla/xla_extension-0.10.0-cpu/xla_extension
```

The script verifies a pinned SHA-256 before unpacking and prints the exact
`export` line for the directory it chose.

Building also needs a C++ toolchain and libclang for the `xla` crate's
bindgen step:

```bash
export LIBCLANG_PATH=/path/to/llvm/lib          # directory holding libclang.so
cargo build --features xla
cargo test  --features xla
```

`build.rs` bakes `$XLA_EXTENSION_DIR/lib` into this crate's binaries, cdylib,
unit and integration tests, examples and benches as an rpath, so none of those has to carry
`LD_LIBRARY_PATH` at run time (`readelf -d <binary> | grep RUNPATH` to check).
The one exception is doctests: rustdoc links its own test binary and a build
script's link arguments do not reach it, so with the feature on that binary
fails to load the extension. Either skip the doc step or give it the path:

```bash
cargo test --features xla --lib --tests                       # everything but doctests
LD_LIBRARY_PATH="$XLA_EXTENSION_DIR/lib" cargo test --features xla --doc
```

A default build neither links the extension nor needs any of this:
`cargo check --all-targets` with default features stays green on a machine
that has never heard of XLA.

### Running on a GPU

`EARTHSCI_XLA_PLATFORM=gpu` (or `=cuda`) selects a GPU PJRT client;
`EARTHSCI_XLA_GPU_MEMORY_FRACTION` (default 0.75) and
`EARTHSCI_XLA_GPU_PREALLOCATE=1` tune its allocator. CPU is the default.

A GPU run needs two things beyond a CPU one, and they fail in different
places:

1. **the CUDA extension.** `scripts/fetch-xla-extension.sh --variant cuda12`,
   then rebuild — `build.rs` bakes the rpath at BUILD time, so pointing
   `XLA_EXTENSION_DIR` at the CUDA tree after the fact changes nothing. With
   the CPU extension, `EARTHSCI_XLA_PLATFORM=gpu` fails inside
   `xla_runtime::client()` with a message that says which case it looks like.
2. **the CUDA shared libraries the CUDA extension hard-links.** cuDNN, NCCL,
   nvshmem, cuBLAS, cuFFT, cuSPARSE, nvJitLink, the CUDA runtime and NVRTC are
   `DT_NEEDED` entries, not `dlopen` calls, so the dynamic loader wants all of
   them before `main` runs whether or not the program uses any. A stock node
   with a driver and a toolkit does not have them. A missing one is therefore
   NOT a Rust error — it is `error while loading shared libraries:
   libcudnn.so.9` and no output at all.

   `scripts/setup-xla-gpu-libs.sh --prefix <dir outside the repo>` builds a
   directory that satisfies every one of them from pinned NVIDIA wheels, plus
   the `ptxas` XLA needs to assemble its kernels (without which every GPU
   compilation fails with "No PTX compilation provider is available"), and
   prints the lines to export:

   ```bash
   scripts/fetch-xla-extension.sh --variant cuda12 --dest "$HOME/xla"
   export XLA_EXTENSION_DIR=$HOME/xla/xla_extension-0.10.0-cuda12/xla_extension
   cargo build --features conformance-adapters,xla   # rpath baked here

   eval "$(scripts/setup-xla-gpu-libs.sh --prefix "$HOME/xla-gpu-libs" --quiet)"
   # -> LD_LIBRARY_PATH, XLA_FLAGS=--xla_gpu_cuda_data_dir=..., EARTHSCI_XLA_PLATFORM=gpu
   ```

   The script also builds a stub for `nvshmem_transport_ibrc.so.3`: the
   extension names that soname and the nvshmem wheel ships its transports at
   ABI 6. Nothing calls into the transport on ONE node, so a stub satisfies
   the loader; it would be wrong for a multi-node nvshmem collective, and the
   generated file says so.

On a batch system the job needs a GPU, real-disk scratch, and the exports
above — generically:

```bash
#SBATCH --gres=gpu:1
#SBATCH --mem=24000
export TMPDIR=<a real-disk directory>        # XLA writes compilation scratch here;
                                             # a RAM-backed /tmp is an OOM kill
source <the exports printed by setup-xla-gpu-libs.sh>
cargo test --release --features conformance-adapters,xla --test integration xla_compiled_rhs:: \
  -- --nocapture --test-threads=1
```

`tests/xla_compiled_rhs.rs` has a GPU arm that runs the whole `compiled_rhs`
tier when `EARTHSCI_XLA_PLATFORM=gpu` is set and skips with a message
otherwise. It checks the client's platform NAME before any fixture, so a build
that silently fell back to CPU fails rather than passing.

`earthsci-xla-device-probe` (a `xla`-feature binary) reports what the client
picked and what a device costs: `devices`, `largest`, `residency
<fixture.esm> [iters]`, `multidevice`.

### Device-resident state

`CompiledRhs::eval(u, p, t)` is a pure function of host data: it uploads the
state and parameters, runs, and downloads the derivative. That is right for
the conformance tier, which evaluates unrelated probe states, and wrong for a
solver, which evaluates a state it just produced — there the two transfers per
call move the same numbers off the device and straight back on.

`CompiledRhs::on_device(u, p)` returns a `DeviceRhs` that splits the transfer
from the evaluation:

```rust,ignore
let rhs = CompiledRhs::compile(&model)?;          // once per model
let mut dev = rhs.on_device(&u0, &params)?;       // one upload
for k in 0..steps {
    dev.euler_step(t0 + dt * k as f64, dt)?;      // rhs + update, entirely on device
}
let u = dev.state_to_host()?;                     // one download
```

* `eval_at(t)` runs against the buffers already on the device and leaves the
  derivative there; nothing crosses to the host.
* `du_to_host()` / `state_to_host()` are the transfers, made explicit — call
  them when you want the numbers, not once per step.
* `du_device()` hands the resident derivative to another device computation.
* `set_state(u)` re-uploads from the host, for a caller that is not stepping.
* `euler_step(t, dt)` does `u <- u + dt * f(u, p, t)` through a second tiny
  compiled program, so the loop above has no transfer in it at all. It is
  there to make the residency usable, not because explicit Euler is a good
  integrator: a real solver would fuse its stage into the emitted program.

`t` is re-uploaded every call — it is one scalar, and keeping it resident
would cost another compiled program to advance it.

### Multi-device: not available through `xla` 0.4.4

Sharding a model's state across several GPUs is **not reachable** from this
crate version, and the gap is in the crate's C++ shim (`xla_rs/xla_rs.cc`),
not in XLA:

* `compile` constructs `CompileOptions options;` and passes it unchanged, so
  every executable is built with `num_replicas = 1`, `num_partitions = 1`,
  `use_spmd_partitioning = false` and the default device assignment. None of
  those is settable from Rust.
* `execute` and `execute_b` both call `exe->Execute({input_buffer_ptrs},
  options)` — one argument group, i.e. one replica. A replicated executable
  could not be fed even if one could be built.
* `XlaBuilder::SetSharding` / `OpSharding` are not wrapped, so the emitter
  cannot annotate operations for SPMD partitioning.

What IS reachable: `PjRtClient::devices` / `addressable_devices`,
`buffer_from_host_buffer(.., Some(&device))` to place a buffer on a chosen
device, and `PjRtBuffer::copy_to_device`. `earthsci-xla-device-probe
multidevice` prints what each of these does on the machine you run it on.
Until the shim grows the three items above, use one process per GPU
(`CUDA_VISIBLE_DEVICES`) for independent work.

## License

MIT

## Contributing

Please see the main repository for contribution guidelines.
