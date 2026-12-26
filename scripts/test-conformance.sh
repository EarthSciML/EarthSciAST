#!/bin/bash

# Cross-language conformance testing script for ESM Format implementations
# Tests Julia, TypeScript, Python, Rust, and Go implementations against the same test fixtures
# Generates comparable outputs and detects divergence across languages
#
# A run is the harness self-tests, then each binding's stages, then the
# comparison of what the bindings wrote. `--binding-only` runs one binding's
# part and `--compare-only` runs the rest over outputs that already exist, so
# the parts can run on different machines through the same code.

set -e  # Exit on any error

# Script configuration
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
TESTS_DIR="$PROJECT_ROOT/tests"
OUTPUT_DIR="$PROJECT_ROOT/conformance-results"
TIMESTAMP=$(date +"%Y%m%d_%H%M%S")

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

# Language implementation directories
JULIA_DIR="$PROJECT_ROOT/pkg/EarthSciAST.jl"
JULIA_CONFORMANCE_ENV="${ESM_JULIA_CONFORMANCE_ENV:-$JULIA_DIR}"
TYPESCRIPT_DIR="$PROJECT_ROOT/pkg/earthsci-ast-ts"
PYTHON_DIR="$PROJECT_ROOT/pkg/earthsci-ast-py"
RUST_DIR="$PROJECT_ROOT/pkg/earthsci-ast-rs"
GO_DIR="$PROJECT_ROOT/pkg/earthsci-ast-go"

# Prefer the Python binding's virtualenv if it exists, so every `python3` call in
# this script (the pytest suite, the conformance runners, and the per-binding
# producers) resolves to an interpreter that has the toolkit and its deps
# (pytest, jsonschema, scipy, numpy) installed. A bare system `python3` (e.g.
# Homebrew) typically lacks these. Falls back to whatever `python3` is on PATH
# when the venv is absent (e.g. a CI image where the deps are provisioned
# globally). Create it with:  cd pkg/earthsci-ast-py && python3 -m venv
# .venv && .venv/bin/pip install -e '.[test]'
PYVENV_BIN="$PYTHON_DIR/.venv/bin"
if [ -x "$PYVENV_BIN/python3" ]; then
    export PATH="$PYVENV_BIN:$PATH"
fi

# Test categories
VALID_TESTS_DIR="$TESTS_DIR/valid"
INVALID_TESTS_DIR="$TESTS_DIR/invalid"
SUBSTITUTION_TESTS_DIR="$TESTS_DIR/substitution"
GRAPHS_TESTS_DIR="$TESTS_DIR/graphs"

# Output directories for each language
JULIA_OUTPUT="$OUTPUT_DIR/julia"
TYPESCRIPT_OUTPUT="$OUTPUT_DIR/typescript"
PYTHON_OUTPUT="$OUTPUT_DIR/python"
RUST_OUTPUT="$OUTPUT_DIR/rust"
GO_OUTPUT="$OUTPUT_DIR/go"

# The shared CORPUS MANIFEST: the ONE recursive sweep of tests/valid, tests/invalid
# and lib, plus the expanded substitution case list. Every producer is
# handed this file and emits a record per entry; the comparator then asserts that
# each binding covered every entry. Producers no longer enumerate the corpus
# themselves — four hand-rolled non-recursive walks are what let 69 fixtures go
# unswept in every binding at once (audit F5).
CORPUS_MANIFEST="$OUTPUT_DIR/corpus_manifest.json"

# Whether to re-run each binding's OWN test suite before generating that
# binding's conformance outputs. On by default, which is what a developer
# running this script on a laptop wants: one command, everything checked.
#
# CI uses `--skip-binding-suites` because each binding's job runs its suite
# first, then its shared fixtures with `--binding-only`.
#
# It was not a cheap duplicate, either: it is why this harness had never once
# finished. Every execution died at the 45-minute wall, and the log of the last
# one shows it still inside the FIRST of the five (`Pkg.test()`) 38.6 minutes
# in, having produced no conformance output at all. See issue #224.
#
# NOTE the asymmetry this preserves: skipping the suite skips only the suite.
# Every conformance PRODUCER below still runs, and a producer that fails still
# fails the run. What is skipped is the part another job already did.
SKIP_BINDING_SUITES="${ESM_CONFORMANCE_SKIP_BINDING_SUITES:-0}"

# The five bindings. Every one is required in the default run.
ALL_BINDINGS=(julia typescript python rust go)

# `--binding-only <binding>`: that binding's stages, graded, and nothing else.
BINDING_ONLY=""

# `--compare-only <bindings>`: no producers. The harness self-tests and the
# cross-binding gates run over outputs already in $OUTPUT_DIR. The value names
# the bindings whose outputs must be there.
COMPARE_ONLY=""

# How many of one binding's stages may run at once (`--jobs`).
STAGE_JOBS=1

# Per-stage wall-clock, printed as a table at the end of the run. The harness
# had no timing breakdown, so "which stage eats the budget" could only be
# guessed at from the log's own [HH:MM:SS] prefixes (issue #224).
declare -a STAGE_TIMINGS=()

# `--compiler-agreement-only <compiler>`: the whole run is the compiler-agreement
# harness self-test plus that ONE compiler's producer stages, and nothing else.
#
# It exists because two members of API_SPEC §5.8's compiler vocabulary cost more
# than the main conformance run should pay, each for its own reason, and each
# therefore gets a workflow of its own:
#
#   * `mtk` needs ModelingToolkit and a nonlinear solver — most of the SciML
#     symbolic stack — resolved and precompiled into a Julia depot
#     (.github/workflows/mtk-compiler.yml);
#   * `xla` needs a separately fetched 144 MB `xla_extension` and a Rust build
#     carrying the non-default `xla` Cargo feature
#     (.github/workflows/xla-backends.yml).
#
# (`jax` is gated through `--jax-only`, which adds the two other tiers that drive
# it. `--compiler-agreement-only jax` runs its stage of this tier alone.)
#
# ONE option rather than one bespoke escape hatch per compiler, and WHICH
# BINDINGS it runs comes out of the tier's own ledger
# (tests/conformance/compiler_agreement/manifest.json: `bindings_required` plus
# `bindings_optional`) rather than out of a second list kept here. A list here
# would be a copy of the ledger that nothing keeps honest, and the ledger is what
# CONFORMANCE_SPEC §5.44.3 makes normative.
COMPILER_AGREEMENT_ONLY=""

# The binding `--write-lowering` rewrites the lowering snapshots of.
WRITE_LOWERING=""

# API_SPEC §5.8's closed vocabulary. A value outside it is a BROKEN INVOCATION,
# not a compiler nobody implements, and the two must not arrive at the same
# answer — so an unknown value exits 2 rather than running zero stages and
# reporting a green empty run.
COMPILER_AGREEMENT_VOCABULARY="interpreter native xla mtk sympy jax"

# `--jax-only`: run only what gates Python's `jax` compiler, in the three tiers
# that drive a compiler (`compiled_rhs`, `compiler_agreement` and every inline-test
# tier) and in the suites of the public program surface. JAX is an optional dependency that the main conformance run does not
# install, so the `python-jax` job of
# .github/workflows/conformance-testing.yml runs these stages instead.
JAX_ONLY=0

usage() {
    cat <<'USAGE'
Usage: test-conformance.sh [--skip-binding-suites] [--jobs <n>]
       test-conformance.sh --binding-only <binding> [--skip-binding-suites] [--jobs <n>]
       test-conformance.sh --compare-only <binding>[,<binding>...]
       test-conformance.sh --compiler-agreement-only <compiler>
       test-conformance.sh --jax-only
       test-conformance.sh --write-lowering <binding>

  --skip-binding-suites   Do not re-run each binding's own test suite before
                          generating its conformance outputs. CI runs those
                          suites in separate jobs. Equivalent to setting
                          ESM_CONFORMANCE_SKIP_BINDING_SUITES=1.
  --binding-only <binding>
                          Run ONLY one binding's stages and grade them. Its
                          outputs replace that binding's earlier ones under
                          conformance-results/; other bindings' stay. <binding>
                          is one of: julia, typescript, python, rust, go.
  --compare-only <binding>[,<binding>...]
                          Run no binding: run the harness self-tests, then
                          compare the outputs already under conformance-results/
                          and write the report. The bindings named MUST have
                          outputs there; any other binding without them is
                          reported as not run.
  --jobs <n>              Run up to <n> of a binding's stages at once
                          (default 1). Each stage's log is still printed whole,
                          in a fixed order, once they have all finished; until
                          then it is in conformance-results/stage_logs/.
  --compiler-agreement-only <compiler>
                          Run ONLY the compiler-agreement harness self-test and
                          that one compiler's producer stages; skip every other
                          stage, the per-binding test suites included.
                          <compiler> is one of: interpreter, native, xla, mtk,
                          sympy, jax. Which bindings run is read from the tier's
                          manifest (`bindings_required` + `bindings_optional`),
                          so this option cannot drift from the ledger. A binding
                          that is only OPTIONAL for the compiler and whose
                          toolchain is absent skips visibly; a REQUIRED one with
                          no toolchain still fails. Used by the workflows that
                          own one expensive compiler each: mtk-compiler.yml and
                          xla-backends.yml.
  --jax-only              Run ONLY the stages that gate the Python binding's
                          `jax` compiler: the self-tests and the Python producer
                          of the compiled-RHS, compiler-agreement and inline-test
                          tiers, with the `interpreter` inline-test producer it is
                          compared with, and the suites of the public program
                          surface. JAX must be installed; without it the run FAILS.
  --write-lowering <binding>
                          Rewrite the reviewed lowering snapshot
                          (lowering/<binding>.json, CONFORMANCE_SPEC §5.45.6) of
                          every inline-test tier from <binding>'s own native
                          builds, print what changed, and run nothing else.
                          <binding> is julia or rust. A compiler change that
                          moves a recorded form needs this; a new fixture does
                          not, and is reported as unrecorded until it is run.
  -h, --help              Show this message.
USAGE
}

log() {
    echo -e "${BLUE}[$(date +'%H:%M:%S')]${NC} $1"
}

error() {
    echo -e "${RED}[ERROR]${NC} $1" >&2
}

success() {
    echo -e "${GREEN}[SUCCESS]${NC} $1"
}

warning() {
    echo -e "${YELLOW}[WARNING]${NC} $1"
}

# Record one stage's wall-clock for the end-of-run timing table.
record_timing() {
    STAGE_TIMINGS+=("$2	$1")
}

# Run one binding's OWN test suite, unless that gate has already been satisfied
# upstream. See SKIP_BINDING_SUITES above for why CI skips it and why doing so
# does not weaken the gate.
run_binding_suite() {
    local language="$1"
    shift

    if [ "$SKIP_BINDING_SUITES" = "1" ]; then
        log "Skipping the $language test suite (--skip-binding-suites)"
        return 0
    fi

    local start secs
    start=$(date +%s)
    log "Running $language test suite..."
    if "$@"; then
        secs=$(( $(date +%s) - start ))
        record_timing "suite:$language" "$secs"
        success "$language tests passed (${secs}s)"
        return 0
    fi
    secs=$(( $(date +%s) - start ))
    record_timing "suite:$language (FAILED)" "$secs"
    error "$language tests failed (${secs}s)"
    return 1
}

# Clean and setup output directories
setup_output_dirs() {
    log "Setting up output directories..."
    rm -rf "$OUTPUT_DIR"
    mkdir -p "$JULIA_OUTPUT" "$TYPESCRIPT_OUTPUT" "$PYTHON_OUTPUT" "$RUST_OUTPUT" "$GO_OUTPUT"
    mkdir -p "$OUTPUT_DIR/comparison" "$OUTPUT_DIR/reports"
}

