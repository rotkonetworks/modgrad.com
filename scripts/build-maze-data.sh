#!/usr/bin/env bash
# Build everything /demos/maze ships, from the SDK (branch play-wasm: tasks-episode + the
# S2 maze work): the modgrad-wasm engine (wasm32, single-threaded) and the S2 weights +
# maze sets + measured walk-solve from `maze_demo_export`
# (crates/modgrad-wasm/examples/maze_demo_export.rs). Then scripts/measure-maze.ts runs the
# built wasm on the shipped mazes and checks it against the native run.
#
# Input (git-ignored in the SDK): runs/maze_spatial_s2/S2_spatial_11_s1.ckpt.json, the S2
# checkpoint of training seed 1 (copied from the maze-label-fraction worktree).
# CPU only; THREADS mazes at a time, one thread each.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SITE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
SDK_DIR="${MODGRAD_SDK_DIR:-/steam/rotko/modgrad-play}"
CKPT="${CKPT:-$SDK_DIR/runs/maze_spatial_s2/S2_spatial_11_s1.ckpt.json}"
OUT="$SITE_DIR/src/demos/maze/data"
ENGINE="$SITE_DIR/src/demos/maze/engine"
THREADS="${THREADS:-4}"
export MODGRAD_BACKEND=cpu RAYON_NUM_THREADS=1
NATIVE_TARGET="${CARGO_TARGET_DIR:-$SDK_DIR/target}"
WASM_TARGET="${WASM_TARGET_DIR:-$SDK_DIR/target-wasm}"

# 1. the engine: plain stable wasm32; empty RUSTFLAGS drops the workspace's target-cpu=native
(cd "$SDK_DIR" && RUSTFLAGS='' CARGO_TARGET_DIR="$WASM_TARGET" nice -n 19 cargo build -j4 -p modgrad-wasm --target wasm32-unknown-unknown --release)
mkdir -p "$ENGINE"
wasm-bindgen --target web --out-dir "$ENGINE" --out-name modgrad_wasm "$WASM_TARGET/wasm32-unknown-unknown/release/modgrad_wasm.wasm"
if command -v wasm-opt >/dev/null 2>&1; then wasm-opt -O3 "$ENGINE/modgrad_wasm_bg.wasm" -o "$ENGINE/modgrad_wasm_bg.wasm"; fi

# 2. weights, mazes, native measurement
(cd "$SDK_DIR" && CARGO_TARGET_DIR="$NATIVE_TARGET" nice -n 19 cargo build -j4 --release -p modgrad-wasm --example maze_demo_export)
mkdir -p "$OUT"
nice -n 19 "$NATIVE_TARGET/release/examples/maze_demo_export" "$CKPT" "$OUT" "$THREADS"

cat > "$OUT/provenance.json" <<JSON
{
  "sdk_commit": "$(git -C "$SDK_DIR" rev-parse HEAD)",
  "sdk_dirty_files": $(git -C "$SDK_DIR" status --porcelain -- crates | wc -l),
  "exporter": "crates/modgrad-wasm/examples/maze_demo_export.rs",
  "engine": "crates/modgrad-wasm (wasm32-unknown-unknown, release, wasm-bindgen $(wasm-bindgen --version | cut -d' ' -f2))",
  "checkpoint": "$(basename "$CKPT")",
  "checkpoint_sha256": "$(sha256sum "$CKPT" | cut -d' ' -f1)"
}
JSON
(cd "$SITE_DIR" && npx tsx scripts/measure-maze.ts)
ls -la "$OUT" "$ENGINE"
