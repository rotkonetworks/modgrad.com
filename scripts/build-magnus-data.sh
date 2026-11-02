#!/usr/bin/env bash
# Build the Magnus-test (M3c chess-game recall) data the /demos/magnus page ships, from
# the SDK's `magnus_export` (crates/modgrad-tasks/src/bin/magnus_export.rs, branch
# tasks-episode), then measure the page's own recall code on it (scripts/measure-magnus.ts).
#
# Inputs (git-ignored in the SDK, see docs/design/carlsen-test.md §12):
#   $SDK_DATA/recall_store_10000_0.jsonl   the N = 10,000 store, seed 0
#   $SDK_DATA/m3c/encoder.bin              the M3c encoder, training seed 0
# CPU only.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SITE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
SDK_DIR="${MODGRAD_SDK_DIR:-/steam/rotko/modgrad}"
SDK_DATA="${SDK_DATA:-/steam/rotko/modgrad/data/lichess}"
OUT="$SITE_DIR/src/demos/magnus/data"
STORE="$SDK_DATA/recall_store_10000_0.jsonl"
ENC="$SDK_DATA/m3c/encoder.bin"

export MODGRAD_BACKEND=cpu RAYON_NUM_THREADS=4
(cd "$SDK_DIR" && nice -n 19 cargo build --release -j4 -p modgrad-tasks --bin magnus_export)
BIN="${CARGO_TARGET_DIR:-$SDK_DIR/target}/release/magnus_export"
mkdir -p "$OUT"
nice -n 19 "$BIN" --store "$STORE" --encoder "$ENC" --out "$OUT" --cues 2000 --seed 0 > /dev/null

COMMIT="$(git -C "$SDK_DIR" rev-parse HEAD)"
DIRTY="$(git -C "$SDK_DIR" status --porcelain -- crates/modgrad-tasks | wc -l)"
cat > "$OUT/provenance.json" <<JSON
{
  "sdk_commit": "$COMMIT",
  "sdk_dirty_files": $DIRTY,
  "exporter": "crates/modgrad-tasks/src/bin/magnus_export.rs",
  "args": "--store recall_store_10000_0.jsonl --encoder m3c/encoder.bin --cues 2000 --seed 0",
  "store_sha256": "$(sha256sum "$STORE" | cut -d' ' -f1)",
  "encoder_sha256": "$(sha256sum "$ENC" | cut -d' ' -f1)",
  "choices": {
    "encoder": "training seed 0, the first and the one section 12's verdict used; seed 1 (section 12.1) is not shipped",
    "store": "N = 10,000, seed 0: the smaller of the two pre-registered stores; the 100,000-game store does not fit in a page",
    "budget": "B = 32 bytes a game: one raw board vs four 64-bit codes, the setting this demo was asked to show; B = 128 is in section 12",
    "cues": "all 2,000 near and 2,000 far cues of section 12 at (N, B) = (10k, 32) are measured; the page shows one at random",
    "measure": "open recall of the game (top-5 vote names one game), not section 12's 8-way choice; defined in magnus_export before it was run"
  }
}
JSON
# parity.json is for the measuring script only; it is not imported by the page.
(cd "$SITE_DIR" && npx tsx scripts/measure-magnus.ts)
ls -la "$OUT"