# Remove what an earlier run left for one binding, and the comparison made from
# it, so a stage that writes nothing cannot be graded on old output. The other
# bindings' outputs stay for a later `--compare-only`.
clear_binding_outputs() {
    local binding="$1"
    log "Clearing earlier $binding outputs..."
    rm -rf "${OUTPUT_DIR:?}/$binding" "$OUTPUT_DIR/stage_logs/$binding" \
        "$OUTPUT_DIR"/*/"${binding}"_* \
        "$OUTPUT_DIR"/inline_tests/raw_"${binding}"_* \
        "$OUTPUT_DIR"/inline_tests/*_"${binding}"_*_report.json
    clear_comparison
    mkdir -p "$OUTPUT_DIR/$binding"
}

clear_comparison() {
    rm -rf "${OUTPUT_DIR:?}/comparison" "$OUTPUT_DIR/reports" \
        "$OUTPUT_DIR/property_corpus_report.json"
    mkdir -p "$OUTPUT_DIR/comparison" "$OUTPUT_DIR/reports"
}

# Build the shared corpus manifest. Every producer reads it; if it cannot be
# built there is nothing to test, so this is fatal.
build_corpus_manifest() {
    log "Building the shared corpus manifest..."
    if python3 "$SCRIPT_DIR/conformance_corpus.py" --output "$CORPUS_MANIFEST"; then
        export ESM_CONFORMANCE_MANIFEST="$CORPUS_MANIFEST"
        return 0
    fi
    error "Could not build the corpus manifest"
    return 1
}

# Run each producer with the same manifest-provided environment. The
# binding suites and the parent shell keep their own environment.
run_corpus_adapter() {
    python3 "$SCRIPT_DIR/conformance_corpus.py" --run-adapter "$CORPUS_MANIFEST" -- "$@"
}

# Every string-capable property in esm-schema.json must be classified for
# esm-spec §9.7.6 metaparameter substitution, so a field the schema gains is a
# red run rather than a field substitution silently rewrites. Each binding's
# own test suite checks its skip table against the same classification file.
check_metaparameter_substitution_fields() {
    log "Checking the metaparameter-substitution field classification..."
    python3 "$SCRIPT_DIR/check-metaparameter-substitution-fields.py"
}

# Every binding in this repo is REQUIRED. A missing toolchain is a broken
# environment, not a smaller test run.
#
# This used to `return 1` with a warning, and every caller treated that as
# "skip" — so a box without Julia produced a fully GREEN run with ZERO Julia
# coverage, and a `bindings_required` gate silently became a no-op (audit F10).
# There is no way to express "I could not check this" in an exit code, so the
# only honest answer is failure.
check_language_availability() {
    local language=$1
    local dir=$2
    local tool
    local marker

    case $language in
        "julia")      tool="julia";   marker="Project.toml" ;;
        "typescript") tool="npm";     marker="package.json" ;;
        "python")     tool="python3"; marker="pyproject.toml" ;;
        "rust")       tool="cargo";   marker="Cargo.toml" ;;
        "go")         tool="go";      marker="go.mod" ;;
        *)
            error "Unknown language: $language"
            return 1
            ;;
    esac

    if [ ! -d "$dir" ] || [ ! -f "$dir/$marker" ]; then
        error "$language implementation not found at $dir (no $marker)"
        return 1
    fi
    if ! command -v "$tool" &> /dev/null; then
        error "$tool not found on PATH — $language is a REQUIRED binding, not an optional one"
        return 1
    fi
    return 0
}

# Run the Go test suite and generate Go conformance outputs.
#
# Go had NO conformance producer at all (audit F9): this ran `go test ./...` and
# stopped, and `compare_outputs` hardcoded `--languages julia typescript python
# rust`, so the most conformant binding in the repo contributed nothing to the
# cross-language comparison.
run_go_tests() {
    log "Running Go conformance tests..."

    if ! check_language_availability "go" "$GO_DIR"; then
        return 1
    fi

    cd "$GO_DIR"

    if ! run_binding_suite "Go" go test ./...; then
        return 1
    fi

    log "Generating Go conformance outputs..."
    run_corpus_adapter go run ./cmd/esm-conformance "$GO_OUTPUT" "$CORPUS_MANIFEST"

    return $?
}

# Run Julia tests and generate conformance outputs
run_julia_tests() {
    log "Running Julia conformance tests..."

    if ! check_language_availability "julia" "$JULIA_DIR"; then
        return 1
    fi

    cd "$JULIA_DIR"

    # First run the basic tests to ensure everything works
    if ! run_binding_suite "Julia" julia --project=. -e 'using Pkg; Pkg.test()'; then
        return 1
    fi

    # Generate conformance test outputs
    log "Generating Julia conformance outputs..."
    run_corpus_adapter julia --project="$JULIA_CONFORMANCE_ENV" "$SCRIPT_DIR/run-julia-conformance.jl" "$JULIA_OUTPUT" "$CORPUS_MANIFEST"

    return $?
}

# Run TypeScript tests and generate conformance outputs
run_typescript_tests() {
    log "Running TypeScript conformance tests..."

    if ! check_language_availability "typescript" "$TYPESCRIPT_DIR"; then
        return 1
    fi

    cd "$TYPESCRIPT_DIR"

    # Install dependencies if needed
    if [ ! -d "node_modules" ]; then
        log "Installing TypeScript dependencies..."
        npm install
    fi

    # Run the test suite
    if ! run_binding_suite "TypeScript" npm test -- --run; then
        return 1
    fi

    # Build the TypeScript package so the conformance runner can import dist/esm/index.js
    log "Building TypeScript package for conformance runner..."
    npm run build

    # Generate conformance outputs
    log "Generating TypeScript conformance outputs..."
    run_corpus_adapter node "$SCRIPT_DIR/run-typescript-conformance.js" "$TYPESCRIPT_OUTPUT" "$CORPUS_MANIFEST"

    return $?
}

# Run Python tests and generate conformance outputs
run_python_tests() {
    log "Running Python conformance tests..."

    if ! check_language_availability "python" "$PYTHON_DIR"; then
        return 1
    fi

    cd "$PYTHON_DIR"

    # Run pytest to verify implementation
    if ! run_binding_suite "Python" python3 -m pytest tests/ -v; then
        return 1
    fi

    # Generate conformance outputs
    log "Generating Python conformance outputs..."
    run_corpus_adapter python3 "$SCRIPT_DIR/run-python-conformance.py" "$PYTHON_OUTPUT" "$CORPUS_MANIFEST"

    return $?
}

# Run Rust tests and generate conformance outputs
# Python adapter runners split the command with shlex. Single-quote each path
# so a checkout or build directory containing spaces still works.
rust_adapter_command() {
    local bin="$1" features="${2:-conformance-adapters}"
    if [ -n "${ESM_RUST_CONFORMANCE_BIN_DIR:-}" ] && [ "$features" = conformance-adapters ]; then
        local executable="$ESM_RUST_CONFORMANCE_BIN_DIR/$bin"
        printf "'%s'" "${executable//\'/\'\\\'\'}"
    else
        local manifest="$RUST_DIR/Cargo.toml"
        printf "cargo run --quiet --manifest-path '%s' --features %s --bin %s --" \
            "${manifest//\'/\'\\\'\'}" "$features" "$bin"
    fi
}

run_rust_tests() {
    log "Running Rust conformance tests..."

    if ! check_language_availability "rust" "$RUST_DIR"; then
        return 1
    fi

    cd "$RUST_DIR"

    # Run cargo test
    if ! run_binding_suite "Rust" cargo test; then
        return 1
    fi

    log "Generating Rust conformance outputs..."
    if [ -n "${ESM_RUST_CONFORMANCE_BIN_DIR:-}" ]; then
        run_corpus_adapter "$ESM_RUST_CONFORMANCE_BIN_DIR/esm" conformance-test "$RUST_OUTPUT" "$CORPUS_MANIFEST"
    else
        run_corpus_adapter cargo run -p earthsci-ast-cli --features earthsci-ast/conformance-adapters --bin esm -- conformance-test "$RUST_OUTPUT" "$CORPUS_MANIFEST"
    fi
}

# The bindings the cross-binding gates look at, and the ones of those that must
# have outputs. `main` narrows them for `--binding-only` and `--compare-only`.
COMPARED_BINDINGS=("${ALL_BINDINGS[@]}")
REQUIRED_BINDINGS=("${ALL_BINDINGS[@]}")

# Compare outputs between languages and detect divergence.
#
# The comparator asserts each fixture against its DECLARED outcome and its pinned
# error codes/paths, not merely against the other bindings, so with one binding
# it still grades that binding. Any divergence exits non-zero.
compare_outputs() {
    log "Comparing cross-language outputs..."

    local -a optional=()
    if [ -n "$BINDING_ONLY" ]; then
        optional=(--optional-languages)
    fi
    python3 "$SCRIPT_DIR/compare-conformance-outputs.py" \
        "${optional[@]}" \
        --output-dir "$OUTPUT_DIR" \
        --languages "${COMPARED_BINDINGS[@]}" \
        --required-languages "${REQUIRED_BINDINGS[@]}" \
        --manifest "$CORPUS_MANIFEST" \
        --comparison-output "$OUTPUT_DIR/comparison/analysis.json"

    return $?
}

# Generate HTML conformance report.
#
# The `return $?` is load-bearing: without it this function fell off the end with
# the exit status of the `success` echo, so a CRASHING report generator still
# printed "Conformance report generated successfully" (audit F8).
generate_report() {
    log "Generating conformance report..."

    if python3 "$SCRIPT_DIR/generate-conformance-report.py" \
        --analysis-file "$OUTPUT_DIR/comparison/analysis.json" \
        --output-file "$OUTPUT_DIR/reports/conformance_report_${TIMESTAMP}.html"; then
        success "Conformance report generated: $OUTPUT_DIR/reports/conformance_report_${TIMESTAMP}.html"
        return 0
    fi
    error "Report generation FAILED"
    return 1
}

# Sanity-check the cross-binding determinism harness: the committed goldens
# (tests/conformance/determinism/manifest.json) are coherent, the rank base-pin
# round-trips, and the negative controls hold. The formal workflow checks the
# goldens against the Lean model that owns them.
run_determinism_conformance_self_test() {
    log "Running determinism-conformance harness self-test..."
    if python3 "$SCRIPT_DIR/run-determinism-conformance.py" --self-test; then
        success "Determinism-conformance harness self-test passed"
        return 0
    else
        error "Determinism-conformance harness self-test failed"
        return 1
    fi
}

# Drive the REAL value-invention primitives (integer keys / distinct / dense IDs + group-by,
# ess-my4.3.3/.4/.5) through the determinism harness: each binding's adapter runs
# the relational engine over the golden fixtures and EVERY adversarial variant
# (permuted / duplicated / reversed), and the runner asserts the serialized index
# sets + base-normalized dense IDs are byte-identical to the golden — proving
# cross-binding byte-identity AND per-binding order-independence (§5.5.4, bead
# ess-my4.3.11). The three bindings are `bindings_required`, so a MISMATCH or a
# missing producer (when the language is available) fails.
run_determinism_conformance_julia() {
    if ! check_language_availability "julia" "$JULIA_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running determinism conformance with the Julia relational engine..."
    JULIA_PROJECT="$JULIA_CONFORMANCE_ENV" \
    EARTHSCI_DETERMINISM_ADAPTER_JULIA="julia $JULIA_DIR/scripts/determinism_adapter.jl" \
        python3 "$SCRIPT_DIR/run-determinism-conformance.py" \
            --bindings julia \
            --output "$OUTPUT_DIR/determinism/julia_report.json"
}

run_determinism_conformance_rust() {
    if ! check_language_availability "rust" "$RUST_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running determinism conformance with the Rust relational engine..."
    EARTHSCI_DETERMINISM_ADAPTER_RUST="$(rust_adapter_command earthsci-determinism-adapter-rust)" \
        python3 "$SCRIPT_DIR/run-determinism-conformance.py" \
            --bindings rust \
            --output "$OUTPUT_DIR/determinism/rust_report.json"
}

run_determinism_conformance_python() {
    if ! check_language_availability "python" "$PYTHON_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running determinism conformance with the Python relational engine..."
    # PYTHONPATH pins the adapter to THIS worktree's src (mirrors the cadence /
    # PDE-sim Python producers). Without it, `python3 -m earthsci_ast...`
    # can't import the package (the venv carries only deps, not an editable
    # install), so the adapter emits no output and the producer fails.
    EARTHSCI_DETERMINISM_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.determinism_adapter" \
    PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" \
        python3 "$SCRIPT_DIR/run-determinism-conformance.py" \
            --bindings python \
            --output "$OUTPUT_DIR/determinism/python_report.json"
}

# Sanity-check the cross-binding conservative-regridding geometry harness
# (ess-my4.4.8) — the tolerance-mode analogue of the determinism gate. The
# --self-test asserts the §5.8 geometry contract against an embedded reference
# (bin-key broad phase + planar Sutherland–Hodgman clip + shoelace area) and
# the static golden (tests/conformance/geometry/manifest.json): the candidate
# overlap-pair set is byte-identical, every permuted variant collapses to it,
# planar areas + invariants reproduce the golden, and the harness rejects
# non-conforming output (reorder/missing-pair/float-in-key/area-off/partition-of-
# unity negative controls). Runs green parallel to the producers.
run_geometry_conformance_self_test() {
    log "Running geometry-conformance harness self-test..."
    if python3 "$SCRIPT_DIR/run-geometry-conformance.py" --self-test; then
        success "Geometry-conformance harness self-test passed"
        return 0
    else
        error "Geometry-conformance harness self-test failed"
        return 1
    fi
}

# The per-binding geometry PRODUCER + cross-binding drain (ess-my4.4.8) have been
# RETIRED (bead ess-3lj.3): the imperative conservative-regridding assemblies and
# their §5.8.6 adapters (geometry_adapter.jl / cli.geometry_adapter) were deleted
# in favor of a single end-to-end-evaluable document
# (tests/valid/geometry/conservative_regrid_overlap_join.esm) driven through the
# evaluator (Julia: test/geometry_overlap_join_conformance_test.jl; the broad
# phase + polygon_area FAQ are exercised per-binding in Julia/Python/Rust). The
# harness self-test above still guards the §5.8 contract against the embedded
# reference + static golden.

# Sanity-check the cross-binding cadence-partition harness (ess-my4.3.6). Until
# the per-binding partition-pass implementations land (ess-my4.3.7 Julia +
# Rust/Python siblings), the harness asserts the §5.7 cadence contract against an
# embedded reference classifier + folder and the static golden
# (tests/conformance/cadence/manifest.json): class agreement (reference ==
# expect_cadence == golden) over the three §6.1 fixtures, the materialization-
# point set + hot-tree/handler emptiness, byte-identical CONST-folded buffers,
# and negative controls (wrong expect_cadence, continuous relational, from_faq
# cycle). When producers exist, the same golden is asserted across bindings.
run_cadence_conformance_self_test() {
    log "Running cadence-partition conformance harness self-test..."
    if python3 "$SCRIPT_DIR/run-cadence-conformance.py" --self-test; then
        success "Cadence-partition conformance harness self-test passed"
        return 0
    else
        error "Cadence-partition conformance harness self-test failed"
        return 1
    fi
}

# Drive the REAL Julia partition pass (ess-my4.3.7) through the cadence harness:
# the adapter (pkg/EarthSciAST.jl/scripts/cadence_adapter.jl) runs the
# package's cadence classifier (src/cadence.jl) over the fixtures and the runner
# asserts its class map, materialization set, and CONST-folded buffers are
# byte-identical to the golden. Julia is `bindings_optional` in the manifest, so
# a missing adapter (no julia) is skipped, but a MISMATCH fails. Rust/Python
# siblings register the same way as they land.
run_cadence_conformance_julia() {
    if ! check_language_availability "julia" "$JULIA_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running cadence-partition conformance with the Julia partition pass..."
    JULIA_PROJECT="$JULIA_CONFORMANCE_ENV" \
    EARTHSCI_CADENCE_ADAPTER_JULIA="julia $JULIA_DIR/scripts/cadence_adapter.jl" \
        python3 "$SCRIPT_DIR/run-cadence-conformance.py" \
            --bindings julia \
            --output "$OUTPUT_DIR/cadence/julia_report.json"
}

# Drive the REAL Rust partition pass (ess-my4.3.8) through the cadence harness:
# the adapter binary (pkg/earthsci-ast-rs/src/bin/earthsci-cadence-adapter-rust.rs)
# runs the Rust Cadence module over the §6.1 fixtures and the runner asserts its
# class map, materialization set, and CONST-folded buffers are byte-identical to
# the golden. Rust is `bindings_optional`, so a missing adapter is skipped but a
# MISMATCH fails. (Mirrors run_cadence_conformance_julia; ess-my4.3.10.)
run_cadence_conformance_rust() {
    if ! check_language_availability "rust" "$RUST_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running cadence-partition conformance with the Rust partition pass..."
    EARTHSCI_CADENCE_ADAPTER_RUST="$(rust_adapter_command earthsci-cadence-adapter-rust)" \
        python3 "$SCRIPT_DIR/run-cadence-conformance.py" \
            --bindings rust \
            --output "$OUTPUT_DIR/cadence/rust_report.json"
}

# Drive the REAL Python partition pass (ess-my4.3.9) through the cadence harness:
# the adapter (pkg/earthsci-ast-py/src/earthsci_ast/cli/cadence_adapter.py)
# runs the Python Cadence module over the §6.1 fixtures and the runner asserts the
# same golden. Python is `bindings_optional` — missing adapter skipped, mismatch
# fails. (Mirrors run_cadence_conformance_julia; ess-my4.3.10.)
run_cadence_conformance_python() {
    if ! check_language_availability "python" "$PYTHON_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running cadence-partition conformance with the Python partition pass..."
    # PYTHONPATH pins the adapter to THIS worktree's src (mirrors the PDE-sim
    # adapter below). Without it, `python3 -m earthsci_ast...` imports
    # whatever earthsci_ast is globally installed — an editable install
    # points at a FIXED path (another worktree), so the adapter runs stale code
    # and emits no conforming output for any branch that changed cadence.py.
    EARTHSCI_CADENCE_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.cadence_adapter" \
    PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" \
        python3 "$SCRIPT_DIR/run-cadence-conformance.py" \
            --bindings python \
            --output "$OUTPUT_DIR/cadence/python_report.json"
}

# === PDE-simulation conformance (ess-fmw) ===
# The simulation analogue of the byte-identity gates. Julia (reference), Python,
# and Rust evaluate the SAME pre-discretized method-of-lines fixtures
# (tests/conformance/pde_simulation/) and must agree, within numeric tolerance,
# on the discretized RHS f(u,t) (tight arithmetic check) AND the integrated
# trajectory (compared to the Julia golden cross-binding, and to the exact
# matrix-exponential / manufactured solution). Go and TS are out of scope — they
# implement only the rewrite half (no makearray lowering, no simulator). The
# self-test asserts the committed Julia golden reproduces the INDEPENDENT
# analytic anchors and that the harness rejects perturbed output; the producers
# re-run each binding and gate it against the golden + analytic, failing loudly
# on any divergence.
run_pde_simulation_conformance_self_test() {
    log "Running PDE-simulation conformance harness self-test..."
    if python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" --self-test; then
        success "PDE-simulation conformance harness self-test passed"
        return 0
    else
        error "PDE-simulation conformance harness self-test failed"
        return 1
    fi
}

# EVERY PROBLEM-BUILDING STAGE NAMES ITS COMPILER (CONFORMANCE_SPEC §5.44.5).
# The Julia adapters below pass `--compiler native` rather than inheriting the
# library default, so that a change to that default can never change what a stage
# measures. `native` is what these stages name because every fixture they carry
# is in its scope and the goldens were minted from numbers it reproduces exactly.
# `native` refuses by name only the constructs outside its scope (events,
# implicit equations, SDE noise, a spatial operator with no discretization rule:
# API_SPEC §5.8), so only a stage whose fixtures carry one of those names
# `interpreter` instead, and says so where it does. Any other `native` refusal
# is a defect to fix, not a reason to name another compiler.

# Julia is the reference binding. Its adapter (self-bootstrapping the dedicated
# scripts/pde_sim_adapter env with OrdinaryDiffEqTsit5 + JSON3) re-evaluates the
# fixtures via the tree-walk evaluator + Tsit5 and the runner asserts a match to
# the committed golden (golden it produced) AND the analytic anchors.
run_pde_simulation_conformance_julia() {
    if ! check_language_availability "julia" "$JULIA_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running PDE-simulation conformance with the Julia reference simulator..."
    EARTHSCI_PDE_SIM_ADAPTER_JULIA="julia $JULIA_DIR/scripts/pde_simulation_adapter.jl --compiler native" \
        python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --bindings julia \
            --output "$OUTPUT_DIR/pde_simulation/julia_report.json"
}

# Rust evaluates the probes on the Problem's right-hand side under the named
# compiler (the tape under `native`) and integrates with diffsol. The adapter
# binary is self-contained.
run_pde_simulation_conformance_rust() {
    if ! check_language_availability "rust" "$RUST_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running PDE-simulation conformance with the Rust vectorized simulator..."
    EARTHSCI_PDE_SIM_ADAPTER_RUST="$(rust_adapter_command earthsci-pde-sim-adapter-rust) --compiler native" \
        python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --bindings rust \
            --output "$OUTPUT_DIR/pde_simulation/rust_report.json"
}

# Python drives evaluate_rhs (NumPy interpreter) + SciPy solve_ivp. PYTHONPATH is
# pinned to the repo's package src so the adapter (and the new evaluate_rhs hook)
# resolve from this checkout, not a stray editable install. ess-fmw.
run_pde_simulation_conformance_python() {
    if ! check_language_availability "python" "$PYTHON_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running PDE-simulation conformance with the Python simulator..."
    EARTHSCI_PDE_SIM_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.pde_simulation_adapter" \
    PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" \
        python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --bindings python \
            --output "$OUTPUT_DIR/pde_simulation/python_report.json"
}

# === Full-pipeline PDE conformance (pde_simulation_pipeline; DESIGN.md) ===
# Sibling to the pre-discretized tier above, for fixtures that require the FULL
# lowering pipeline (reaction-gen -> template match -> operator_compose ->
# pointwise-lift -> scoped-`ic`) with loaded IC/BC/wind fields injected through
# each binding's data-Provider seam from the manifest `inputs`. The system is
# nonlinear (mass-action), so there is NO matrix-exponential trajectory anchor:
# each binding's trajectory is gated against BOTH the Julia golden and an
# INDEPENDENT reference integrator (tests/conformance/pde_simulation_pipeline/
# reference/), while the discretized RHS is gated tightly against that same
# reference. Julia/Python/Rust are all bindings_required; Go and TS are out of
# scope. The self-test asserts the Julia golden reproduces the independent
# reference (Gate-G0 equivalent) and that the harness rejects perturbed output.
PDE_PIPELINE_MANIFEST="$PROJECT_ROOT/tests/conformance/pde_simulation_pipeline/manifest.json"

run_pde_pipeline_conformance_self_test() {
    log "Running full-pipeline PDE conformance harness self-test..."
    if python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --manifest "$PDE_PIPELINE_MANIFEST" --self-test; then
        success "Full-pipeline PDE conformance harness self-test passed"
        return 0
    else
        error "Full-pipeline PDE conformance harness self-test failed"
        return 1
    fi
}

# Julia is the reference binding. Its adapter runs the fixture through the full
# provider-injected pipeline (Tsit5) and the runner asserts a match to the
# committed golden (golden it produced) AND the independent reference.
run_pde_pipeline_conformance_julia() {
    if ! check_language_availability "julia" "$JULIA_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running full-pipeline PDE conformance with the Julia reference simulator..."
    EARTHSCI_PDE_SIM_ADAPTER_JULIA="julia $JULIA_DIR/scripts/pde_simulation_adapter.jl --compiler native" \
        python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --manifest "$PDE_PIPELINE_MANIFEST" \
            --bindings julia \
            --output "$OUTPUT_DIR/pde_simulation_pipeline/julia_report.json"
}

# Rust builds one Problem under the named compiler with the manifest inputs
# served by static data providers, evaluates the RHS on its public program
# (`rhs_program`) and integrates with diffsol. The geometry kernel is pure
# Rust, so the adapter binary is self-contained.
run_pde_pipeline_conformance_rust() {
    if ! check_language_availability "rust" "$RUST_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running full-pipeline PDE conformance with the Rust vectorized simulator..."
    EARTHSCI_PDE_SIM_ADAPTER_RUST="$(rust_adapter_command earthsci-pde-sim-adapter-rust) --compiler native" \
        python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --manifest "$PDE_PIPELINE_MANIFEST" \
            --bindings rust \
            --output "$OUTPUT_DIR/pde_simulation_pipeline/rust_report.json"
}

# Python drives the NumPy interpreter (_build_numpy_rhs) + SciPy solve_ivp with
# loaded fields injected through the `providers=` seam. PYTHONPATH is pinned to
# the repo's package src so the adapter resolves from this checkout.
run_pde_pipeline_conformance_python() {
    if ! check_language_availability "python" "$PYTHON_DIR"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    log "Running full-pipeline PDE conformance with the Python simulator..."
    EARTHSCI_PDE_SIM_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.pde_simulation_adapter" \
    PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" \
        python3 "$SCRIPT_DIR/run-pde-simulation-conformance.py" \
            --manifest "$PDE_PIPELINE_MANIFEST" \
            --bindings python \
            --output "$OUTPUT_DIR/pde_simulation_pipeline/python_report.json"
}

# === Compiled right-hand-side conformance (compiled_rhs) ===
# The gate for the two COMPILED backends (Julia direct StableHLO emission through
# Reactant; Rust XlaBuilder emission through the `xla` crate) and, today, the
# cross-binding gate for the three INTERPRETERS themselves: every engine must
# reproduce the reference interpreter's f(u, p, t) at fixed probe states, within
# the tolerance of the fixture's class (algebraic / transcendental / reduction /
# float32). Agreement is NUMERICAL — nothing here inspects an emitted program.
#
# Two rulings shape these stages:
#   * a model a compiled engine cannot lower completely is a HARD ERROR in that
#     binding, recorded as a NAMED EXCLUSION in the report, never a pass and
#     never a silent skip; and
#   * a compiled engine the environment does not provide SKIPS VISIBLY — the
#     producer answers `unavailable` with a reason, or the stage declines to
#     start one and says why. Julia and Rust are `bindings_optional` for that
#     engine, which is what makes the skip legal; both are `bindings_required`
#     for the interpreter engine, where an unavailable engine FAILS.
#
# Neither compiled engine is provisioned by
# .github/workflows/conformance-testing.yml (no `xla` cargo feature, no
# XLA_EXTENSION_DIR, no ESM_TEST_REACTANT), so both skip there.
# .github/workflows/xla-backends.yml provisions both, runs this tier's compiled
# producers itself, and REQUIRES them — a skip fails that workflow.
# Contract: tests/conformance/compiled_rhs/README.md. Normative: CONFORMANCE_SPEC §5.38.
COMPILED_RHS_RUNNER="$SCRIPT_DIR/run-compiled-rhs-conformance.py"

run_compiled_rhs_conformance_self_test() {
    log "Running compiled-RHS conformance harness self-test..."
    if python3 "$COMPILED_RHS_RUNNER" --self-test; then
        success "Compiled-RHS conformance harness self-test passed"
        return 0
    else
        error "Compiled-RHS conformance harness self-test failed"
        return 1
    fi
}

# Report the `unavailable` engines a run recorded, so a compiled producer that
# legitimately skipped says so in the stage log rather than passing in silence.
# Reads the report the runner just wrote; a run that produced none prints nothing.
_compiled_rhs_report_unavailable() {
    local report="$1"
    [ -f "$report" ] || return 0
    python3 - "$report" <<'PY' || true
import json, sys
try:
    with open(sys.argv[1]) as f:
        report = json.load(f)
except (OSError, ValueError):
    sys.exit(0)
for u in report.get("unavailable") or []:
    print(f"{u['binding']} / {u['engine']} engine unavailable: {u['reason']}")
for r in report.get("refusals") or []:
    print(f"{r['binding']} / {r['engine']} refused {r['fixture']}: "
          f"{r['rule']} — {r['reason']} [{r['verdict']}]")
PY
}

_run_compiled_rhs_stage() {
    local binding="$1" engine="$2" dir="$3" label="$4"
    shift 4
    if ! check_language_availability "$binding" "$dir"; then
        error "A REQUIRED binding\'s toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    local report="$OUTPUT_DIR/compiled_rhs/${binding}_${engine}_report.json"
    log "Running compiled-RHS conformance ($label)..."
    local rc=0
    "$@" python3 "$COMPILED_RHS_RUNNER" \
        --bindings "$binding" \
        --engine "$engine" \
        --output "$report" || rc=$?
    local note
    note="$(_compiled_rhs_report_unavailable "$report")"
    if [ -n "$note" ]; then
        while IFS= read -r line; do
            [ -n "$line" ] && warning "$line"
        done <<< "$note"
    fi
    return $rc
}

# Julia is the reference binding: its interpreter adapter re-evaluates every probe
# through the tree-walk evaluator and the runner asserts a match to the committed
# golden (the golden it produced) AND to every independent analytic_rhs anchor.
run_compiled_rhs_conformance_interpreter_julia() {
    _run_compiled_rhs_stage julia interpreter "$JULIA_DIR" "Julia interpreter" \
        env EARTHSCI_COMPILED_RHS_ADAPTER_JULIA="julia $JULIA_DIR/scripts/compiled_rhs_adapter.jl --compiler native"
}

# Rust drives the vectorized faq evaluator (ArrayCompiled::debug_eval_rhs / the
# tape executor) through the `conformance-adapters` feature binary.
run_compiled_rhs_conformance_interpreter_rust() {
    _run_compiled_rhs_stage rust interpreter "$RUST_DIR" "Rust interpreter" \
        env EARTHSCI_COMPILED_RHS_ADAPTER_RUST="$(rust_adapter_command earthsci-compiled-rhs-adapter-rust)"
}

# Python drives evaluate_rhs (the NumPy interpreter). PYTHONPATH is pinned to this
# worktree's package src so the adapter resolves from this checkout and not from a
# stray editable install pointing at another worktree.
run_compiled_rhs_conformance_interpreter_python() {
    _run_compiled_rhs_stage python interpreter "$PYTHON_DIR" "Python interpreter" \
        env EARTHSCI_COMPILED_RHS_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.compiled_rhs_adapter" \
            PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}"
}

# Python's compiled engine is its `jax` compiler, which needs the package's `jax`
# extra and JAX's 64-bit mode. Without JAX the adapter answers `unavailable` and the
# stage skips visibly, as in the main run. A REFUSAL is a failure (every fixture
# lists python in `compiled_required`).
run_compiled_rhs_conformance_compiled_python() {
    _run_compiled_rhs_stage python compiled "$PYTHON_DIR" "Python compiled (JAX)" \
        env EARTHSCI_COMPILED_RHS_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.compiled_rhs_adapter" \
            PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" JAX_ENABLE_X64=1
}

# Julia's compiled lane is direct StableHLO emission through the Reactant
# extension. OPT-IN under ESM_TEST_REACTANT=1 (the package's own Reactant tests
# are a separate suite, test/reactant/, with its own environment).
#
# The gate is not decoration. The adapter's compiled lane self-bootstraps
# scripts/compiled_rhs_reactant_env, and that environment lists Reactant, so
# `Pkg.instantiate()` INSTALLS Reactant — XLA runtime artifacts and all — and
# `using Reactant` then succeeds on any machine that can reach a registry. The
# adapter reserves its `unavailable` answer for Reactant failing to LOAD, so
# without this gate the stage would never skip: every run of this script, the
# main conformance workflow's included, would install Reactant and compile every
# fixture through XLA. That is precisely the cost xla-backends.yml exists to keep
# out of the workflow that runs on every push to pkg/**. (The stage's own comment
# used to say phase 2 had not landed yet and the adapter therefore answered
# `unavailable`; phase 2 landed in 85ef8c17a without touching this file.)
#
# When the variable IS set, julia is still `bindings_optional` for the compiled
# engine, so an adapter that genuinely cannot load Reactant skips. A REFUSAL (a
# model the emitter cannot lower) fails either way, whenever the fixture lists
# julia in its `compiled_required`.
run_compiled_rhs_conformance_compiled_julia() {
    if [ "${ESM_TEST_REACTANT:-0}" != "1" ]; then
        warning "julia / compiled engine not exercised: ESM_TEST_REACTANT is not 1 (set it, with Reactant installable, to run the direct StableHLO emitter; .github/workflows/xla-backends.yml does)"
        return 0
    fi
    _run_compiled_rhs_stage julia compiled "$JULIA_DIR" "Julia compiled (StableHLO)" \
        env EARTHSCI_COMPILED_RHS_ADAPTER_JULIA="julia $JULIA_DIR/scripts/compiled_rhs_adapter.jl --compiler native"
}

# Rust's compiled lane is XlaBuilder emission over the tape, behind the opt-in
# `xla` cargo feature, which needs the prebuilt XLA extension
# (scripts/fetch-xla-extension.sh) at $XLA_EXTENSION_DIR plus a libclang for
# its build script. When the variable is set the adapter is built with the
# feature and the stage gates the compiled engine; when it is unset the
# feature-less binary answers `unavailable` and the stage skips visibly.
# Availability is optional; a REFUSAL is a failure (every fixture lists rust
# in `compiled_required`).
run_compiled_rhs_conformance_compiled_rust() {
    local features="conformance-adapters"
    if [ -n "${XLA_EXTENSION_DIR:-}" ]; then
        features="conformance-adapters,xla"
    else
        log "XLA_EXTENSION_DIR is unset — the Rust compiled stage will report unavailable (run scripts/fetch-xla-extension.sh to enable it)"
    fi
    _run_compiled_rhs_stage rust compiled "$RUST_DIR" "Rust compiled (XlaBuilder)" \
        env EARTHSCI_COMPILED_RHS_ADAPTER_RUST="$(rust_adapter_command earthsci-compiled-rhs-adapter-rust "$features")"
}

# === Compiler-agreement conformance (compiler_agreement) ===
# The gate for `esm_problem`'s `compiler` keyword (API_SPEC §5.8): every compiler a
# binding offers must reproduce the Julia `interpreter` TRAJECTORY of the same
# document within the fixture's written band, or refuse it by name. compiled_rhs
# compares one right-hand side at fixed probe states; this tier compares a whole
# RUN, across the compilers of ONE binding as well as across bindings. That is the
# axis nothing else covers: a strict `native` default can be wrong in a way no
# cross-binding comparison sees, because every binding's `native` could be wrong
# the same way.
#
# Three rulings shape these stages:
#   * a model a compiler cannot lower is a REFUSAL, recorded as a NAMED EXCLUSION,
#     never a pass and never a silent skip — and never a fallback to another
#     compiler. From `interpreter`, and from Julia and Rust `native`, a refusal is
#     always a failure: the interpreter is complete over the evaluable core, and
#     `native` refuses by name only out-of-scope constructs (API_SPEC §5.8) that
#     no fixture carries. Python `native` is governed by the `required` map;
#   * AVAILABILITY and REFUSAL are two ledgers. `bindings_required` says a binding
#     must be able to ANSWER for a compiler; a fixture's `required` map says that
#     compiler must be able to RUN that document. `interpreter` and `native` are
#     both required in all three bindings, and Julia and Rust may never list
#     `native` as optional;
#   * a compiler whose runtime is not configured here reports `unavailable` WITH
#     ITS REASON and skips. A broken adapter does not: it fails.
#
# The adapters are built per binding and each stage declines to start until its
# own is on disk, saying so. The reference goldens are minted from the Julia
# adapter by `--write-golden --bindings julia --compiler interpreter` and are
# committed, so only a missing adapter can make a stage decline now. A decline is
# never a silent pass: the stage prints a warning naming exactly what is missing.
#
# WHERE EACH COMPILER IS GATED. `interpreter` and `native` are registered in the
# default run below, in julia, rust and python. The other two that have a working
# producer are gated at the same frequency but in workflows of their own, each
# reached by `--compiler-agreement-only <compiler>`, because each carries a cost
# the default run should not pay: `mtk` needs most of the SciML symbolic stack
# (.github/workflows/mtk-compiler.yml) and `xla` needs a 144 MB `xla_extension`
# a plain checkout does not fetch (.github/workflows/xla-backends.yml). The
# stage functions for both live here all the same, beside the rest. `sympy`
# (python), which CONFORMANCE_SPEC §5.44.5 also names, is still unwired.
# Contract: tests/conformance/compiler_agreement/README.md. Normative: CONFORMANCE_SPEC §5.44.
COMPILER_AGREEMENT_RUNNER="$SCRIPT_DIR/run-compiler-agreement-conformance.py"
COMPILER_AGREEMENT_GOLDEN_DIR="$TESTS_DIR/conformance/compiler_agreement/golden"
COMPILER_AGREEMENT_MANIFEST="$TESTS_DIR/conformance/compiler_agreement/manifest.json"

run_compiler_agreement_conformance_self_test() {
    log "Running compiler-agreement conformance harness self-test..."
    if python3 "$COMPILER_AGREEMENT_RUNNER" --self-test; then
        success "Compiler-agreement conformance harness self-test passed"
        return 0
    else
        error "Compiler-agreement conformance harness self-test failed"
        return 1
    fi
}

# The native coverage ledger (tests/conformance/native_coverage/, CONFORMANCE_SPEC
# §5.44.6). The census itself sweeps the whole corpus and EarthSciModels twice per
# binding, so it runs weekly in .github/workflows/native-coverage.yml, not here.
# What runs here is the always-on guard: the check's every arm on synthetic
# records, and both committed ledgers' shape.
run_native_coverage_self_test() {
    log "Running native-coverage ledger self-test..."
    if python3 "$SCRIPT_DIR/native-coverage.py" self-test; then
        success "Native-coverage ledger self-test passed"
        return 0
    else
        error "Native-coverage ledger self-test failed"
        return 1
    fi
}

# Report the refusals and the unavailable compilers a run recorded, so a producer
# that legitimately skipped or legitimately refused says so in the stage log rather
# than passing in silence. The named-exclusion list IS the coverage backlog of
# `xla`, `mtk` and `sympy`; a `native` or `interpreter` refusal is never on it.
_compiler_agreement_report_ledgers() {
    local report="$1"
    [ -f "$report" ] || return 0
    python3 - "$report" <<'PY' || true
import json, sys
try:
    with open(sys.argv[1]) as f:
        report = json.load(f)
except (OSError, ValueError):
    sys.exit(0)
for u in report.get("unavailable") or []:
    print(f"{u['binding']} / {u['compiler']} unavailable: {u['reason']}")
for r in report.get("refusals") or []:
    print(f"{r['binding']} / {r['compiler']} refused {r['fixture']}: "
          f"{r['rule']} — {r['reason']} [{r['verdict']}]")
PY
}

# The in-repo adapter each binding is planned to ship (CONFORMANCE_SPEC §5.44.5).
_compiler_agreement_adapter_path() {
    case "$1" in
        julia)  echo "$JULIA_DIR/scripts/compiler_agreement_adapter.jl" ;;
        rust)   echo "$RUST_DIR/src/bin/earthsci-compiler-agreement-adapter-rust.rs" ;;
        python) echo "$PYTHON_DIR/src/earthsci_ast/cli/compiler_agreement_adapter.py" ;;
        *)      echo "" ;;
    esac
}

_compiler_agreement_binding_dir() {
    case "$1" in
        julia)  echo "$JULIA_DIR" ;;
        rust)   echo "$RUST_DIR" ;;
        python) echo "$PYTHON_DIR" ;;
        *)      echo "" ;;
    esac
}

_run_compiler_agreement_stage() {
    local binding="$1" compiler="$2"
    local adapter dir
    adapter="$(_compiler_agreement_adapter_path "$binding")"
    dir="$(_compiler_agreement_binding_dir "$binding")"
    if [ -z "$adapter" ] || [ -z "$dir" ]; then
        error "compiler-agreement: $binding has no adapter mapping in this script"
        return 1
    fi
    # The adapter and the reference goldens are separate deliverables and each is
    # missing for its own reason, so each says so in its own words. A skip here is
    # never silent and never reads as a pass.
    if [ ! -e "$adapter" ]; then
        warning "compiler-agreement $compiler producer ($binding): UNAVAILABLE — no adapter at ${adapter#"$PROJECT_ROOT"/} yet"
        return 0
    fi
    if [ ! -d "$COMPILER_AGREEMENT_GOLDEN_DIR" ] || [ -z "$(ls -A "$COMPILER_AGREEMENT_GOLDEN_DIR" 2>/dev/null)" ]; then
        warning "compiler-agreement $compiler producer ($binding): UNAVAILABLE — no reference trajectory committed (mint golden/ with: python3 scripts/run-compiler-agreement-conformance.py --write-golden --bindings julia --compiler interpreter)"
        return 0
    fi
    if ! check_language_availability "$binding" "$dir"; then
        error "compiler-agreement $compiler producer ($binding): the toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    local report="$OUTPUT_DIR/compiler_agreement/${binding}_${compiler}_report.json"
    log "Running compiler-agreement conformance ($binding / $compiler)..."
    local rc=0
    case "$binding" in
        julia)
            env EARTHSCI_COMPILER_AGREEMENT_ADAPTER_JULIA="julia $adapter" \
                python3 "$COMPILER_AGREEMENT_RUNNER" \
                    --bindings "$binding" --compiler "$compiler" --output "$report" || rc=$?
            ;;
        rust)
            # Only the base feature set is named here. The runner adds `xla` to
            # it for `--compiler xla` and for nothing else
            # (`with_compiler_features` in the runner, the one place that choice
            # is made), so the `interpreter` and `native` stages never build the
            # `xla` crate graph. The `xla` stage needs the prebuilt extension at
            # $XLA_EXTENSION_DIR (scripts/fetch-xla-extension.sh); without it the
            # adapter is built without the feature and answers `unavailable`,
            # which is RED, because rust is `bindings_required` for `xla`.
            env EARTHSCI_COMPILER_AGREEMENT_ADAPTER_RUST="$(rust_adapter_command earthsci-compiler-agreement-adapter-rust)" \
                python3 "$COMPILER_AGREEMENT_RUNNER" \
                    --bindings "$binding" --compiler "$compiler" --output "$report" || rc=$?
            ;;
        python)
            # PYTHONPATH is pinned to this worktree's package src so the adapter
            # resolves from this checkout and not from a stray editable install
            # pointing at another worktree.
            # The `jax` compiler needs JAX's 64-bit mode; no other compiler reads
            # the variable.
            env EARTHSCI_COMPILER_AGREEMENT_ADAPTER_PYTHON="python3 -m earthsci_ast.cli.compiler_agreement_adapter" \
                PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" JAX_ENABLE_X64=1 \
                python3 "$COMPILER_AGREEMENT_RUNNER" \
                    --bindings "$binding" --compiler "$compiler" --output "$report" || rc=$?
            ;;
    esac
    local note
    note="$(_compiler_agreement_report_ledgers "$report")"
    if [ -n "$note" ]; then
        while IFS= read -r line; do
            [ -n "$line" ] && warning "$line"
        done <<< "$note"
    fi
    return $rc
}

# ── Inline-test conformance tiers (CONFORMANCE_SPEC.md §5.45) ───────────────
#
# A tier of this family has fixtures that are DOCUMENTS carrying their own
# esm-spec §6.6 `tests` blocks, and every binding runs the SAME documents
# through its OWN §6.6 runner under a NAMED compiler. It is the third shape the
# harness needs: `compiled_rhs` compares one right-hand side at fixed probe
# states and `compiler_agreement` compares a state trajectory keyed by bare
# element name, so neither can carry a §6.6.5 `coords` assertion, a `reduce`
# assertion, or an assertion on an OBSERVED — which is most of what a semantics
# fixture asserts.
#
# Each stage gates TWO things: each binding's own §6.6.3 verdict against the
# document's authored `expected`, and its ACTUAL reduction value against the
# committed Julia-`interpreter` golden. A refusal is a NAMED EXCLUSION printed
# with its code, or a failure; it is never a silent skip.
#
# Contract: tests/conformance/<tier>/README.md. Normative: CONFORMANCE_SPEC §5.45.
INLINE_TESTS_RUNNER="$SCRIPT_DIR/run-inline-tests-conformance.py"

INLINE_TESTS_TIERS=()

discover_inline_test_tiers() {
    python3 - "$TESTS_DIR/conformance" <<'PY'
import json
import sys
from pathlib import Path

root = Path(sys.argv[1])
tiers = []
for path in sorted(root.glob("*/manifest.json")):
    try:
        manifest = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(manifest, dict):
            raise ValueError("expected a JSON object")
        runner = manifest.get("runner", "")
        if not isinstance(runner, str):
            raise ValueError("runner must be a string")
        if runner == "inline_tests":
            if not isinstance(manifest.get("scope_excluded", {}), dict):
                raise ValueError("scope_excluded must be an object")
            tiers.append(path.parent.name)
    except (OSError, ValueError) as exc:
        sys.exit(f"{path}: {exc}")

if not tiers:
    sys.exit(f"{root}: no manifests declare runner 'inline_tests'")
print("\n".join(tiers))
PY
}

