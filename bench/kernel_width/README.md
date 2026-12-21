# Kernel cost against batch width

How the cost of one evaluation of a document grows with the number of cells
the call covers (its *width*), through the entry points a runtime calls, in
Rust (the tape of the `native` compiler) and in Julia (the code the `native`
compiler generates). It answers, per document: what does a call cost
whatever its width (the fixed cost), what does each further cell cost, and
of that, how much is the arithmetic itself and how much is the interpreter's
work around it.

## Running it

Rust, from `pkg/earthsci-ast-rs`:

```sh
cargo run --release --example kernel_width -- --calibrate calibration.json
cargo run --release --example kernel_width -- <document.esm> <state.json> --json out.json
```

Julia, with an environment that has `EarthSciAST` and `JSON`:

```sh
julia --project=<env> -t 1 bench/kernel_width/kernel_width.jl <document.esm> <state.json> --json out.json
```

Both take the same options:

| Option | Meaning | Default |
| --- | --- | --- |
| `--widths 1,8,59,512` | the widths of the cell and lane calls | `1,8,59,512` |
| `--entries whole,cells,lanes` | the entry points to time | all three |
| `--sets lev,bin` | the cell sets | the state file's `cell_sets`, else the sets every state carries |
| `--lane-kind columns\|cells` | the lane program's kind | `columns` |
| `--min-time 1.0` | seconds of timed calls per row (at least five batches) | `1.0` |
| `--no-runtime-array-parameters` | array parameters as constants, not forcing slots | runtime, as the integrator builds them |
| `--same-cells` (Rust only) | evaluate the first `width` cells at every call of the cell entry | successive calls take successive runs of `width` cells, wrapping around |
| `--chunk N` (Julia only) | the chunk of the cell and lane programs | the width |

The cell entry moves through the cells from call to call, as a runtime
evaluates a document cell after cell: inputs that differ between cells then
reach the program as in a run (a kept section that reads one runs again),
and a call does not find the previous call's cells in the cache.

A document that relies on the runtime to give some unknowns their initial
values (a planner's derived document) is built again with those unknowns set
to zero; the state file then gives their values. Relative paths in the
document (data files, imports) resolve from the working directory, so run it
from the directory the documents' runtime runs from.

`report.py` turns the JSON files of a set of documents into the tables of
the report:

```sh
python3 bench/kernel_width/report.py --rust <rust dir> --julia "chunk = width=<julia dir>" > report.md
```

`--perf <dir>` adds a sampling profile's share of the C maths library
to the split of each call (below). Collect it on Linux for each document,
entry point and width:

```sh
perf record -F 2000 -D 6000 -o perf.data -- \
    kernel_width <document.esm> <state.json> --entries cells --widths 59 --min-time 10
perf report -q -i perf.data --sort dso --stdio > <dir>/<document>.cells.59.dso
```

(`-D` starts sampling after the build and the warm-up calls.)

## Entry points

- **whole**: `RhsProgram::eval_into` / `rhs!` over the whole domain, the
  call of an operator a runtime advances as a whole. Its width is the
  number of cells of the domain; it may itself run in tiles of cells
  (Rust's column tiles).
- **cells**: `RhsProgram::cell_program(sets, capacity)` then
  `CellProgram::eval_cells_into` / Julia's `cell_program` and
  `eval_cells!`: the call a runtime makes for the cells of one scope of a
  relaxation or a switching solve. The capacity is the width, so each call
  is one batch.
- **lanes**: `RhsProgram::lanes(kind, capacity)` then
  `LaneProgram::eval_into` / Julia's `lanes` and `eval_lanes!`: the call of
  a lane pool or of a group of independent columns, inputs in the lane
  layout.

A width above the number of cells of the cell sets lists the cells again
from the first: the column repeated. A cell's value depends only on its own
cell, so the repeated cells cost what new cells would.
For a scalar Rust model, the whole-domain width is one. Use
`--entries lanes --lane-kind cells` to benchmark batches of scalar inputs.

Every call runs on the calling thread. Each row is the median of batches of
at least 20 ms after three calls to warm up.

## The state file

JSON with `t`, `u` (state blocks of the program layout by name, each
column-major over its shape), `aux` (the read-only blocks), `parameters`
(scalar parameters by name), `forcing` (forcing slots' buffers by name,
array parameters included) and optionally `cell_sets`. Omitted state blocks
use the document's initial conditions, which can read the supplied state blocks.
Omitted parameters and forcing slots use their default values. The benchmark
lists missing blocks and slots at startup.

The state files of the chemistry column's derived documents come from a
replay of the column's integrator run with a short patch (not part of this
repository) that writes, the first time each document is called through
each entry point, the full state, parameters and forcing it was called
with. A document never called through an entry point that writes them
takes the union of all the dumps of that step. The inputs are those of the
first step, at the run's initial state.

## What it reports

Per entry point and width: the time per call and per cell.

### Rust: the tape census

`RhsProgram::tape_census`, `CellProgram::tape_census` and
`LaneProgram::tape_census` read a program's instructions and count what one
call runs. They do not run the program and change nothing; a program that is
never asked costs nothing more.

- `dispatches`, `instructions`: the instructions a call dispatches, by kind
  (a `Sweep` body counts once per cell it runs for, a function body once per
  call of it);
- `arithmetic`, `operations`: the element operations, by operation (each
  operation on one element counts one; a fused instruction's micro
  operations count per element); `moves` are the copies, gathers and loads
  that compute nothing;
- `pow`, `exp`, `log`: calls of the costly functions;
- `selects`, `under_select`: element-wise selects, and the element
  operations that only a select's branch uses;
- `discarded_min`, `discarded_max`: the bounds of the element operations a
  call computes and then throws away, the work of a select's branch not
  taken. The tape computes both branches of every select; which one a cell
  keeps depends on its values, which the census does not see. The upper
  bound includes shared work that can be discarded by multiple selects.
  Scalar conditionals lowered to `JmpIfZero` execute one arm.
  `behind_jumps` counts the arithmetic in both arms;
- `unused`: element operations whose results nothing reads;
- `primed_arithmetic`: setup arithmetic, including the sections a called
  function primes once per context.
- `value_dependent_count`: a long lookup window whose order is checked at
  runtime. The census counts its query comparisons at the scan cost. For
  statically sorted long windows it counts the bisection comparisons.

### Rust: calibration

`kernel_width --calibrate` times each kind of arithmetic in compiled loops
over 4096 elements (ns per element). `report.py` multiplies a call's census
by it: the time the call's arithmetic would take without an interpreter
around it.

### Julia

The time per call, the allocations and bytes per call (from `@timed`: the
garbage collector's count), the time of the first call, and the number of
generated functions the program holds (sections and their sub-functions):
the code a call may enter, counted once each. The Julia code evaluates only
the branch of an `ifelse` it takes, so it does no discarded work. Its cell
and lane programs run in chunks of `--chunk` lanes and fill the last chunk
up to the chunk, so a width below the chunk costs the chunk.

### Fit and shares

`report.py` fits `t(w) = a + b w` per document and entry point
(least squares on relative error) and splits a call at widths 1, 59 and
512 into the fixed cost `a`, the arithmetic and the rest, the
interpretation per element (`b w` less the arithmetic: copies of inputs
and outputs, buffer loads and stores, gathers, the loops of each
instruction). The arithmetic is the census at the calibrated costs, an
estimate; the cost of `pow` depends on its exponents, which the census
does not see, so without a profile it is a range. With a profile, the
time in the C maths library is measured and calibration covers operations
outside that profile. The report omits the split when the census contains
jump-dependent arithmetic or a value-dependent Count.
