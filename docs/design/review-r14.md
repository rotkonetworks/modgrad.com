# Security review round 14: the client-side surface; bypassing round 13 (2026-10-31)

First review of the client-side reader (slices 1-5). Four High, confirmed: three kill the shared server under `MemoryMax=700M` (no token or a free anonymous token), one blows a viewer's 512 MiB browser budget from a hostile public run. No cross-tenant read or write; range parsing, signed raw URLs (epoch, purpose, run, stream), auth-before-304/416, manifest listing filters and the isolation headers held. r8, r9, r10 and r13 replays: no regressions.

## Findings, fixes and status

| finding | fix | status |
|---|---|---|
| R14-01 High, no token: each manifests page is up to 5.2 MB of `Value`s and pages build in parallel without a bound (48 parallel: OOM) | splice `.keys.json` as raw bytes (no `Value`); a read-budget permit per page held until the body is sent | **Fixed.** `raw::manifest_into` writes the manifest by hand and splices the key lists from the file's bytes (a validating token scanner, `m:` / `a:` tag cut off); a page charges 32 MiB of the read budget, one manifest 16 MiB, and the permit rides on the body (`Hold::bytes`). Also: glibc kept about 500 MB of freed page buffers resident across 48 threads, so the server now sets 4 malloc arenas and an mmap threshold of 1 MiB at startup. Replay: killed -> 121 MB, 48 x 200. |
| R14-02 High, anon: the writer LRU (128) bounds count, not bytes: 130 runs of 4,096 long keys + 64 KiB summaries held 692 MB, OOM with 8 listings | bound open writers by estimated bytes | **Fixed.** `Run::resident_bytes` (key set + summary map); the store closes least-recently-used writers until the estimate is under `OPEN_BYTES` (32 MiB) after every request (summary persisted on close). Replay: 657 MB then killed -> 130 MB, 189 MB with 8 listings. Test: `tests/many_keys.rs`. |
| R14-03 High, anon: MCP `RemoteStore::entry` resolves a run via `/api/index?filter=` and parses an 8 MiB listing as `Value`, about 3 times per call; falls back to `stride = 1` | exact-id lookup, typed parse; refuse instead of `stride = 1` | **Fixed.** `GET /api/index?id=<run>` answers with that run's entry alone (exact id, guarded like a history read); `RemoteStore` takes keys from `/api/v1/runs/<id>/manifest` and the entry from `?id=`, both parsed into small structs (the rest of the answer is skipped, never built). A run with no row count is an error; the keyless fallback is gone. Replay: killed in round 1 -> 279 MB, 24 x 200. |
| R14-04 Medium/High for viewers: the wasm store fills every wanted column per row before the budget check (1,028 MB against 512 MiB; 3.4 GB; then a poisoned store and one server read per series) | budget inside `ingest`; cap wanted keys; no per-series server fallback | **Fixed.** `RunStore::set_budget`; a range is taken in stretches of at most 16k lines, each checked (lines x row cost at the current column count) before any column grows, retried at a quarter of the lines, and the store is cut at the last line that fits. 256 wanted keys per run (`MAX_WANTED_KEYS`), the rest refused with a notice. The worker gives each store what the other runs leave, shows a notice when a store is cut, refuses a run whose store trapped. `stores/runs.ts` reads at most 4 series per run from the server when the worker fails, and none after a refusal; the Anomalies panel scans at most 64 series per run and says how many it left out. |
| R14-05 Medium: descending steps make the browser store O(n^2) (400k rows: 19 s) | sort and dedupe each page by step, merge-join | **Fixed.** A stretch of rows is sorted by step (stable), grouped (the later line wins, its `t` is the row's), and merged into the columns in one backwards pass (`open_gaps`). Native release, 400k descending rows: 18.6 s -> 0.10 s; in headless Chromium (threaded build) 0.22 s wall for the whole series read. Parity with the server history is pinned by `store_parity` (the existing test and a descending one with a time bound) and by the store's own chunking tests. |
| R14-06 Low-Medium: arrays keep ingesting after a run is marked over budget | stop all streams on truncation; array state counts | **Fixed.** Truncation stops metrics, arrays and events (`ingest` answers the current offset); array records are checked before they are kept (metadata per record, data for opened keys). |
| R14-07 Low: ending a session does not bump the epoch | bump the account's projects' epoch | **Fixed.** `end_session` and `end_session_id` bump the epoch of every project the account owns. Test: `ending_a_session_kills_the_raw_urls_it_minted` (revoke by id, and logout). |
| R14-08 Low: `repair_tail` uses `std::os::unix` unconditionally; the wasm ingest build fails from a clean tree | `#[cfg(unix)]` or a portable fallback | **Fixed.** `read_exact_at` is `pread` on unix and seek + read elsewhere. `scripts/build_obs_wasm.sh` (WASM_BINDGEN = the 0.2.126 CLI) builds all four modules including `modgrad-obs-ingest`, then `tsc --noEmit` and `npx vite build` in `obs/web` are clean. |
| R14-09 Info: writer `*.tmp` left after kill -9; `ensure_loaded` ignores a `write_keys` error | sweep writer temp files at startup; remember the scanned state in memory | **Fixed.** `sweep_writer_tmp` at `State::open` (`config.json.tmp`, `summary.json.tmp`, `.keys.json.tmp`); a scanned key set that cannot be written is kept in a process-wide map of at most 8 runs, so a reopen does not scan again. Tests: `many_keys.rs`, `an_unsaved_key_scan_is_remembered_...`. |

## Status (2026-10-31)

All nine fixed. Replay: each attack against a release build under `systemd-run --user --scope -p MemoryMax=700M -p MemorySwapMax=0`, with the reviewer's scripts (peak is the server's VmHWM; before = the build of the findings commit, after = the fixed build). A killed server has no readable peak: it passed the 700 MB cap.