load_inline_test_tiers() {
    local tiers tier
    if ! tiers="$(discover_inline_test_tiers)"; then
        error "Could not discover inline-test conformance tiers"
        return 1
    fi
    while IFS= read -r tier; do
        INLINE_TESTS_TIERS+=("$tier")
    done <<< "$tiers"
}

run_inline_tests_conformance_self_test() {
    local rc=0 tier manifest
    for tier in "${INLINE_TESTS_TIERS[@]}"; do
        manifest="$TESTS_DIR/conformance/$tier/manifest.json"
        log "Running inline-test conformance harness self-test ($tier)..."
        if python3 "$INLINE_TESTS_RUNNER" --manifest "$manifest" --self-test; then
            success "Inline-test conformance harness self-test passed ($tier)"
        else
            error "Inline-test conformance harness self-test failed ($tier)"
            rc=1
        fi
    done
    return $rc
}

# The named exclusions a run recorded, so a producer that legitimately refused a
# fixture says so in the stage log rather than passing in silence. A `native`
# entry here can only be an out-of-scope construct; any other compiler's entries
# are its coverage backlog.
_inline_tests_report_ledgers() {
    local report="$1"
    [ -f "$report" ] || return 0
    python3 - "$report" <<'PY' || true
import json, sys
try:
    with open(sys.argv[1]) as f:
        report = json.load(f)
except (OSError, ValueError):
    sys.exit(0)
for x in report.get("named_exclusions") or []:
    print(f"{x['binding']} / {x['compiler']} refused {x['fixture']}: {x['code']} — {x['reason']}")
for x in report.get("property_exclusions") or []:
    print(f"{x['binding']} / {x['compiler']} excludes {x['fixture']} from {x['property']}: {x['reason']}")
for b, br in (report.get("bindings") or {}).items():
    for fid, fr in (br.get("fixtures") or {}).items():
        if fr.get("stale_exclusion"):
            print(fr["stale_exclusion"])
        for rec in (fr.get("properties") or {}).values():
            if rec.get("stale_exclusion"):
                print(f"{fid}: {rec['stale_exclusion']}")
PY
}

