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

A checkpoint sketch is one blob:

```
header   magic "OBSN", schema=2, step, n_layers, per-layer n_units, K, bins,
         probe_hash (32 B), flags (sampled, has_readers, has_regimes)
per layer, columns:
  pos_idx   u32[n_units*K]   probe index (+ position in the high bits when
                             the probe item is a sequence; layout in header)
  pos_val   f16[n_units*K]
  neg_idx   u32[n_units*K]
  neg_val   f16[n_units*K]
  hist_lo   f32[n_units]     observed range
  hist_hi   f32[n_units]
  hist      u32[n_units*bins]
  stats     f32[n_units*4]   mean, mean square, sink share, dead fraction
  readers   (u32 partner, f16 weight)[n_units*R]           optional
  regimes   u32[n_units*4]                                 optional
layer sinks: (state name, coordinate, share) per recorded state
```

At K=16, bins=32, R=4: about 400 B per unit. GPT-2 124M (37k MLP units) ~15
MB per checkpoint; 7B (460k) ~180 MB, so large models sample. JSONL schema 1
stays the debugging format; `modgrad-obs-format` gets a reader for both.

## 4a. Budget: sketches, not activations

Sized for paying customers who want the insight, not for the free tier. The
free tier gets health and a sampled view; it is not a design constraint.

Raw activations are out at any price: GPT-2 124M on a 1M-token probe is ~74
GB per checkpoint. Everything below is computed in the training process (~2%
of a probe forward) and only sketches leave it.

| tier | question | contents | cadence | 124M | 7B |
|---|---|---|---|---|---|
| 0 health | is the run healthy | per-layer sink share, dead/saturated fraction, effective rank, unit-stat quantiles; ordinary metrics | every log step | KB | KB |
| 1 keyframes | how units change | all units: 4 stats, top/bottom 64 as probe indices + f16 values | log-spaced (dense early) + every N steps + alarm-triggered | ~37 MB each | ~460 MB each |
| 2 full | what a unit is | tier 1 + histogram, readers, regimes | final, alarm keyframes, user-pinned steps | ~45 MB | ~560 MB |

A 124M run with 50 keyframes is ~2 GB; a 7B run with 50 is ~25 GB. Defaults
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
* Rust: `modgrad_ctm::inspect` writes schema 2 (adds the binary writer; the CTM
  is the first producer).

## 8. Slices

1. Tier 0 health metrics, then schema 2 writer/reader in `modgrad-obs-format` and `modgrad_ctm::inspect`;
   round-trip and size tests; probe blob format.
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
