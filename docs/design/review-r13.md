# Security review round 13: where the memory really goes (2026-10-31)

Nine High findings, every one confirmed as an OOM kill under `MemoryMax=700M`, no token or a free anonymous token. No cross-tenant read or write. The r8-r12 replay found no regressions (server up through 8 kill -9 cycles under the cap).

The round-12 byte budget charges on-disk bytes for the scan, but the memory goes elsewhere: column inflation inside the scan before the guard, JSON response trees built after the permit is dropped, and paths outside any permit (listings, the hosted MCP client side, per-run writer state). So the fixes are structural, in three rules:

1. **Bound at ingest what readers multiply**: dimension count, sample `meta`, event text.
2. **No `serde_json::Value` trees for responses or caches**: serialize columns straight to bytes; cache entries as bytes.
3. **Charge estimated memory, and hold the permit until the response bytes exist.**

Plus: writers in a bounded LRU, MCP tools that fetch only the keys they need, and densify-after-check in history.

## Findings and planned fixes

| finding | fix |
|---|---|
| R13-01 High, no token: history resizes every new column to the current step before the guard (1.2 MB run, 981 MB, OOM in 0.33 s) | check `(live + new keys) x steps` before any resize; sparse `(slot, value)` until the bound holds |
| R13-02 High, anon: tensors with a million unit dimensions (`shape_len` 1) become million-entry `Value`s in the index; 25 POSTs OOM via the live loop with no reader | cap `shape.len()` at 8 in `array_line`; drop stored records over it on read |
| R13-03 High, no token: listings collect entries as `Value` with no budget; the cache counts serialized bytes but holds trees (10 MB project, 1.18 GB) | cache and return entries as serialized bytes; cap one listing's total bytes |
| R13-04 High, anon, persistent: every run's writer (summary map, key set) stays resident; 2,200 runs idle at 740 MB and OOM on startup (crash loop) | bounded LRU of open writers; summary and key set loaded on first write |
| R13-05 High, no token: the budget charge clamps at total/4; 3.2M distinct steps cost about 200 MB per read | charge estimated memory without the clamp; lower the distinct-step cap |
| R13-06 High, no token: JSON columns are built after `serve()` drops the permit, copied again by `json!` (3 reads, 992 MB) | serialize columns directly (no `Value`), permit held until the body exists; same for the W&B door and SSH tail |
| R13-07 High, anon: hosted MCP `read_metric` loads keyless history and parses it in the same process (482 MB each, 2 = OOM) | tools fetch `?keys=` through a `Store::series`; `make_board` one run at a time |
| R13-08 High, no token: sample `meta` of 1M zeros parsed into `Value` (2.17 GB) | keep sample lines as raw JSON; cap `meta` at 64 KiB and depth at ingest |
| R13-09 High, no token: event text unbounded; the 200-event window held whole (545 MB) | cap event text at 64 KiB at ingest; cap the window's bytes |
| R13-10 Low: `samples_extent` re-reads the whole samples file on each large append | count by streaming, or keep the offset |
| replay note: 32 parallel tokenless 2 MiB `/mcp` bodies about 0.5 GB; a 4 MB table PUT about +185 MB | cap `/mcp` bodies (256 KiB) and table parse size |

Status: fixes in progress (after client-side slices 4-5 land; same files).

## Direction

The client-side reader (`obs-client-side.md`) removes the dashboard from all of these paths; the fixes above are what the SDK, API, MCP and SSH paths need regardless.