_inline_tests_adapter_path() {
    case "$1" in
        julia)  echo "$JULIA_DIR/scripts/inline_tests_adapter.jl" ;;
        rust)   echo "$RUST_DIR/src/bin/earthsci-inline-tests-adapter-rust.rs" ;;
        python) echo "$PYTHON_DIR/src/earthsci_ast/cli/inline_tests_adapter.py" ;;
        *)      echo "" ;;
    esac
}

_inline_tests_binding_dir() {
    case "$1" in
        julia)  echo "$JULIA_DIR" ;;
        rust)   echo "$RUST_DIR" ;;
        python) echo "$PYTHON_DIR" ;;
        *)      echo "" ;;
    esac
}

# Whether a tier's manifest scope-excludes a binding (it is then not run).
_inline_tests_scope_excludes() {
    python3 - "$1" "$2" "$3" <<'PY'
import json, sys
manifest, binding, compiler = sys.argv[1:]
entry = json.load(open(manifest)).get("scope_excluded", {}).get(binding)
excluded = compiler in entry["compilers"] if isinstance(entry, dict) else entry is not None
sys.exit(0 if excluded else 1)
PY
}

# Launch a binding's inline-test adapter with the given arguments, its output in
# the named log. A failed launch is shown, not returned: whatever outputs it
# wrote or did not write are graded either way.
_launch_inline_tests_adapter() {
    local binding="$1" log_path="$2" rc=0
    shift 2
    case "$binding" in
        julia)
            julia "$(_inline_tests_adapter_path julia)" "$@" > "$log_path" 2>&1 || rc=$?
            ;;
        rust)
            eval "$(rust_adapter_command earthsci-inline-tests-adapter-rust) \"\$@\"" \
                > "$log_path" 2>&1 || rc=$?
            ;;
        python)
            # PYTHONPATH is pinned to this worktree's package src so the
            # adapter resolves from this checkout and not from a stray
            # editable install pointing at another worktree.
            env PYTHONPATH="$PYTHON_DIR/src:${PYTHONPATH:-}" JAX_ENABLE_X64=1 \
                python3 -m earthsci_ast.cli.inline_tests_adapter "$@" > "$log_path" 2>&1 || rc=$?
            ;;
    esac
    if [ "$rc" -ne 0 ]; then
        warning "The $binding inline-test adapter exited with status $rc; last lines of $log_path:"
        tail -n 40 "$log_path"
    fi
}

