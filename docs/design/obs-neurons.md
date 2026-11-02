# obs: neurons over training

Status: design, 2026-11-01. Branch obs-merge. Implements D8 of modgrad's
`docs/design/grown-not-designed.md`; builds on `obs-client-side.md`.

## 1. Why

Trackers log scalars (loss, grad norms). Interpretability tools study a
finished model. Nobody shows a network's own units as they form during
training, which is the evidence the "grown, not designed" view needs and the
view practitioners lack when a run goes wrong.

So obs records, at each checkpoint, a compact sketch of every unit (what drives
it up and down, how it is distributed, who reads it) and the browser lets you
follow one unit through training.

Two audiences, one artifact:

* **Health** (everyone): sink coordinates, dead and saturated units, collapse of
  the units' diversity, as live charts with alarms. This is why a practitioner
  turns it on.
* **Neurons** (researchers): pick a unit, see its top +/- exemplars at each
  checkpoint, its raw distribution, its readers, and how its top set changes.

## 2. What we learned before designing it

From modgrad's first export (`modgrad_ctm::inspect`, schema 1) and T-growth:

* The collector costs ~2% of a forward pass and O(units x (K + bins)) memory,
  independent of dataset size. Scale is a storage question, not a compute one.
* Top sets turn over fast: ~40 of 64 exemplars change per 500 steps, and the rate
  barely slows. The view must show **turnover** honestly, not assume each unit
  grows a stable family. Growth is a hypothesis the view lets you test, not a
  picture it draws.
* Exemplars mean nothing without the input they came from (T-growth could only
  use move geometry because the export had no boards). The probe corpus is part
  of the artifact.
* One sink coordinate carried 35-60% of the state at every checkpoint. Any
  "top units" ranking that ignores it is a picture of the sink.

## 3. Invariants

1. **Fixed probe set.** Sketches at different checkpoints are computed on the
   same probe inputs, uploaded once per run and content-addressed. Exemplars
   from training batches are not comparable across time and are not stored.
2. **Pointers, not copies.** An exemplar is `(probe index, position, value,
   tick)`. The probe input itself lives in the probe blob; the server never
   joins the two.
3. **Unit identity is the index.** Within a run, unit `(layer, i)` is the same
   unit at every checkpoint. No matching or alignment step exists.
4. **Server stores bytes.** Sketches and probes are opaque to the server
   (same rule as `obs-client-side.md` §2): it checks size and framing, never
   content. Analysis (diffs, turnover, search) runs in the wasm worker. E2E
   projects work unchanged.
5. **Bounded.** Per checkpoint and per run size caps, charged to the project's
   quota; the SDK samples units when a model exceeds them, and the manifest says
   which units were sampled.
6. **Task-neutral.** The format knows units, inputs, positions and values.
   Domain meaning (a board, a token, a maze cell) comes from a probe *renderer*
   chosen by the probe's declared kind (`text`, `image`, `fen`, `grid`, `raw`).

## 4. Format (schema 2, binary, columnar)

A checkpoint sketch is one blob: a fixed header, a layer table, a sink table,
then each layer's columns. The tables come first so one small Range request
gives every column's offset.

### 4.1 Byte layout

All integers and floats little-endian. `f16` is IEEE 754 binary16 (stored as
its 16 bits). Every *section* below (each table entry, each column) is padded
with zero bytes to a multiple of 4, so in a 4-aligned buffer every u32/f32
column is 4-aligned (zero-copy typed arrays in the browser). Readers reject
non-zero padding, non-zero reserved fields, unknown flag bits and trailing
bytes, so one content has exactly one encoding.

