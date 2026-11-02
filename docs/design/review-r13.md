# Security review round 13: where the memory really goes (2026-10-31)

Nine High findings, every one confirmed as an OOM kill under `MemoryMax=700M`, no token or a free anonymous token. No cross-tenant read or write. The r8-r12 replay found no regressions (server up through 8 kill -9 cycles under the cap).

The round-12 byte budget charges on-disk bytes for the scan, but the memory goes elsewhere: column inflation inside the scan before the guard, JSON response trees built after the permit is dropped, and paths outside any permit (listings, the hosted MCP client side, per-run writer state). So the fixes are structural, in three rules:

1. **Bound at ingest what readers multiply**: dimension count, sample `meta`, event text.
2. **No `serde_json::Value` trees for responses or caches**: serialize columns straight to bytes; cache entries as bytes.
3. **Charge estimated memory, and hold the permit until the response bytes exist.**

Plus: writers in a bounded LRU, MCP tools that fetch only the keys they need, and densify-after-check in history.

## Findings and planned fixes

| finding | fix | status |
|---|---|---|
| R13-01 High, no token: history resizes every new column to the current step before the guard (1.2 MB run, 981 MB, OOM in 0.33 s) | check `(live + new keys) x steps` before any resize; sparse `(slot, value)` until the bound holds | **Fixed.** Keys are registered and `(steps x wanted keys)` checked before any column grows. Replay: 669 MB and killed -> 66 MB, 413. |
| R13-02 High, anon: tensors with a million unit dimensions (`shape_len` 1) become million-entry `Value`s in the index; 25 POSTs OOM via the live loop with no reader | cap `shape.len()` at 8 in `array_line`; drop stored records over it on read | **Fixed.** `shape.len()` <= 8 at `array_line`, `parse_item` and in the one parser (stored records over it are dropped). Replay: 25 POSTs accepted and killed (641 MB) -> 25 x 400, 170 MB. |
| R13-03 High, no token: listings collect entries as `Value` with no budget; the cache counts serialized bytes but holds trees (10 MB project, 1.18 GB) | cache and return entries as serialized bytes; cap one listing's total bytes | **Fixed.** Index entries cached and listed as serialised text, one listing <= 8 MiB. Replay: 675 MB killed -> 175 MB, 3 x 200. |
| R13-04 High, anon, persistent: every run's writer (summary map, key set) stays resident; 2,200 runs idle at 740 MB and OOM on startup (crash loop) | bounded LRU of open writers; summary and key set loaded on first write | **Fixed.** Bounded LRU (128) of open writers; startup opens none; summary and keys load on first write. Replay (2,200 runs, 2,048 keys each): did not start (killed) -> started, 15 MB. Test: `tests/many_runs.rs`. |
| R13-05 High, no token: the budget charge clamps at total/4; 3.2M distinct steps cost about 200 MB per read | charge estimated memory without the clamp; lower the distinct-step cap | **Fixed.** Charge grows with the scan (slots, dense cells, answer) and is refused when it cannot fit; distinct-step cap 2M with a 413 teaching `?from=&to=` and `?stride=`. Replay (3.2M steps, 4 parallel reads): 629 MB killed -> 490 MB alive (269 MB of it is the ingest of the 3.2M rows), reads 503. |
| R13-06 High, no token: JSON columns are built after `serve()` drops the permit, copied again by `json!` (3 reads, 992 MB) | serialize columns directly (no `Value`), permit held until the body exists; same for the W&B door and SSH tail | **Fixed.** Columns serialised straight to bytes (NaN as null); the permit rides on the block and on the response bytes; same for the W&B door (400k cells) and the SSH tail. Replay (4M cells, 3 reads): 556 MB killed -> 261 MB alive, 1 x 200 and 2 x 503. |
| R13-07 High, anon: hosted MCP `read_metric` loads keyless history and parses it in the same process (482 MB each, 2 = OOM) | tools fetch `?keys=` through a `Store::series`; `make_board` one run at a time | **Fixed.** `Store::metric_keys/load_keys/series`; tools take names first and then only the columns they need; remote reads are thinned to 200k values; `make_board` loads key names only. Replay (2 parallel `read_metric`): 694 MB killed -> 139 MB, 2 x 200. |
| R13-08 High, no token: sample `meta` of 1M zeros parsed into `Value` (2.17 GB) | keep sample lines as raw JSON; cap `meta` at 64 KiB and depth at ingest | **Fixed.** `meta` <= 64 KiB and 16 deep (400 at ingest; dropped on read); samples returned as the stored lines, not parsed; window 16 MiB. Replay: 671 MB killed -> 111 MB, 36 x 400. |
| R13-09 High, no token: event text unbounded; the 200-event window held whole (545 MB) | cap event text at 64 KiB at ingest; cap the window's bytes | **Fixed.** Event text cut at 64 KiB at the writer (with a marker); stored events over it are dropped on read, so the 200-event window is <= 12.8 MB. Replay: 701 MB killed -> 91 MB. |
| R13-10 Low: `samples_extent` re-reads the whole samples file on each large append | count by streaming, or keep the offset | **Fixed.** `samples_extent` streams in 64 KiB chunks; live sample deltas skip lines whose meta is over its limits. Not load-tested (Low). |
| replay note: 32 parallel tokenless 2 MiB `/mcp` bodies about 0.5 GB; a 4 MB table PUT about +185 MB | cap `/mcp` bodies (256 KiB) and table parse size | **Fixed.** `/mcp` bodies <= 256 KiB (32 x 2 MiB: 124 MB, 24 accepted -> 18 MB, all refused); table parse <= 512 KiB (a 3 MB table: 197 MB -> 21 MB; bigger tables are stored as files only). |