# Grade one binding under one compiler on every tier. The adapter outputs stay
# in `raw_<binding>_<compiler>`, because every other compiler's right-hand side
# is compared with the same binding's interpreter output (CONFORMANCE_SPEC
# §5.45.6), so the interpreter stage of a binding runs first. The Julia adapter
# has already written its outputs (`launch_inline_tests_julia`).
_run_inline_tests_stage() {
    local binding="$1" compiler="$2"
    local adapter dir tier manifest report rc=0 note raw_dir
    adapter="$(_inline_tests_adapter_path "$binding")"
    dir="$(_inline_tests_binding_dir "$binding")"
    if [ -z "$adapter" ] || [ -z "$dir" ]; then
        error "inline-tests: $binding has no adapter mapping in this script"
        return 1
    fi
    if [ ! -e "$adapter" ]; then
        warning "inline-tests $compiler producer ($binding): UNAVAILABLE — no adapter at ${adapter#"$PROJECT_ROOT"/} yet"
        return 0
    fi
    if ! check_language_availability "$binding" "$dir"; then
        error "inline-tests $compiler producer ($binding): the toolchain is missing — this gate cannot run, so it FAILS (it must never silently pass)"
        return 1
    fi
    raw_dir="$OUTPUT_DIR/inline_tests/raw_${binding}_${compiler}"
    for tier in "${INLINE_TESTS_TIERS[@]}"; do
        manifest="$TESTS_DIR/conformance/$tier/manifest.json"
        report="$OUTPUT_DIR/inline_tests/${tier}_${binding}_${compiler}_report.json"
        # A binding, or one of its compilers, that the tier's manifest
        # scope-excludes is not run against it.
        if _inline_tests_scope_excludes "$manifest" "$binding" "$compiler"; then
            log "Skipping inline-test conformance ($tier / $binding / $compiler): the tier scope-excludes it"
            continue
        fi
        log "Running inline-test conformance ($tier / $binding / $compiler)..."
        if [ "$binding" != julia ]; then
            mkdir -p "$raw_dir" || return 1
            rm -f "$raw_dir/$tier.json"
            _launch_inline_tests_adapter "$binding" "$raw_dir/$tier.log" --compiler "$compiler" \
                --manifest "$manifest" --output "$raw_dir/$tier.json"
        fi
        python3 "$INLINE_TESTS_RUNNER" --manifest "$manifest" \
            --bindings "$binding" --compiler "$compiler" --output "$report" \
            --adapter-output "$raw_dir/$tier.json" \
            --reference-output "$OUTPUT_DIR/inline_tests/raw_${binding}_interpreter/$tier.json" || rc=$?
        note="$(_inline_tests_report_ledgers "$report")"
        if [ -n "$note" ]; then
            while IFS= read -r line; do
                [ -n "$line" ] && warning "$line"
            done <<< "$note"
        fi
    done
    return $rc
}