```
header, 88 bytes
  off size
   0   4  magic        "OBSN"
   4   4  schema       u32 = 2
   8   8  step         u64   training step of the checkpoint
  16   8  n_inputs     u64   probe items the sketch was computed on
  24   4  flags        u32   bit0 sampled, bit1 has_readers, bit2 has_regimes;
                             other bits must be 0
  28   4  n_layers     u32
  32   4  k            u32   exemplar slots per pole per unit
  36   4  bins         u32   histogram bins; 0 = no histogram column (tier 1)
  40   4  r            u32   reader slots per unit; 0 iff !has_readers
  44   4  index_bits   u32   1..=32: an exemplar idx is
                               probe_index | position << index_bits
                             position is a caller-defined sub-coordinate of the
                             probe item (token position of a sequence; the CTM
                             writes its 1-based readout tick); 0 bits left when
                             index_bits = 32
  48   4  n_sinks      u32
  52   4  reserved     u32 = 0
  56  32  probe_hash   32 bytes, content address of the probe blob;
                             all zero = no probe blob (exemplars point at the
                             caller's own input order)

layer table, n_layers entries
  name_len u32 (1..=64), n_units u32, total_units u32 (>= n_units;
  == n_units unless sampled), name UTF-8 (padded to 4)

sink table, n_sinks entries  (per recorded state, §2 "sink coordinate")
  name_len u32 (1..=64), coord u32, width u32, share f32, name UTF-8 (padded)

columns, per layer in table order (n = n_units), each padded to 4:
  unit_idx  u32[n]          iff sampled: unit index in 0..total_units, ascending
  pos_idx   u32[n*k]        exemplar pointers, best first; 0xFFFFFFFF = empty
  pos_val   f16[n*k]        (empty slots: 0); values beyond +-65504 saturate
  neg_idx   u32[n*k]
  neg_val   f16[n*k]
  hist_lo   f32[n]          observed range
  hist_hi   f32[n]
  hist      u32[n*bins]     counts (saturate at u32::MAX)
  stats     f32[n*4]        mean, mean square, sink share, dead fraction
  r_partner u32[n*r]        iff has_readers; 0xFFFFFFFF = empty slot
  r_weight  f16[n*r]        iff has_readers
  regimes   u32[n*4]        iff has_regimes: [g+v+, g+v-, g-v+, g-v-]
```

Unit `(layer, i)` row `i` of every column; with `sampled` the unit's index is
`unit_idx[i]`. Per-unit definitions (sink share, dead fraction, regimes,
histogram bins) are those of modgrad's `modgrad_ctm::inspect` (schema 1):
dead fraction of a unit is the share of probe items where `|x| < eps`
(`eps` = 1e-6 by default). Schema 1 fields not in schema 2 (labels, context,
reader pair ids, cost) stay in the JSONL.

Reader caps (on top of the 256 MiB blob cap of §5): `n_layers <= 4096`,
`n_sinks <= 4096`, names 1..=64 bytes, `k <= 1024`, `bins <= 4096`,
`r <= 1024`. Every column length is computed with checked arithmetic from the
header and tables and the sum must equal the blob length *before* anything is
allocated, so a short or lying blob costs nothing.

Test vector: `testdata/obsn-v2.bin` (600 bytes, sha256
`bdebca833c134897b4a6538f66444c95de95990bb4e7d64a4a41f2e5184a0bd2`) is committed
byte-identical in modgrad (`crates/modgrad-ctm/testdata/`, the writer must
reproduce it) and here (`crates/modgrad-obs-format/testdata/`, the reader must
decode it to the values both test suites spell out): 2 layers, sampled,
readers, regimes, empty slots, positions in the high bits, two sinks.

### 4.2 Size

Per unit: `2k*(4+2) + 8 + 4*bins + 16` bytes, `+ 6r` with readers, `+ 16`
with regimes, `+ 4` sampled. At K=16, bins=32, R=4 with regimes: **384 B**
(measured from the writer; the test pins it). GPT-2 124M (36,864 MLP units)
~14 MB per checkpoint; 7B (460k) ~177 MB, so large models sample. Tier 1 of
§4a (K=64, `bins = 0`, no readers or regimes) is 792 B per unit, tier 2 (K=64
plus bins 32, R=4, regimes) 960 B. JSONL schema 1 stays the debugging format;
`modgrad-obs-format` reads schema 2 (`neurons` module).

### 4.3 Tier 0 metrics

Per recorded state `<state>` (modgrad: `modgrad_ctm::health`), logged as
ordinary metrics named `neurons/<state>/<metric>`:

* `sink_share`, `sink_coord`: share of total squared value in the largest
  coordinate, and which.
