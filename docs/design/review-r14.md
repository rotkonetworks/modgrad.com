# Security review round 14: the client-side surface; bypassing round 13 (2026-10-31)

First review of the client-side reader (slices 1-5). Four High, confirmed: three kill the shared server under `MemoryMax=700M` (no token or a free anonymous token), one blows a viewer's 512 MiB browser budget from a hostile public run. No cross-tenant read or write; range parsing, signed raw URLs (epoch, purpose, run, stream), auth-before-304/416, manifest listing filters and the isolation headers held. r8, r9, r10 and r13 replays: no regressions.

## Findings and planned fixes

| finding | fix |
|---|---|
| R14-01 High, no token: each manifests page is up to 5.2 MB of `Value`s and pages build in parallel without a bound (48 parallel: OOM) | splice `.keys.json` as raw bytes (no `Value`); a read-budget permit per page held until the body is sent |
| R14-02 High, anon: the writer LRU (128) bounds count, not bytes: 130 runs of 4,096 long keys + 64 KiB summaries held 692 MB, OOM with 8 listings | bound open writers by estimated bytes; keep key hashes and a count, merge summaries on disk |
| R14-03 High, anon: MCP `RemoteStore::entry` resolves a run via `/api/index?filter=` (substring) and parses an 8 MiB listing as `Value`, about 3 times per call (OOM with 8 calls); falls back to `stride = 1` | exact-id lookup (the run's manifest), typed parse; refuse instead of `stride = 1` |
| R14-04 Medium/High for viewers: the wasm store fills every wanted column per row before the budget check (1,028 MB against 512 MiB; a real UI path to 3.4 GB, then a poisoned store and a fall back to one server read per series) | budget checked inside `ingest` before growing (projected steps x wanted columns); cap wanted keys per run; a failed store must not fall back to per-series server reads |
| R14-05 Medium: descending steps make the browser store O(n^2) (400k rows: 19 s) | sort and dedupe each page by step, merge-join (O(n log n)) |
| R14-06 Low-Medium: arrays keep ingesting after a run is marked over budget | stop all streams on truncation; include array state in the budget |
| R14-07 Low: ending a session does not bump the epoch: raw URLs minted by a stolen session live up to 1 h | bump the account's projects' epoch on session end |
| R14-08 Low: `repair_tail` uses `std::os::unix` unconditionally; the wasm ingest build fails from a clean tree | `#[cfg(unix)]` or a portable fallback |
| R14-09 Info: writer `*.tmp` left after kill -9; `ensure_loaded` ignores a `write_keys` error (rescans on every reopen) | sweep writer temp files at startup; remember the scanned state in memory |

Status: fixes in progress.
