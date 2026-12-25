#!/usr/bin/env bash
# All integrator entry points in a browser build must use the browser API's
# exact earthsci-ast package ID, including its source.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cargo metadata --locked --format-version 1 --filter-platform wasm32-unknown-unknown \
  --manifest-path "$root/pkg/earthsci-ast-rs/wasm/Cargo.toml" "$@" |
  jq -er '
    .resolve as $resolve
    | INDEX($resolve.nodes[]; .id) as $nodes
    | $nodes[$resolve.root].deps as $deps
    | ($deps[] | select(.name == "earthsci_ast") | .pkg) as $ast
    | [$deps[] | select(.name == "earthsci_integrator" or .name == "earthsci_integrator_planner")] as $integrator
    | if ($integrator | length) == 0 then
        "Browser API uses \($ast)."
      elif ($integrator | length) == 2 and
        all($integrator[]; [$nodes[.pkg].deps[] | select(.name == "earthsci_ast") | .pkg] == [$ast])
      then
        "Browser API, planner and runner use \($ast)."
      else
        error("Browser planner and runner must both use \($ast).")
      end'
