#!/usr/bin/env bash
# Build everything /demos/maze ships, from the SDK (branch tasks-episode, which includes the
# S2 maze work): the modgrad-wasm engine (wasm32, single-threaded) and the S2 weights +
# maze sets + measured walk-solve from `maze_demo_export`
# (crates/modgrad-wasm/examples/maze_demo_export.rs). Then scripts/measure-maze.ts runs the
# built wasm on the shipped mazes and checks it against the native run.
#
# Inputs (git-ignored in the SDK): runs/maze_spatial_s2/S2_spatial_11_s{0,1,2}.ckpt.json,
# the three S2 training seeds (copied from the maze-label-fraction worktree). All three are
# shipped; the page opens on seed 0 by a fixed rule (the first training seed).
# CPU only; THREADS mazes at a time, one thread each.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SITE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
SDK_DIR="${MODGRAD_SDK_DIR:-/steam/rotko/modgrad}"
CKPTS="$SDK_DIR/runs/maze_spatial_s2"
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

# 2. weights, mazes, native measurement, one run per seed (the mazes are the same)
(cd "$SDK_DIR" && CARGO_TARGET_DIR="$NATIVE_TARGET" nice -n 19 cargo build -j4 --release -p modgrad-wasm --example maze_demo_export)
mkdir -p "$OUT"
for s in 0 1 2; do
  nice -n 19 "$NATIVE_TARGET/release/examples/maze_demo_export" "$CKPTS/S2_spatial_11_s$s.ckpt.json" "$OUT" "$THREADS" "seed$s"
done

sha() { sha256sum "$1" | cut -d' ' -f1; }
cat > "$OUT/provenance.json" <<JSON
{
  "sdk_commit": "$(git -C "$SDK_DIR" rev-parse HEAD)",
  "sdk_dirty_files": $(git -C "$SDK_DIR" status --porcelain -- crates | wc -l),
  "exporter": "crates/modgrad-wasm/examples/maze_demo_export.rs",
  "engine": "crates/modgrad-wasm (wasm32-unknown-unknown, release, wasm-bindgen $(wasm-bindgen --version | cut -d' ' -f2))",
  "checkpoints": {
    "seed0": {"file": "S2_spatial_11_s0.ckpt.json", "sha256": "$(sha "$CKPTS/S2_spatial_11_s0.ckpt.json")"},
    "seed1": {"file": "S2_spatial_11_s1.ckpt.json", "sha256": "$(sha "$CKPTS/S2_spatial_11_s1.ckpt.json")"},
    "seed2": {"file": "S2_spatial_11_s2.ckpt.json", "sha256": "$(sha "$CKPTS/S2_spatial_11_s2.ckpt.json")"}
  },
  "choices": {
    "seeds": "all three S2 training seeds are shipped; the page opens on seed 0, the first training seed (a fixed rule, not chosen by results); the headline numbers are the 3-seed means",
    "mazes": "maze_spatial's own held-out eval sets 11s, 17a, 25a, 33a (regenerated with its seeds and exclusions); every maze in each set is measured; the page picks one at random",
    "ticks": "160, the largest budget of the S2 evaluation; the table shows 40, the registered 4 per side, and 160",
    "sets": "17a (any distance >= 4) rather than 17s (distance 4-16) so that 17x17 matches 25a/33a; the results page's 17x17 figure is 17s at 68 ticks"
  }
}
JSON
# wasm vs native, the three seeds in parallel (one thread each)
(cd "$SITE_DIR" && for s in 0 1 2; do npx tsx scripts/measure-maze.ts check $s & done; wait)
(cd "$SITE_DIR" && npx tsx scripts/measure-maze.ts merge)
ls -la "$OUT" "$ENGINE"