* `dead_frac`: share of coordinates with `|x| < eps` (1e-6, absolute) on at
  least 99% of inputs. `sat_frac`: the same for `|x| >= s`, only for bounded
  states that declare `s` (the CTM's GLU gate pre-activation, `s = 4`).
* `erank`, `erank_frac`: participation ratio `tr(C)^2 / ||C||_F^2` of the
  covariance (no eigendecomposition); exact up to width 1024 (a `w(w+1)/2`
  f64 accumulator), a 128-probe Hutchinson estimate of `||C||_F^2` beyond
  (O(probes x w) memory, relative error at most ~sqrt(2/probes)).
* `rms`; `std_p10/p50/p90`, `mean_p10/p50/p90`: nearest-rank quantiles over
  coordinates of the per-coordinate std and mean.

## 4a. Budget: sketches, not activations

Sized for paying customers who want the insight, not for the free tier. The
free tier gets health and a sampled view; it is not a design constraint.

Raw activations are out at any price: GPT-2 124M on a 1M-token probe is ~74
GB per checkpoint. Everything below is computed in the training process (~2%
of a probe forward) and only sketches leave it.

| tier | question | contents | cadence | 124M | 7B |
|---|---|---|---|---|---|
| 0 health | is the run healthy | per-layer sink share, dead/saturated fraction, effective rank, unit-stat quantiles; ordinary metrics | every log step | KB | KB |
| 1 keyframes | how units change | all units: 4 stats, top/bottom 64 as probe indices + f16 values | log-spaced (dense early) + every N steps + alarm-triggered | ~29 MB each | ~364 MB each |
| 2 full | what a unit is | tier 1 + histogram, readers, regimes | final, alarm keyframes, user-pinned steps | ~35 MB | ~442 MB |

(Tier 1 and 2 at 792 and 960 B per unit, §4.2.) A 124M run with 50 keyframes
is ~1.5 GB; a 7B run with 50 is ~18 GB. Defaults
are all units; sampling (a fixed random subset, the same at every keyframe,
recorded in the manifest) is a user choice, and the default on the free tier.

Levers, in order of use:

1. **Pointers, not content**: exemplars index the probe blob, uploaded once.
2. **Keyframe placement**: log-spaced plus alarm-triggered captures the
   moments that matter; even spacing wastes the quiet late phase.
3. **Retention**: dense recent, thinned old (first, final, alarms and pinned
   keyframes kept), per the plan's retention setting.
4. **Recompute instead of store**: a sketch is a deterministic function of
   (weights, probe); `modgrad inspect` on the user's own checkpoints fills in a
   step or a deeper tier later, so nothing is stored "just in case".

Billing is by stored bytes like other run data; the tier sizes above are shown
before a run starts (the SDK prints the projected size from the model and
cadence).

## 5. Server

* `POST /api/v1/runs/<run>/probe` once (≤ 256 MiB, kind + renderer hints),
  `POST /api/v1/runs/<run>/neurons/<step>` per checkpoint (≤ 256 MiB). Both
  through the existing upload gate (r15-r18 rules), quota and disk floor.
* Manifest gains `neurons: { steps: [...], probe: {hash, kind, len} }`.
* `GET .../raw/neurons/<step>` and `.../raw/probe` with Range, ETag and epoch,
  exactly as the other raw routes.
* Health scalars (sink share, dead fraction, effective rank) are also logged as
  ordinary metrics by the SDK, so alarms and charts need nothing new.

## 6. Client

* `NeuronStore` in the wasm worker beside `RunStore`: loads one layer's columns
  per checkpoint on demand (Range), within the per-tab budget.
* Views:
  - **Health**: per-layer sink share, dead fraction, effective rank over steps;
    alarm thresholds editable.
  - **Units**: a table per layer (sortable by sink share, turnover, mean),
    excluding sink coordinates by default with a toggle.
  - **Unit**: positive and negative exemplars per checkpoint as a strip
    (rendered by the probe kind), histogram over time, readers, regime counts,
    and turnover (members kept / new / dropped per step).
  - **Search**: "units whose top set contains probe item X" (an inverted index
    built client-side).

## 7. SDK

* Python: `run.inspect(model, probe, every=N)` with forward hooks on MLP
  activations (PyTorch first); readers from the next layer's weights; health
  scalars logged as metrics.
* Rust: `modgrad_ctm::sketch` is the schema 2 writer and reader;
  `Inspection::to_sketch` fills one from the collector (the CTM is the first
  producer), `modgrad_ctm::health` the tier-0 metrics.

## 8. Slices

1. Tier 0 health metrics, then schema 2 writer/reader in `modgrad-obs-format` and `modgrad_ctm::inspect`;
   round-trip and size tests; probe blob format.
   *Landed 2026-11-01*: tier 0 (`modgrad_ctm::health`, §4.3), the schema 2
   writer/reader in modgrad and the reader here, the shared test vector, the
   size test (§4.2). *Moved to slice 2*: the probe blob format and a real
   `probe_hash` (writers put zeros), a producer that samples units (format
   and readers support `sampled`; the vector exercises it), health scalars
   into a run's metrics stream (`episodes inspect` prints them). Note for
   slice 3: `index_bits` may differ between checkpoints of a run, so compare
   unpacked `(probe index, position)`, never raw `pos_idx` words.
2. Server routes (probe, neurons, raw, manifest), caps, quota; tests including
   the review replay scripts.
3. Wasm `NeuronStore` and the Unit + Units views (text and `fen` renderers).
4. Health view and metrics; alarms.
5. PyTorch hook in the Python client; a public nanoGPT-124M run as the demo.
6. Review round on the new surface.

## 9. Open

* Privacy: exemplars expose probe data. Default probe is user-chosen; public
  projects say so on upload.
* Attention heads and residual directions are not units in this format; heads
  can be added as a layer kind later.