# `interpreter` is the reference evaluator and is complete over the evaluable
# core, so a refusal from it is a defect rather than coverage — which is why
# every tier of this family names it as well as the strict `native` default.
#
# The Julia adapter takes every tier in one launch, and both compilers too, so
# the second compiler reuses the methods the first one compiled. That is the
# least total work. With more than one job, `run_binding_stages` launches it once
# per compiler instead, which is more total work but finishes sooner.
run_inline_tests_conformance_julia() {
    launch_inline_tests_julia interpreter native || return 1
    grade_inline_tests_julia
}

# Launch the Julia adapter once, for every tier under each compiler named.
launch_inline_tests_julia() {
    if ! check_language_availability julia "$JULIA_DIR"; then
        error "Julia's toolchain is missing — the inline-test gate requires it"
        return 1
    fi
    local log_path compiler tier manifest raw_dir
    local -a batch_args=() compiler_args=()
    log_path="$OUTPUT_DIR/inline_tests/julia_adapter.log"
    if [ $# -eq 1 ]; then
        log_path="$OUTPUT_DIR/inline_tests/julia_$1_adapter.log"
    fi
    for compiler in "$@"; do
        compiler_args=(--compiler "$compiler")
        raw_dir="$OUTPUT_DIR/inline_tests/raw_julia_$compiler"
        rm -rf "$raw_dir" && mkdir -p "$raw_dir" || return 1
        for tier in "${INLINE_TESTS_TIERS[@]}"; do
            manifest="$TESTS_DIR/conformance/$tier/manifest.json"
            if ! _inline_tests_scope_excludes "$manifest" julia "$compiler"; then
                compiler_args+=(--manifest "$manifest" --output "$raw_dir/$tier.json")
            fi
        done
        if [ "${#compiler_args[@]}" -gt 2 ]; then
            if [ "${#batch_args[@]}" -gt 0 ]; then
                batch_args+=(--next)
            fi
            batch_args+=("${compiler_args[@]}")
        fi
    done

    if [ "${#batch_args[@]}" -gt 0 ]; then
        log "Running the Julia inline-test adapter ($*)..."
        _launch_inline_tests_adapter julia "$log_path" "${batch_args[@]}"
    fi
}

# Grade both compilers even when an adapter failure left only some reports.
grade_inline_tests_julia() {
    local rc=0
    _run_inline_tests_stage julia interpreter || rc=1
    _run_inline_tests_stage julia native || rc=1
    return "$rc"
}

# Rewrite one binding's lowering snapshot of every tier (CONFORMANCE_SPEC
# §5.45.6) from one native launch per tier, or one for all of them where the
# adapter takes several manifests. A tier that scope-excludes the binding launches
# nothing, and the runner removes any snapshot it still has.
write_lowering_snapshots() {
    local binding="$1" raw_dir="$OUTPUT_DIR/inline_tests/lowering_$1" tier manifest rc=0
    local -a args=()
    check_language_availability "$binding" "$(_inline_tests_binding_dir "$binding")" || return 1
    rm -rf "$raw_dir" && mkdir -p "$raw_dir" || return 1
    for tier in "${INLINE_TESTS_TIERS[@]}"; do
        manifest="$TESTS_DIR/conformance/$tier/manifest.json"
        _inline_tests_scope_excludes "$manifest" "$binding" && continue
        args+=(--manifest "$manifest" --output "$raw_dir/$tier.json")
        [ "$binding" = julia ] && continue
        _launch_inline_tests_adapter "$binding" "$raw_dir/$tier.log" --compiler native "${args[@]}"
        args=()
    done
    if [ "${#args[@]}" -gt 0 ]; then
        _launch_inline_tests_adapter julia "$raw_dir/adapter.log" --compiler native "${args[@]}"
    fi
    for tier in "${INLINE_TESTS_TIERS[@]}"; do
        manifest="$TESTS_DIR/conformance/$tier/manifest.json"
        python3 "$INLINE_TESTS_RUNNER" --manifest "$manifest" --bindings "$binding" \
            --compiler native --write-lowering --adapter-output "$raw_dir/$tier.json" || rc=1
    done
    return $rc
}

run_inline_tests_interpreter_rust()   { _run_inline_tests_stage rust interpreter; }
run_inline_tests_interpreter_python() { _run_inline_tests_stage python interpreter; }

# `native` is the strict default and is required for every fixture of every tier
# here: each required binding's `required` list names it, and a Julia or Rust
# refusal is red unless a named exclusion records an out-of-scope code
# (`unsupported_construct` or `unlowered_operator`, API_SPEC §5.8). Python is
# exempt: its native gaps are named exclusions with any code.
run_inline_tests_native_rust()   { _run_inline_tests_stage rust native; }
run_inline_tests_native_python() { _run_inline_tests_stage python native; }

# `jax` is held to native's standard: every fixture's `required` list names it for
# Python, a refusal needs a named exclusion, and an exclusion that no longer holds
# fails the stage. Not in the default run, which installs no JAX: see `--jax-only`.
run_inline_tests_jax_python()    { _run_inline_tests_stage python jax; }

# `interpreter` is bindings_required in all three: a compiler that cannot answer
# here is a missing runtime the tier will not tolerate, and a refusal is a defect.
run_compiler_agreement_interpreter_julia()  { _run_compiler_agreement_stage julia interpreter; }
run_compiler_agreement_interpreter_rust()   { _run_compiler_agreement_stage rust interpreter; }
run_compiler_agreement_interpreter_python() { _run_compiler_agreement_stage python interpreter; }

# `native` is the strict default: bindings_required in all three, and never
# bindings_optional in Julia or Rust. A Julia or Rust REFUSAL here is always red,
# whatever a fixture's `required` map says: `native` refuses by name only
# out-of-scope constructs (API_SPEC §5.8), and no fixture of this tier carries
# one. A Python refusal is red because every `required` map names native.
run_compiler_agreement_native_julia()  { _run_compiler_agreement_stage julia native; }
run_compiler_agreement_native_rust()   { _run_compiler_agreement_stage rust native; }
run_compiler_agreement_native_python() { _run_compiler_agreement_stage python native; }

# `mtk` is the SPECIALTY compiler that runs events and implicit equations — the
# constructs §5.39 has every other evaluator refuse. Julia only, and it needs
# ModelingToolkit plus a nonlinear solver, which live in an environment of their
# OWN: pkg/EarthSciAST.jl/scripts/compiler_agreement_mtk_env, activated by the
# adapter for this `--compiler` value alone. The sibling
# scripts/compiler_agreement_env — which every other Julia stage of this tier
# and the whole inline-test tier activates — no longer carries them, so no other
# stage resolves or precompiles that stack.
#
# This stage is NOT registered in the default run below. It is gated at the same
# frequency, in a workflow of its own (.github/workflows/mtk-compiler.yml, same
# triggers as the conformance workflow) that runs
# `--compiler-agreement-only mtk` against its own Julia depot cache. Julia is
# `bindings_required` for `mtk`, so an `unavailable` there is RED — the packages
# are declared, and a missing one is a broken environment rather than an
# optional runtime.
run_compiler_agreement_mtk_julia() { _run_compiler_agreement_stage julia mtk; }

# `xla` is the compiler whose availability is a property of the BUILD: Rust needs
# the non-default `xla` Cargo feature and an unpacked `xla_extension` at
# XLA_EXTENSION_DIR, and Julia needs Reactant. Neither is present in a plain
# checkout, and for the `bindings_required` rust an `unavailable` is RED — so
# like `mtk` these stages are not in the default run. `XLA Compiled Backends`
# (.github/workflows/xla-backends.yml) fetches the extension and then runs
# `--compiler-agreement-only xla`. Julia is `bindings_optional` for this
# compiler and stays that way: on a runner without Julia the gate skips it
# visibly, and where Julia IS present an unconfigured Reactant is a legal
# `unavailable`.
run_compiler_agreement_xla_rust()  { _run_compiler_agreement_stage rust xla; }
run_compiler_agreement_xla_julia() { _run_compiler_agreement_stage julia xla; }

# `jax` needs the Python package's `jax` extra. Python is `bindings_required` for it,
# so an `unavailable` is RED, and like `mtk` and `xla` it is not in the default run.
# `--jax-only` runs it, in the `python-jax` job of conformance-testing.yml.
run_compiler_agreement_jax_python() { _run_compiler_agreement_stage python jax; }

# `rhs_program` and what is made from one, `compile_kernels`, `initial_state` and
# binary32. Julia and Rust gate the same manifests in their own test suites.
run_program_surface_self_test() {
    python3 "$SCRIPT_DIR/run-program-surface-conformance.py" --self-test
}
run_program_surface_jax_python() {
    python3 "$SCRIPT_DIR/run-program-surface-conformance.py" \
        --output "$OUTPUT_DIR/program_surface/python_jax_report.json"
}

# The `--jax-only` run. Like the single-compiler gate below it leaves $OUTPUT_DIR
# as it finds it, apart from the reports it writes.
run_jax_only() {
    run_stage "compiled-RHS self-test" run_compiled_rhs_conformance_self_test
    run_stage "compiled-RHS compiled producer (python)" run_compiled_rhs_conformance_compiled_python
    # Python is optional for the compiled engine, so the runner passes an adapter
    # that answers `unavailable`. This run exists to measure `jax`, so here it fails.
    run_stage "compiled-RHS compiled engine ran (python)" \
        python3 "$SCRIPT_DIR/assert-compiled-rhs-available.py" \
        "$OUTPUT_DIR/compiled_rhs/python_compiled_report.json" python
    run_stage "compiler-agreement self-test" run_compiler_agreement_conformance_self_test
    run_stage "compiler-agreement jax producer (python)" run_compiler_agreement_jax_python
    run_stage "inline-test self-test" run_inline_tests_conformance_self_test
    run_stage "inline-test interpreter producer (python)" run_inline_tests_interpreter_python
    run_stage "inline-test jax producer (python)" run_inline_tests_jax_python
    run_stage "program-surface self-test" run_program_surface_self_test
    run_stage "program-surface jax tests (python)" run_program_surface_jax_python
}

# The bindings the ledger names for one compiler, `<binding> required` or
# `<binding> optional` per line, required first. Reading the manifest is what
# keeps `--compiler-agreement-only` from carrying a second, silently stale copy
# of the ledger. python3 is already a hard dependency of this script.
_compiler_agreement_ledger_bindings() {
    python3 - "$COMPILER_AGREEMENT_MANIFEST" "$1" <<'PY'
import json, sys
path, compiler = sys.argv[1], sys.argv[2]
try:
    with open(path) as f:
        manifest = json.load(f)
except (OSError, ValueError) as e:
    sys.stderr.write(f"cannot read {path}: {e}\n")
    sys.exit(1)
block = (manifest.get("compilers") or {}).get(compiler)
if block is None:
    sys.stderr.write(f"{path} carries no `compilers.{compiler}` block\n")
    sys.exit(1)
seen = set()
for tier in ("required", "optional"):
    for binding in block.get(f"bindings_{tier}") or []:
        if binding not in seen:
            seen.add(binding)
            print(f"{binding} {tier}")
PY
}

# The `--compiler-agreement-only` run: the always-on self-test, then one producer
# stage per binding the ledger names for this compiler. Nothing else — not the
# corpus manifest, not the per-binding suites, not another tier. It deliberately
# does NOT call setup_output_dirs either: that wipes $OUTPUT_DIR, and the XLA
# workflow runs this AFTER a compiled_rhs report has been written there. The
# runner creates its own report directory.
run_compiler_agreement_only() {
    local compiler="$1"
    local ledger binding tier dir fn
    if ! ledger="$(_compiler_agreement_ledger_bindings "$compiler")"; then
        error "compiler-agreement: could not read the bindings for '$compiler' from the tier manifest"
        exit 2
    fi
    if [ -z "$ledger" ]; then
        error "compiler-agreement: the ledger names no binding for '$compiler' — there is nothing to gate, which is a manifest error rather than a green run"
        exit 2
    fi

    run_stage "compiler-agreement self-test" run_compiler_agreement_conformance_self_test
    while read -r binding tier; do
        [ -n "$binding" ] || continue
        # `bindings_optional` means the binding need not ANSWER for this
        # compiler, and a runner provisioned for one binding's expensive
        # compiler is exactly where the other's toolchain is absent. Skipping it
        # visibly is the ledger's own semantics; a `bindings_required` binding
        # falls through and the stage FAILS on the missing toolchain, as it must.
        if [ "$tier" = "optional" ]; then
            dir="$(_compiler_agreement_binding_dir "$binding")"
            if ! check_language_availability "$binding" "$dir" >/dev/null 2>&1; then
                warning "compiler-agreement $compiler producer ($binding): SKIPPED — $binding is bindings_optional for '$compiler' and its toolchain is not on this machine"
                continue
            fi
        fi
        # Go through the named stage function where this file defines one, so
        # every stage of the tier is a `run_compiler_agreement_*` a reader can
        # grep for, whether the default run registers it or only this gate
        # reaches it. The generic helper is the fallback for a
        # (compiler, binding) pair with no wrapper yet — `sympy` / python, whose
        # producer is still unwired.
        fn="run_compiler_agreement_${compiler}_${binding}"
        if declare -F "$fn" > /dev/null; then
            run_stage "compiler-agreement $compiler producer ($binding)" "$fn"
        else
            run_stage "compiler-agreement $compiler producer ($binding)" \
                _run_compiler_agreement_stage "$binding" "$compiler"
        fi
    done <<< "$ledger"
}

# The property-corpus round trip (gt-3fbf). Each binding reads the shared
# hypothesis-generated corpus, parses and re-serializes each expression, and
# saves the result beside its other outputs. `compare_property_corpus` diffs
# those files and writes a per-fixture divergence report, so reviewers can see
# which expression shapes cause divergence.
PROPERTY_CORPUS="$PROJECT_ROOT/tests/property_corpus/expressions"

ensure_property_corpus() {
    if [ ! -d "$PROPERTY_CORPUS" ] || [ -z "$(ls "$PROPERTY_CORPUS"/expr_*.json 2>/dev/null)" ]; then
        warning "Property corpus empty or missing at $PROPERTY_CORPUS — regenerating"
        python3 "$SCRIPT_DIR/generate-property-corpus.py" --count 50 --out "$PROPERTY_CORPUS"
    fi
}

run_property_corpus_producer() {
    log "Running the property-corpus round trip ($1)..."
    python3 "$SCRIPT_DIR/run-property-corpus-conformance.py" \
        --corpus "$PROPERTY_CORPUS" \
        --bindings "$1" \
        --save-outputs "$OUTPUT_DIR"
}

compare_property_corpus() {
    log "Comparing property-corpus round trips..."
    # Naming no binding selects all five and any saved optional participant.
    local -a only=()
    if [ -n "$BINDING_ONLY" ]; then
        only=(--bindings "$BINDING_ONLY")
    fi

    # THE gate: bindings that re-serialize the same expression differently do not
    # implement one format, so any divergence fails.
    #
    # This used to pass `--require-divergence`, which exits 1 **iff
    # diverged_count == 0** — so real divergence could never fail the harness and
    # fixing every divergence would have turned the build RED (audit F7). The
    # corpus-quality question that flag answers is real, but it belongs to the
    # corpus generator's own acceptance check, not to the conformance gate.
    #
    # The SOURCE fixture is now a sixth participant (2026-09-01), so this stage
    # is REFERENCE-COMPARING rather than cross-binding-agreeing: five bindings
    # that dropped the same expression field used to agree perfectly and pass.
    #
    # `--fail-on-source-mismatch` makes that comparison a gate: the bindings
    # agreeing with each other but not with the authored fixture fails too. A
    # corpus fixture must already be in canonical form, so a fixture that spells
    # a number non-canonically (`0.0` where CONFORMANCE_SPEC.md §5.5.3.1 rule 1
    # requires the integer literal `0`) is a corpus defect, and fixing it means
    # correcting the fixture, not relaxing this flag. The one deliberate
    # exception tests that normalization itself: its canonical form is authored
    # in tests/property_corpus/expected/ under the same name, and is its oracle.
    python3 "$SCRIPT_DIR/run-property-corpus-conformance.py" \
        --corpus "$PROPERTY_CORPUS" \
        --saved-outputs "$OUTPUT_DIR" \
        "${only[@]}" \
        --required-bindings "${REQUIRED_BINDINGS[@]}" \
        --output "$OUTPUT_DIR/property_corpus_report.json" \
        --fail-on-divergence \
        --fail-on-source-mismatch
}

# Main execution
#
# EVERY gate runs, and EVERY failure is collected, so one run produces the whole
# failure list rather than the first one. The run then exits NON-ZERO if anything
# failed.
#
# What this replaces (audit C1): `failed_languages` was printed via `error()` and
# then never consulted. `main` proceeded whenever >= 2 languages succeeded and
# ended on an unconditional `success` echo — so the command CLAUDE.md tells
# developers to run printed "Cross-language conformance testing completed
# successfully!" and **exited 0 with Julia, Rust and Go all failing**. There is no
# ">= 2 succeeded" clause any more: all five bindings are required.
declare -a FAILED_STAGES=()

# BEFORE ADDING A STAGE, pick its shape deliberately. Every stage below is one
# of three, and they are NOT equally strong:
#
#   reference-comparing    — output matches an oracle OUTSIDE the bindings (a
#                            committed golden, an analytic solution, an
#                            independent reference, or the authored source
#                            document). The strong shape.
#   cross-binding-agreeing — all five bindings say the same thing. Cannot see a
#                            SHARED WRONG ANSWER; `check_agreement` in
#                            compare-conformance-outputs.py:440 says so itself.
#   self-comparing         — a binding agrees with ITSELF on a second pass.
#                            Cannot see anything lost on the FIRST pass. Weakest;
#                            never the only gate on a property.
#
# The round-trip and property-corpus stages were both silently self-comparing /
# cross-binding-agreeing until 2026-09-01 and are now reference-comparing. The
# per-stage classification table lives in tests/conformance/README.md
# ("What shape is a conformance stage?") — keep it current when adding one.
run_stage() {
    local name="$1"
    shift
    local start secs
    start=$(date +%s)
    if "$@"; then
        secs=$(( $(date +%s) - start ))
        record_timing "$name" "$secs"
        success "$name (${secs}s)"
    else
        secs=$(( $(date +%s) - start ))
        record_timing "$name (FAILED)" "$secs"
        error "$name FAILED (${secs}s)"
        FAILED_STAGES+=("$name")
    fi
}

# Stages that may run at once. `queue_stage` takes what `run_stage` takes. With
# one job it runs the stage on the spot. With more it starts the stage in the
# background once a job is free, with the output in a file, and
# `finish_queued_stages` waits for all of them, then prints each log whole and
# collects each verdict, in the order they were queued. A stage that reads
# another stage's output is run after `finish_queued_stages`, not queued.
declare -a QUEUED_STAGES=()
STAGE_LOG_DIR=""

queue_stage() {
    local name="$1" base
    if [ "$STAGE_JOBS" -eq 1 ]; then
        run_stage "$@"
        cd "$PROJECT_ROOT"
        return 0
    fi
    while [ "$(jobs -rp | wc -l)" -ge "$STAGE_JOBS" ]; do
        wait -n || true
    done
    base="$STAGE_LOG_DIR/${#QUEUED_STAGES[@]}"
    QUEUED_STAGES+=("$name")
    log "Starting: $name"
    # The subshell has its own copy of the timing and failure lists, so it
    # writes what this stage added to them to a file for the parent to read.
    (
        STAGE_TIMINGS=()
        FAILED_STAGES=()
        run_stage "$@"
        {
            for line in "${STAGE_TIMINGS[@]}"; do printf 'timing\t%s\n' "$line"; done
            for line in "${FAILED_STAGES[@]}"; do printf 'failed\t%s\n' "$line"; done
        } > "$base.verdict"
    ) > "$base.log" 2>&1 &
}

finish_queued_stages() {
    local i base kind value
    wait
    for i in "${!QUEUED_STAGES[@]}"; do
        base="$STAGE_LOG_DIR/$i"
        echo
        cat "$base.log"
        if [ ! -s "$base.verdict" ]; then
            error "${QUEUED_STAGES[$i]} ended without a verdict"
            FAILED_STAGES+=("${QUEUED_STAGES[$i]}")
            continue
        fi
        while IFS=$'\t' read -r kind value; do
            case "$kind" in
                timing) STAGE_TIMINGS+=("$value") ;;
                failed) FAILED_STAGES+=("$value") ;;
            esac
        done < "$base.verdict"
    done
    QUEUED_STAGES=()
}