| scenario | before (peak, outcome) | after (peak, outcome) |
|---|---|---|
| R14-01 12 runs x 4,096 max-length keys, 48 parallel manifests pages x 3 | killed (over 700 MB) | 121 MB, alive, 144 x 200 (514 MB without the malloc settings: freed buffers, not live ones) |
| R14-02 130 runs x 4,096 long keys + 64 KiB summaries, round-robin writes | 657 MB | 130 MB |
| R14-02 the same, then 8 parallel listings (`/api/index`, `/api/v1/manifests`) | killed | 189 MB, 16 x 200 |
| R14-03 hosted MCP `read_metric`, 61 sibling runs, 8 parallel x 3 rounds | killed in round 1 | 279 MB, 24 x 200 |
| R14-04 wide run (640 keys, 400k rows), 640 series asked at once, 512 MiB budget (reviewer: 1,028 MB) | 1,028 MB of columns | 158.7 MiB of columns (256 read, 384 refused with a notice) |
| R14-04 the same, 64 MiB budget | n/a | 64 MiB, cut at 64,492 rows, notice shown |
| R14-04 Anomalies panel on a run with 1,359 kl keys | 1,359 series asked, wasm trap, errors for 60 s | 64 series scanned, 1,295 named as not scanned, 0 per-series server reads |
| R14-04 Anomalies panel, wide run, 8 MiB budget | n/a | 8 MiB, notice in the error line, 0 per-series server reads |
| R14-05 400k descending rows (native release) | 18.63 s | 0.10 s |
| R14-05 400k descending rows, headless Chromium, threaded build | about 19 s (reviewer) | 0.22 s for the series read |

Regression: the r13 replay (`replay.py`, 11 scenarios) gives the same answers with lower peaks (a 66 -> 65 MB, d 360 MB with 4 x 503, e 208 MB with 1 x 200 + 2 x 503, g 124 MB, r04 17 MB, r07 110 MB); the r12 scenarios (47 MB history, events, index; 32 parallel keyed reads; keyless 413) give the same answers, idle 14 MB. W&B conformance 25/25 in `wandb-online`, `online` and `local`. `cargo test` of the five obs crates passes (also `--features threads` for the store), `tsc` and `vite build` are clean.

### Behaviour changes

* `GET /api/index?id=<run>`: that run's entry only (exact id); an unknown or unreadable id gives an empty list.
* The hosted/remote MCP store no longer reads a run's keyless history when its keys cannot be learned; it fails with a message. A run with no row count is refused the same way.
* Manifest answers are the same JSON (key order differs: `keys` follows `name`).
* The dashboard reads at most 256 series of one run; further ones are not drawn (a notice says so). The server's per-series endpoint is a fallback for 4 series per run, and never for a refusal. A run that does not fit the browser budget is cut at the last line that fits, with a notice, and all of its streams stop (events and arrays too).
* The Anomalies panel scans the first 64 matching series per run and says how many it left out.
* Ending a session (sign-out, or revoking it from another) kills every signed raw URL of the account's projects, not only that session's.
* The server limits glibc to 4 malloc arenas and an mmap threshold of 1 MiB (Linux/glibc only).
* Open writers: at most 128 and at most about 32 MiB of key sets and summaries; a closed writer is reopened on the run's next write (about 30 ms for a run with 4,096 long keys).

### Not fixed

* The byte estimate of an open writer counts the key set and the summary map, not the allocator's slack; the bound is a bound on the estimate (the replay shows 130 MB resident at 130 runs).
* The hosted MCP replay still peaks at 279 MB: eight concurrent calls each parse a manifest and an entry and read a keyed history; bounded, not minimal.
* The browser budget is soft by one stretch's worth of rows (at most the cost of 64 lines once truncation starts) plus the doubling growth of an opened array key's record list.
* The Census pass (a run counted without being opened) is bounded by its key set (4,096 keys), not by the browser budget.
* A browser "before" run of the wide and kl scenarios was not repeated (the old wasm was not rebuilt); the before numbers are the reviewer's.
