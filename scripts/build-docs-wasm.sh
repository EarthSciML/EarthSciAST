#!/usr/bin/env bash
# Build the browser assets the docs site serves, into docs/static/ (ignored by
# git; the docs workflow runs this before bundling, so they are versioned with
# the docs and served from earthsci.dev):
#
#   docs/static/wasm/      earthsci_ast.js + earthsci_ast_bg.wasm (+ .d.ts):
#                          the browser build, crate `earthsci-ast-wasm`
#                          (pkg/earthsci-ast-rs/wasm/: the Rust binding's
#                          `wasm` API plus EarthSciIntegrator's plan and run),
#                          for `wasm-pack --target web` (an ES module; call its
#                          default export `init()` before any other export).
#                          Served at /ast/wasm/ (latest release) and
#                          /ast/<version>/wasm/ (`dev`, `vX.Y.Z`).
#   docs/static/typst/     the `@preview/esm:0.1.0` Typst package as a
#                          package directory (preview/esm/0.1.0/...; use it
#                          as `typst compile --package-path`), the
#                          packages.typst.org-style tarball
#                          (preview/esm-0.1.0.tar.gz) and files.json listing
#                          every file. Served at /ast/typst/.
#
# Needs wasm-pack and the wasm32-unknown-unknown target.
#
# The module is built with WebAssembly's 128-bit vectors (`simd128`).
# WASM_SIMD=0 builds it without the target feature. Either module needs a host
# with WebAssembly SIMD, because dependencies hold vector code of their own.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
static="$root/docs/static"

# --- the Rust binding -------------------------------------------------------
"$root/scripts/check-browser-wasm-deps.sh"
rm -rf "$static/wasm"
# getrandom (through faer's rand) needs its wasm backend selected by cfg.
# RUSTFLAGS in the environment replaces a cargo config file's flags, so all of
# them are given here.
flags="--cfg getrandom_backend=\"wasm_js\""
[ "${WASM_SIMD:-1}" = 0 ] || flags+=" -C target-feature=+simd128"
RUSTFLAGS="${RUSTFLAGS:-} $flags" \
  wasm-pack build "$root/pkg/earthsci-ast-rs/wasm" --release --target web \
  --out-dir "$static/wasm" --out-name earthsci_ast --no-pack --locked
rm -f "$static/wasm/.gitignore"
cat >"$static/wasm/README.md" <<'README'
# EarthSciAST in the browser and in Node

`earthsci_ast.js` is an ES module (wasm-bindgen `--target web`); every export
is documented in `earthsci_ast.d.ts`. Initialise it once before calling
anything else. The host needs WebAssembly SIMD: Chrome 91, Firefox 89, Safari
16.4, Node 16.4 or later.

Browser:

    import init, * as esm from "/ast/wasm/earthsci_ast.js";
    await init();  // fetches earthsci_ast_bg.wasm next to the module

Node (18+; `fetch` cannot read a file: URL, so pass the bytes):

    import { readFile } from "node:fs/promises";
    import init, * as esm from "./wasm/earthsci_ast.js";
    await init({ module_or_path: await readFile(new URL("./wasm/earthsci_ast_bg.wasm", import.meta.url)) });

Then, for example:

    const typ = esm.print_document(jsonText, "typst");
    const { document, diagnostics } = esm.parse_document(typ, "typst");
    const prob = esm.Problem.build(jsonText, 0, 1, "{}", "{}");
    // An array OBSERVED is only recorded when named in outputObserved.
    const sol = prob.solve(JSON.stringify({ alg: "erk", outputPoints: 60, outputObserved: ["eta"] }));
    const { shape, time, data } = sol.field("u");  // row-major [time, ...shape]
    const eta = sol.field("eta");                   // same layout
    sol.free(); prob.free();  // wasm handles are not garbage collected

EarthSciIntegrator: plan a run configuration (EarthSciIntegrator
spec/run-config.md) against a model, then run the plan. The model must be one
document with no data-fed parameters.

    const plan = esm.IntegratorPlan.plan(runConfigText, modelText);
    // With step.dt, sample the initial state and every fixed macro-step boundary.
    // Without step.dt, return only the initial and final states.
    // Each state has one array per time, column-major (first index fastest).
    const { time, index_sets, states, stats } = plan.run();
    const { shape, values } = states["Decay.u"];
    const files = plan.files();  // the plan directory: { "plan.json": ..., ... }
    plan.free();
    // A plan made elsewhere (`esm plan`), from its files' text:
    const again = esm.IntegratorPlan.fromFiles(files);
README
wasm="$static/wasm/earthsci_ast_bg.wasm"
echo "built $wasm ($(wc -c <"$wasm" | tr -d ' ') bytes, $(gzip -9c "$wasm" | wc -c | tr -d ' ') gzipped)"

# --- the Typst package ------------------------------------------------------
# Laid out as a Typst package directory, so the folder works as is with
# `typst compile --package-path docs/static/typst` (and a mirror of it with
# typst.ts): `preview/<name>/<version>/...`, plus the packages.typst.org-style
# tarball `preview/<name>-<version>.tar.gz` and `files.json`, every file's
# path relative to docs/static/typst/.
rm -rf "$static/typst"
for pkg in "$root"/typst/packages/preview/*/*/; do
  version="$(basename "$pkg")"
  name="$(basename "$(dirname "$pkg")")"
  mkdir -p "$static/typst/preview/$name"
  cp -R "$pkg" "$static/typst/preview/$name/$version"
  # Bare entry names (`lib.typ`, never `./lib.typ`), as Universe tarballs
  # store them: typst.ts refuses a `./` entry as outside the project root.
  tarball="$static/typst/preview/$name-$version.tar.gz"
  (cd "$pkg" && find . -type f | sed 's|^\./||' | LC_ALL=C sort | tar -czf "$tarball" -T -)
  if tar -tzf "$tarball" | grep -q '^\./'; then
    echo "error: $tarball has ./-prefixed entries" >&2
    exit 1
  fi
  echo "packaged @preview/$name:$version"
done
(cd "$static/typst" && find . -type f ! -name files.json | sed 's|^\./||' | LC_ALL=C sort |
  python3 -c 'import json, sys; print(json.dumps([l.strip() for l in sys.stdin], indent=2))' >files.json)