# Bring the environments the Julia adapters activate up to date. Each adapter
# does this for itself, but two that start together on a fresh checkout would
# write the same Manifest.toml at the same time.
prepare_julia_adapter_envs() {
    check_language_availability julia "$JULIA_DIR" || return 1
    log "Preparing the Julia adapter environments..."
    julia --startup-file=no -e '
        include(joinpath(ARGS[1], "adapter_support.jl"))
        foreach(activate_adapter_env, unique(abspath.(ARGS[2:end])))' \
        "$JULIA_DIR/scripts" "$JULIA_DIR/scripts/compiler_agreement_env" \
        "${ESM_JULIA_CONFORMANCE_ENV:-$JULIA_DIR/scripts/pde_sim_adapter}"
}

# Every stage of one binding. TypeScript and Go have only the two corpora:
# neither has an evaluator, so the numerical tiers do not name them.
run_binding_stages() {
    local binding="$1"
    if [ "$STAGE_JOBS" -gt 1 ]; then
        STAGE_LOG_DIR="$OUTPUT_DIR/stage_logs/$binding"
        mkdir -p "$STAGE_LOG_DIR"
        if [ "$binding" = julia ]; then
            run_stage "adapter environments (julia)" prepare_julia_adapter_envs
            # The longest two, so they start first.
            queue_stage "inline-test interpreter adapter (julia)" launch_inline_tests_julia interpreter
            queue_stage "inline-test native adapter (julia)" launch_inline_tests_julia native
        fi
    fi

    queue_stage "binding:$binding" "run_${binding}_tests"
    queue_stage "property-corpus producer ($binding)" run_property_corpus_producer "$binding"
    case "$binding" in
        typescript|go)
            finish_queued_stages
            return 0
            ;;
    esac

    queue_stage "determinism producer ($binding)" "run_determinism_conformance_$binding"
    queue_stage "cadence producer ($binding)" "run_cadence_conformance_$binding"
    queue_stage "PDE-simulation producer ($binding)" "run_pde_simulation_conformance_$binding"
    queue_stage "full-pipeline PDE producer ($binding)" "run_pde_pipeline_conformance_$binding"
    queue_stage "compiled-RHS interpreter producer ($binding)" "run_compiled_rhs_conformance_interpreter_$binding"
    if [ "$binding" != python ]; then
        queue_stage "compiled-RHS compiled producer ($binding)" "run_compiled_rhs_conformance_compiled_$binding"
    fi
    # No `mtk` and no `xla` stage here on purpose — each is gated just as often,
    # in its own workflow, via `--compiler-agreement-only`. See the tier header.
    queue_stage "compiler-agreement interpreter producer ($binding)" "run_compiler_agreement_interpreter_$binding"
    queue_stage "compiler-agreement native producer ($binding)" "run_compiler_agreement_native_$binding"

    # The native inline-test grading reads the interpreter's output.
    if [ "$binding" != julia ]; then
        queue_stage "inline-test interpreter producer ($binding)" "run_inline_tests_interpreter_$binding"
        finish_queued_stages
        run_stage "inline-test native producer ($binding)" "run_inline_tests_native_$binding"
    elif [ "$STAGE_JOBS" -gt 1 ]; then
        finish_queued_stages
        run_stage "inline-test interpreter and native producers (julia)" grade_inline_tests_julia
    else
        run_stage "inline-test interpreter and native producers (julia)" run_inline_tests_conformance_julia
    fi
}

