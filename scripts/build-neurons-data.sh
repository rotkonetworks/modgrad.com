#!/usr/bin/env bash
# Build /demos/neurons from the SDK's T-growth2 seed-0 run: dump every held-out position's
# neuron values at each checkpoint (`episodes inspect --dump`, SDK branch tasks-episode), then
# curate and check the cards (scripts/build-neurons-data.py). CPU only.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SITE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
SDK_DIR="${MODGRAD_SDK_DIR:-/steam/rotko/modgrad}"
RUN="${RUN:-/steam/rotko/modgrad/benchmarks/t_growth2/seed0}"
DUMP="${DUMP:-$(mktemp -d)}"
export MODGRAD_BACKEND=cpu RAYON_NUM_THREADS=4
(cd "$SDK_DIR" && nice -n 19 cargo build --release -j4 -p modgrad-tasks --bin episodes)
BIN="${CARGO_TARGET_DIR:-$SDK_DIR/target}/release/episodes"
CK=$(ls "$RUN"/ckpt/step_*.ckpt | sort | paste -sd, -)
nice -n 19 "$BIN" inspect --ckpt "$CK" --eval-games 200 --top-k 64 --tick last \
  --out "$DUMP/neurons.jsonl" --positions "$DUMP/positions.jsonl" --dump "$DUMP/z" > /dev/null
cmp "$DUMP/positions.jsonl" "$RUN/positions.jsonl"   # same held-out positions, same order
python3 -I "$SCRIPT_DIR/build-neurons-data.py" "$RUN" "$DUMP" "$SITE_DIR/src/demos/neurons/data" "$(git -C "$SDK_DIR" rev-parse HEAD)"
