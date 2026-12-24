#!/usr/bin/env bash
# Exercise both build scripts with a tiny crate so rustc checks the merged flags.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{scripts,pkg/plugin/.cargo,typst/earthsci-spike,typst/packages/preview/test/1}
cp scripts/build-docs-wasm.sh "$work/scripts/"
# The tiny crate has no browser dependency graph to validate.
printf '#!/bin/sh\nexit 0\n' >"$work/scripts/check-browser-wasm-deps.sh"
chmod +x "$work/scripts/check-browser-wasm-deps.sh"
cp pkg/earthsci-typst-plugin/build.sh "$work/pkg/plugin/"
cp pkg/earthsci-typst-plugin/.cargo/config.toml "$work/pkg/plugin/.cargo/"
cd "$work"
unset WASM_SIMD RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_TARGET_DIR

cat >pkg/plugin/Cargo.toml <<'TOML'
[package]
name = "earthsci_typst_plugin"
version = "0.0.0"
edition = "2021"

[lib]
path = "lib.rs"
crate-type = ["cdylib"]
TOML

# Stand in for wasm-pack's packaging step, keeping the script's RUSTFLAGS.
wasm-pack() {
  cargo build --manifest-path pkg/plugin/Cargo.toml --target wasm32-unknown-unknown
  mkdir -p docs/static/wasm
  cp pkg/plugin/target/wasm32-unknown-unknown/debug/earthsci_typst_plugin.wasm \
    docs/static/wasm/earthsci_ast_bg.wasm
}
export -f wasm-pack

check_flags() {
  local backend=$1 simd=$2
  cat >pkg/plugin/lib.rs <<RS
#![allow(unexpected_cfgs)]
#[cfg(not(getrandom_backend = "$backend"))]
compile_error!("missing getrandom backend");
#[cfg(not(caller))]
compile_error!("lost caller flag");
const _: () = assert!(cfg!(target_feature = "simd128") == $simd);
RS
}

check_flags wasm_js true
RUSTFLAGS='--cfg caller' bash scripts/build-docs-wasm.sh
check_flags wasm_js false
WASM_SIMD=0 RUSTFLAGS='--cfg caller' bash scripts/build-docs-wasm.sh

# Cargo merges parent configuration with the plugin's target flags.
mkdir .cargo
echo '[target.wasm32-unknown-unknown]
rustflags = ["--cfg", "caller"]' >.cargo/config.toml
check_flags custom true
bash pkg/plugin/build.sh
check_flags custom false
WASM_SIMD=0 bash pkg/plugin/build.sh
# Environment flags replace both configuration files.
WASM_SIMD=0 RUSTFLAGS='--cfg caller' bash pkg/plugin/build.sh
