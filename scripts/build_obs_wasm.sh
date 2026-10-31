#!/usr/bin/env bash
# Build modgrad-obs-analysis as a single-threaded wasm module for the
# dashboard (same recipe as modgrad.com's scripts/build-engine.sh: stable
# wasm32, empty RUSTFLAGS to drop target-cpu=native, wasm-bindgen --target
# web, optional wasm-opt). Output: $OUT_DIR/modgrad_obs_analysis{.js,.d.ts,_bg.wasm} (the
# .d.ts typings are what obs/web type-checks against).
# WASM_BINDGEN=<path> picks the CLI (its version must equal the wasm-bindgen crate in Cargo.lock).
set -euo pipefail
REPO="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${OUT_DIR:-$REPO/obs/pkg}"
export RUSTFLAGS=''
(cd "$REPO" && cargo rustc -q -p modgrad-obs-analysis --release --target wasm32-unknown-unknown --features wasm --crate-type cdylib -j "${JOBS:-3}")
WASM_IN="${CARGO_TARGET_DIR:-$REPO/target}/wasm32-unknown-unknown/release/modgrad_obs_analysis.wasm"
mkdir -p "$OUT_DIR"
"${WASM_BINDGEN:-wasm-bindgen}" --target web --out-dir "$OUT_DIR" --out-name modgrad_obs_analysis "$WASM_IN"
if command -v wasm-opt >/dev/null 2>&1; then wasm-opt -O3 "$OUT_DIR/modgrad_obs_analysis_bg.wasm" -o "$OUT_DIR/modgrad_obs_analysis_bg.wasm"; fi
# The RunStore (crates/modgrad-obs-store): the committed bytes of a run in, columns out,
# loaded only by the run worker (obs/web/src/logic/runWorker.ts). Its own module so the main
# thread never loads the parser; it links the analysis kernels as an rlib.
(cd "$REPO" && cargo rustc -q -p modgrad-obs-store --release --target wasm32-unknown-unknown --features wasm --crate-type cdylib -j "${JOBS:-3}")
WASM_IN="${CARGO_TARGET_DIR:-$REPO/target}/wasm32-unknown-unknown/release/modgrad_obs_store.wasm"
"${WASM_BINDGEN:-wasm-bindgen}" --target web --out-dir "$OUT_DIR" --out-name modgrad_obs_store "$WASM_IN"
if command -v wasm-opt >/dev/null 2>&1; then wasm-opt -O3 "$OUT_DIR/modgrad_obs_store_bg.wasm" -o "$OUT_DIR/modgrad_obs_store_bg.wasm"; fi
# The same module, multithreaded (modgrad_obs_store_mt): wasm-bindgen-rayon over shared memory,
# loaded instead of the one above only when the page is cross-origin isolated (COOP + COEP, set
# by modgrad-server; obs/web/src/logic/runWorker.ts picks by `crossOriginIsolated`). Same recipe
# as modgrad's scripts/build-engine-parallel.sh: nightly with rust-src, build-std, +atomics,
# a shared imported memory and the TLS exports wasm-bindgen-rayon needs. Its own target dir so
# the stable and nightly builds do not rebuild each other. MT=0 skips it (the single-threaded
# dashboard works without it).
if [ "${MT:-1}" != "0" ]; then
  MT_TARGET="${CARGO_TARGET_DIR:-$REPO/target}/wasm-mt"
  MT_FLAGS='-C target-feature=+atomics,+bulk-memory,+mutable-globals -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=4294967296 -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base'
  (cd "$REPO" && RUSTUP_TOOLCHAIN="${NIGHTLY_TOOLCHAIN:-nightly}" CARGO_TARGET_DIR="$MT_TARGET" RUSTFLAGS="$MT_FLAGS" \
    cargo rustc -q -p modgrad-obs-store --release --target wasm32-unknown-unknown --features parallel --crate-type cdylib -Z build-std=panic_abort,std -j "${JOBS:-3}")
  rm -rf "$OUT_DIR/snippets" "$OUT_DIR"/modgrad_obs_store_mt*
  "${WASM_BINDGEN:-wasm-bindgen}" --target web --out-dir "$OUT_DIR" --out-name modgrad_obs_store_mt "$MT_TARGET/wasm32-unknown-unknown/release/modgrad_obs_store.wasm"
  # under --target web the helper worker re-imports the package by the directory (`../../..`), which
  # is not a module; name the file
  HELPER="$(find "$OUT_DIR/snippets" -name workerHelpers.js | head -n1)"
  sed -i "s|await import('../../..')|await import('../../../modgrad_obs_store_mt.js')|" "$HELPER"
  grep -q modgrad_obs_store_mt.js "$HELPER" || { echo "error: could not point $HELPER at the module" >&2; exit 1; }
  if command -v wasm-opt >/dev/null 2>&1; then wasm-opt -O3 --enable-threads --enable-bulk-memory --enable-mutable-globals "$OUT_DIR/modgrad_obs_store_mt_bg.wasm" -o "$OUT_DIR/modgrad_obs_store_mt_bg.wasm"; fi
fi
# Drag-and-drop ingest (CSV/JSONL/text/TensorBoard/W&B parsers), loaded only
# by obs/drop-worker.js. A separate module: modgrad-obs (whose importers it
# reuses) depends on modgrad-obs-analysis, so the two cannot be one crate.
(cd "$REPO" && cargo rustc -q -p modgrad-obs-ingest --release --target wasm32-unknown-unknown --features wasm --crate-type cdylib -j "${JOBS:-3}")
WASM_IN="${CARGO_TARGET_DIR:-$REPO/target}/wasm32-unknown-unknown/release/modgrad_obs_ingest.wasm"
"${WASM_BINDGEN:-wasm-bindgen}" --target web --out-dir "$OUT_DIR" --out-name modgrad_obs_ingest "$WASM_IN"
if command -v wasm-opt >/dev/null 2>&1; then wasm-opt -O3 "$OUT_DIR/modgrad_obs_ingest_bg.wasm" -o "$OUT_DIR/modgrad_obs_ingest_bg.wasm"; fi
ls -la "$OUT_DIR"
