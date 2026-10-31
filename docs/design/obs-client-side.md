# obs: reading runs in the browser (thin server, wasm reader)

Status: design, 2026-10-31. Branch obs-merge. Follows reviews r8-r12.

## 1. Why

Every High finding of reviews 8-12 had one shape: a read path on the shared
server parses tenant data (JSON trees, per-key columns, index entries), so a
small write costs a large read, and one tenant's read is every tenant's
outage. Caps closed each instance; the class stays open as long as the
server parses on the dashboard's behalf.

End-to-end encrypted projects (`obs-e2e.md`) need the same move for another
reason: the server cannot parse ciphertext, so decoding and analysis happen in
the browser anyway.

So: **the server serves committed bytes; the browser parses them** (Rust
compiled to wasm, in a worker, with rayon when the page is cross-origin
isolated). The analysis kernels already run there (`modgrad-obs-analysis`).

## 2. Invariants

1. **No content parsing on the dashboard's read path.** The routes the
   dashboard uses for run data return stored bytes (or small server-written
   metadata), never a structure built from tenant JSONL. Server memory per
   request is O(1) in the run's size.
2. **Committed only.** A byte range is clipped to the committed length of
   its stream at the time of the request; a reader never sees a torn line
   (the writer's existing guarantee).
3. **Same access rule.** Every new route goes through the existing guard
   (`readable_run`), or a signed URL bound to (run, stream, epoch); a
   visibility change bumps the epoch, so cached responses and URLs die with
   it.
4. **One parser.** Native (server SDK reads, CLI, export) and wasm use the
   same streaming reader crate; there is no second JSONL dialect.
5. **Bounded on the client too.** The wasm reader works incrementally and in
   columns, with a per-tab memory budget; a pathological run slows its own
   viewer, it does not crash the tab without saying why.

## 3. Server

### 3.1 `GET /api/v1/runs/<run>/manifest`

Small, server-written facts only; no JSONL is read:

```json
{ "run": "p/r", "epoch": 7, "finished": false,
  "committed": { "metrics": 1048576, "arrays": 0, "events": 2048, "samples": 0 },
  "keys": { "metrics": ["loss", ...], "arrays": ["w0", ...] },
  "config": { ... }, "summary": { ... }, "start_unix": ..., "updated": ... }
```

`keys` come from `.keys.json` (bounded at 4096 by the r10/r11 cap);
`config` and `summary` are files the server already writes, each capped at
64 KiB at ingest. A listing (`/api/index`) becomes a page of manifests
(bounded page size), replacing index entries built from parsed runs.

### 3.2 `GET /api/v1/runs/<run>/raw/<stream>`

`stream ∈ {metrics, arrays, events, samples}`. Honours `Range: bytes=a-b`
(single range), clipped to `committed`; at most 8 MiB per response (the
client pages). `Content-Type: application/x-ndjson`, `X-Obs-Committed:
<len>`, `ETag: "<epoch>-<stream>-<committed>"`, `Cache-Control: private`
(public projects: `public, max-age=0, must-revalidate`). Bytes are streamed
from the file (no buffering beyond a fixed chunk); nginx gzips on the wire
(`application/x-ndjson` added to `gzip_types`).

### 3.3 Live

The SSE stream carries **offsets, not rows**: `{run, stream, committed}` (and
`finished`, config/summary changes as manifest deltas). The client fetches
the new range itself. Messages are a few hundred bytes, which also retires
the r9 ring-amplification class (`MAX_DELTA_BYTES`).

### 3.4 What stays parsed on the server

The SDK, the HTTP API for scripts, MCP and the SSH door still read through
the server: they keep today's endpoints, behind the r10-r12 caps and the
load budget. The dashboard stops using them.

## 4. Client

### 4.1 Crates

* `modgrad-obs-format` (new, `no_std + alloc`): line types (metric row,
  array record, event, sample), a streaming line splitter over byte chunks
  (carries a partial line between chunks), selective typed parsing (wanted
  keys only; arrays: metadata or data), base64/f32 decode. Used by
  `modgrad-obs` (native reader, writer tests) and the wasm build.
* `modgrad-obs-analysis` (exists): EMA, downsampling, PCA, query stages.
* The wasm module (`obs/web` pkg): a `RunStore` per run that ingests byte
  ranges and exposes columns.

### 4.2 `RunStore`

* Columnar: `steps: Vec<u64>`, one `Vec<f32>` per *requested* key (NaN for
  gaps), keys interned; arrays as metadata until a key is opened.
* Incremental: `ingest(stream, offset, bytes)`; offsets must be contiguous
  (else refetch); the live client feeds new ranges.
* Lazy: a chart asks for keys; only those columns are materialised (the
  parser still scans lines, but allocates only wanted values).
* Budgeted: a per-tab budget (default 512 MiB across runs); runs are
  evicted least-recently-viewed. The budget is passed into each store
  (`set_budget`: what the other runs leave) and checked inside `ingest` before
  anything grows, in stretches of at most 16k lines (projected rows x wanted
  columns; for arrays the records' metadata and data). A run that does not fit
  is cut at the last line that does: the store is `truncated`, **all three
  streams stop**, the user sees a notice, and the charts show what was read
  (review r14). At most 256 metric keys are wanted per run; the rest are
  refused, not drawn, and the dashboard does not read them from the server one
  by one instead: the server fallback is at most 4 series per run, and none
  for a refusal. Rows of a stretch are sorted by step and merged in one pass
  (later line wins), so a descending history is O(n log n).

### 4.3 Threads

A dedicated worker runs the wasm module. With cross-origin isolation (COOP
`same-origin`, COEP `require-corp`) it starts a wasm-bindgen-rayon pool and
parses ranges in parallel (lines split on chunk boundaries); without it, the
same code runs single-threaded. The dashboard loads no cross-origin
resources today; isolation is set on `/app/` and verified by a test that
fails on any cross-origin subresource.

## 5. E2E (later)

E2E projects upload sealed chunks (`obs-e2e.md` §3). The raw routes serve
those records unchanged; the worker decrypts and feeds the same
`RunStore`. Nothing else changes, which is why the reader is chunk-oriented
from the start.

## 6. Slices

1. **Format crate**: extract the line types and a streaming, selective parser
   from `modgrad-obs`; the native reader uses it; parity tests against the
   current reader on fixtures (torn tails, legacy rows, all array kinds).
2. **Server routes**: `manifest`, `raw/<stream>` (ranges, ETag, epoch, the
   guard, signed URLs), offsets-only SSE events (alongside the current ones
   until the client moves); tests for clipping, access, epoch invalidation,
   O(1) memory on a 200 MB run.
3. **Wasm `RunStore`** in a worker, single-threaded first; the dashboard's
   run views read through it (charts, events, arrays); the old endpoints stay
   for the SDK.
4. **Threads**: COOP/COEP on `/app/`, the rayon pool, the
   cross-origin-subresource test.
5. **Listing**: `/api/index` as manifest pages; the dashboard catalogue built
   client-side.
6. **Review round** on the new surface (range handling, ETag/epoch,
   isolation headers, client budgets), then remove the dashboard's use of
   the parsed endpoints.

Each slice lands behind the existing behaviour (the dashboard keeps working
between slices) and gets W&B conformance plus the review replay scripts
(`tmp/r8`..`r12`) as regression tests.