## Status (2026-10-31)

All nine fixed, plus the two replay notes and R13-10. Replay: each attack against a release build under `systemd-run --user --scope -p MemoryMax=700M -p MemorySwapMax=0`; peak is the server's VmHWM (before = the commit before the fixes, after = the fixed build; the "before" build was killed in 9 of 11 cases).

| scenario | before (peak, outcome) | after (peak, outcome) |
|---|---|---|
| R13-01 wide row after 35k narrow rows, keyless history | 669 MB, killed | 66 MB, 413 |
| R13-02 25 tensors of 900k unit dims | 641 MB, killed (25 x 200) | 170 MB, 25 x 400 |
| R13-05 3.2M distinct steps, 4 keyed reads | 629 MB, killed | 490 MB, alive (ingest alone 269 MB), 4 x 503 |
| R13-06 4M-cell keyed history, 3 reads | 556 MB, killed | 261 MB, alive, 1 x 200 + 2 x 503 |
| R13-08 36 samples with 900k-zero meta, 2 reads | 671 MB, killed | 111 MB, 36 x 400, reads 200 |
| R13-03 250 runs of 4,096 keys, 3 listings | 675 MB, killed | 175 MB, 3 x 200 |
| R13-09 210 events of 1.9 MB, 2 reads | 701 MB, killed | 91 MB, alive |
| `/mcp` 32 x 2 MiB tokenless | 124 MB, 24 x 200 | 18 MB, all refused |
| 3 MB table PUT x2 | 197 MB | 21 MB |
| R13-04 2,200 runs x 2,048 keys, start | did not start (killed) | 15 MB, serving |
| R13-07 hosted `read_metric` x2 on a 24 MB run | 694 MB, killed | 139 MB, 2 x 200 |

Regression: the r12 scenarios (47 MB history, events, index; 32 parallel keyed reads; keyless 413) give the same answers, with idle 12 MB (was 52 MB: no writers open); the r11 sequence (c1-c8, c12) ran to the end with the server up (peak 346 MB uncapped, mostly the c3/c4 ingest).

### Behaviour changes for API users

* `shape` over 8 dimensions: 400 (was accepted). Stored records over it are dropped by readers.
* Event text over 64 KiB is cut with a marker (no refusal); stored events over it are not shown.
* Sample `meta` (with the extra keys kept under it) over 64 KiB or 16 levels deep: 400. Stored samples over it are not listed.
* `/mcp` body over 256 KiB: refused (413, or the connection is closed before the body is read).
* Tables over 512 KiB (was 4 MiB) are stored as files only, not also as an event.
* History: more than 2M distinct steps in range is a 413 (`?from=&to=`, `?stride=`); a read that cannot be charged is 413 (never fits) or 503 (busy, retry); the dense bound (steps x wanted keys <= 8M) now applies before any column grows.
* `/api/index`: one listing is at most 8 MiB of entries; `truncated: true` when it stopped early (`total` is unchanged).
* Sample answers: `steps` and `keys` list at most 100k entries; the window is 16 MiB.
* W&B door: a history answer is at most 400k cells (was 2M).
* Hosted `/mcp` reads of a long run are thinned by stride to about 200k values.

### Not done

* The index entry is still built as a `Value` while it is counted (one run at a time, bounded by the key caps), then serialised once and dropped; a streaming serialiser would remove that.
* Response bytes ride the permit until sent, but the W&B door's GraphQL envelope is built from `Value`s after its rows (bounded by 400k cells).
* `/api/v1/manifests` still builds each manifest as a `Value` (a page stops at 4 MiB).
* The 3.2M-step case still peaks at 490 MB: about half is the ingest of the rows, which this round does not change.

## Direction

The client-side reader (`obs-client-side.md`) removes the dashboard from all of these paths; the fixes above are what the SDK, API, MCP and SSH paths need regardless.