# The checks that run no binding: each harness against its own goldens and
# negative controls, and the schema's field classification.
run_harness_checks() {
    run_stage "metaparameter-substitution field classification" \
        check_metaparameter_substitution_fields
    run_stage "determinism self-test" run_determinism_conformance_self_test
    run_stage "geometry self-test" run_geometry_conformance_self_test
    run_stage "cadence self-test" run_cadence_conformance_self_test
    run_stage "PDE-simulation self-test" run_pde_simulation_conformance_self_test
    run_stage "full-pipeline PDE self-test" run_pde_pipeline_conformance_self_test
    run_stage "compiled-RHS self-test" run_compiled_rhs_conformance_self_test
    run_stage "compiler-agreement self-test" run_compiler_agreement_conformance_self_test
    run_stage "native-coverage self-test" run_native_coverage_self_test
    run_stage "inline-test self-test" run_inline_tests_conformance_self_test
}

# Print every stage's wall-clock, slowest first. Without this the only way to
# learn where a 45-minute run went was to diff the log's timestamp prefixes by
# hand — and when the run is killed at the wall there is no summary at all
# (issue #224). Printed before the pass/fail verdict so it survives either.
print_timing_summary() {
    if [ ${#STAGE_TIMINGS[@]} -eq 0 ]; then
        return 0
    fi
    echo
    log "Stage wall-clock, slowest first:"
    printf '%s\n' "${STAGE_TIMINGS[@]}" | sort -rn | awk -F'\t' '{printf "  %6ds  %s\n", $1, $2}'
}

# The end of every run, whichever run it was: the timing table, then the verdict
# naming each failed stage, then the exit code. Shared so the `--compiler-
# agreement-only` gate cannot grow a second, subtly different way to report red.
finish_run() {
    local what="$1"
    print_timing_summary
    echo
    if [ ${#FAILED_STAGES[@]} -eq 0 ]; then
        success "$what PASSED"
        log "Results available in: $OUTPUT_DIR"
        exit 0
    fi
    error "$what FAILED — ${#FAILED_STAGES[@]} stage(s):"
    local stage
    for stage in "${FAILED_STAGES[@]}"; do
        error "  · $stage"
    done
    log "Results available in: $OUTPUT_DIR"
    exit 1
}

# A name outside the five is a broken invocation, not a binding that did not run.
require_binding_name() {
    local name
    for name in "${ALL_BINDINGS[@]}"; do
        if [ "$2" = "$name" ]; then
            return 0
        fi
    done
    error "$1: '$2' is not a binding. Expected one of: ${ALL_BINDINGS[*]}"
    exit 2
}

main() {
    local binding
    while [ $# -gt 0 ]; do
        case "$1" in
            --skip-binding-suites) SKIP_BINDING_SUITES=1 ;;
            --compiler-agreement-only)
                shift
                if [ $# -eq 0 ]; then
                    error "--compiler-agreement-only needs a compiler: $COMPILER_AGREEMENT_VOCABULARY"
                    usage >&2
                    exit 2
                fi
                case " $COMPILER_AGREEMENT_VOCABULARY " in
                    *" $1 "*) COMPILER_AGREEMENT_ONLY="$1" ;;
                    *)
                        error "--compiler-agreement-only: '$1' is not an API_SPEC §5.8 compiler. Expected one of: $COMPILER_AGREEMENT_VOCABULARY"
                        exit 2
                        ;;
                esac
                ;;
            --jax-only) JAX_ONLY=1 ;;
            --write-lowering)
                shift
                case "${1:-}" in
                    julia|rust) WRITE_LOWERING="$1" ;;
                    *)
                        error "--write-lowering needs a binding with lowering snapshots: julia or rust"
                        exit 2
                        ;;
                esac
                ;;
            --binding-only)
                shift
                BINDING_ONLY="${1:-}"
                require_binding_name --binding-only "$BINDING_ONLY"
                ;;
            --compare-only)
                shift
                COMPARE_ONLY="${1:-}"
                IFS=',' read -r -a REQUIRED_BINDINGS <<< "$COMPARE_ONLY"
                if [ ${#REQUIRED_BINDINGS[@]} -eq 0 ]; then
                    require_binding_name --compare-only ""
                fi
                for binding in "${REQUIRED_BINDINGS[@]}"; do
                    require_binding_name --compare-only "$binding"
                done
                ;;
            --jobs)
                shift
                STAGE_JOBS="${1:-}"
                if ! [[ "$STAGE_JOBS" =~ ^[1-9][0-9]*$ ]]; then
                    error "--jobs needs a positive integer, not '$STAGE_JOBS'"
                    exit 2
                fi
                ;;
            -h|--help) usage; exit 0 ;;
            *) error "Unknown option: $1"; usage >&2; exit 2 ;;
        esac
        [ $# -eq 0 ] || shift
    done
    local mode modes=0
    for mode in "$BINDING_ONLY" "$COMPARE_ONLY" "$COMPILER_AGREEMENT_ONLY"; do
        [ -z "$mode" ] || modes=$((modes + 1))
    done
    if [ "$modes" -gt 1 ]; then
        error "Give at most one of --binding-only, --compare-only and --compiler-agreement-only"
        exit 2
    fi

    # The single-compiler gate is the WHOLE run when it is asked for: the
    # compiler-agreement self-test and that compiler's producer stages, and
    # nothing below this block.
    if [ -n "$COMPILER_AGREEMENT_ONLY" ]; then
        log "Starting compiler-agreement conformance for '$COMPILER_AGREEMENT_ONLY' only..."
        log "Project root: $PROJECT_ROOT"
        log "Every other stage is SKIPPED, the per-binding test suites included."
        run_compiler_agreement_only "$COMPILER_AGREEMENT_ONLY"
        finish_run "Compiler-agreement conformance ($COMPILER_AGREEMENT_ONLY)"
    fi

    if [ "$JAX_ONLY" = 1 ]; then
        load_inline_test_tiers || exit 1
        log "Starting conformance for the Python binding's jax compiler only..."
        log "Every other stage is SKIPPED, the per-binding test suites included."
        run_jax_only
        finish_run "Conformance of the jax compiler"
    fi

    if [ -n "$WRITE_LOWERING" ]; then
        load_inline_test_tiers || exit 1
        write_lowering_snapshots "$WRITE_LOWERING"
        exit $?
    fi

    log "Starting cross-language conformance testing..."
    log "Project root: $PROJECT_ROOT"
    if [ -n "$COMPARE_ONLY" ]; then
        log "No binding runs. Outputs required from: ${REQUIRED_BINDINGS[*]}"
    elif [ "$SKIP_BINDING_SUITES" = "1" ]; then
        log "Per-binding test suites: SKIPPED. Producers still run."
    else
        log "Per-binding test suites: enabled"
    fi

    load_inline_test_tiers || exit 1

    local what="Cross-language conformance testing"
    local -a run_bindings=("${ALL_BINDINGS[@]}")
    if [ -n "$BINDING_ONLY" ]; then
        what="Conformance of the $BINDING_ONLY binding"
        run_bindings=("$BINDING_ONLY")
        COMPARED_BINDINGS=("$BINDING_ONLY")
        REQUIRED_BINDINGS=("$BINDING_ONLY")
        clear_binding_outputs "$BINDING_ONLY"
    elif [ -n "$COMPARE_ONLY" ]; then
        what="Cross-language comparison"
        run_bindings=()
        clear_comparison
    else
        setup_output_dirs
    fi

    # Nothing can be tested without the corpus manifest, so this one IS fatal.
    if ! build_corpus_manifest; then
        error "Corpus manifest could not be built — nothing to test"
        exit 1
    fi
    ensure_property_corpus

    if [ -z "$BINDING_ONLY" ]; then
        run_harness_checks
    fi

    for binding in "${run_bindings[@]}"; do
        run_binding_stages "$binding"
    done

    if [ -z "$BINDING_ONLY$COMPARE_ONLY" ] && {
        [ -n "${EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN:-}" ] ||
            command -v earthsci-property-corpus-adapter-lean >/dev/null
    }; then
        run_stage "property-corpus producer (lean)" run_property_corpus_producer lean
    fi

    # The comparison runs even when a binding failed: a binding whose test suite
    # is red may still have written its outputs, and one that wrote none is
    # reported as a coverage failure.
    run_stage "cross-language comparison" compare_outputs
    if [ -z "$BINDING_ONLY" ]; then
        run_stage "conformance report" generate_report
    fi
    run_stage "property-corpus round-trip" compare_property_corpus

    finish_run "$what"
}

# Check if script is being run directly
if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then
    main "$@"
fi
