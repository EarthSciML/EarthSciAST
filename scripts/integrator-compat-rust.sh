#!/usr/bin/env bash
# Can the `esm` tool's `integrator` feature build against THIS checkout?
#
# Prints `integrator=true` or `integrator=false` (for $GITHUB_OUTPUT) and exits
# 0; exits 1 when the integrator is incompatible and that is a real failure.
#
# EarthSciIntegrator lives in its own repository and depends on the
# `earthsci-ast` library from crates.io. The workspace's [patch.crates-io]
# hands it this checkout's library instead, but only when its version
# requirement accepts this checkout's version. After a minor bump (0.20 ->
# 0.21) it does not, so cargo links a second, published `earthsci-ast` into
# the integrator and the CLI's calls across that boundary stop type-checking.
#
# That is a release-ordering cycle, not a bug: the integrator cannot move to
# 0.21 until 0.21 is published, and the release that publishes it is gated on
# these tests. So while this checkout's version is NOT yet on crates.io, the
# integrator feature is skipped with a warning. Once it is published, an
# integrator still pinned to the old library is a real failure: release an
# EarthSciIntegrator for the new version and raise the CLI's requirement.
set -euo pipefail

cd "$(dirname "$0")/../pkg/earthsci-ast-rs"

ours=$(grep -m1 '^version = ' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
# The `earthsci-ast` each integrator crate resolves to: a `path+file` id when
# the patch applied, a `registry+` id when cargo had to fetch another copy.
linked=$(cargo metadata --locked --format-version 1 --features earthsci-ast-cli/integrator |
  jq -r '.resolve.nodes[]
         | select(.id | test("#earthsci-integrator(-planner)?@"))
         | .deps[] | select(.name == "earthsci_ast") | .pkg')

if [ -n "$linked" ] && ! grep -qv '^path+file://' <<<"$linked"; then
  echo "integrator=true"
  exit 0
fi

published=$(curl -fsSL https://index.crates.io/ea/rt/earthsci-ast |
  jq -r 'select(.yanked | not) | .vers')
if grep -qxF "$ours" <<<"$published"; then
  echo "::error::earthsci-ast $ours is published, but EarthSciIntegrator still links:" >&2
  echo "$linked" >&2
  echo "Release an EarthSciIntegrator that accepts $ours and raise cli/Cargo.toml's requirement." >&2
  exit 1
fi

echo "::warning::earthsci-ast $ours is not on crates.io yet and EarthSciIntegrator does not accept it; skipping the esm tool's integrator feature until both are released." >&2
echo "integrator=false"
