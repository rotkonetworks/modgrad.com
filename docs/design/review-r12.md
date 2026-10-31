# Security review round 12: bypassing round 11; the run reader (2026-10-31)

One High that was a design flaw, not a missing cap: every read loaded and parsed the whole run (12-20x its size on disk), and the round-11 700 MB container limit turned that into a crash with no token (one read of a legal 70 MB run, or 32 parallel reads of a 6 MB run). Fixed by making reads selective and streaming under a process-wide byte budget (a9ce3f1, 15a377a, db97224) plus four smaller fixes (7c293aa). Tests and W&B conformance (25/25, three modes) pass on db97224.

## Status

| finding | status |
|---|---|
| R12-01 High, no token: full-run load on every read path; OOM under 700 MB | fixed: `modgrad_obs::stream` reads line by line with typed visitors and loads only what a request needs (history: the asked keys; events: the newest 200; arrays: one key and the asked steps; index entry: one streaming pass in O(keys); summary/config: no JSONL); whole-file reads hold a share of a 256 MiB on-disk byte budget (20 s wait, then 503); keyless history over 32 MiB on disk is a 413 before any read. Measured peak: 47 MB run 610-909 -> 52 MB (the idle server already holds ~file size from startup tail repair); 32 concurrent reads of a 5.8 MB run 2389 -> 45 MB; under MemoryMax=700M the old binary was killed, the new one answered every request |
| R12-02 Medium-High: MCP slot and per-client count released on the response timeout while the work kept running | fixed: both move into the blocking task and drop when the work ends |
| R12-03 Low-Medium: the index cache cleared everything for an entry it then did not keep | fixed: evicts until the entry fits, only for an entry that is kept |
| R12-04 Low-Medium: a legacy run's scanned key set was never saved (every restart rescanned every run) | fixed: persisted after the scan |
| R12-05 Low: crash between rows and `.keys.json` undercounted | fixed: keys recorded before rows |
| R12-06 Low: the live `deferred` retry kept reloading a too-slow entry | mitigated by R12-01 (the entry build is one streaming pass) |
| Info: nginx 60 s raced the server's 60 s | fixed: nginx 75 s |

## Behaviour changes

Keyless history of a run over 32 MiB on disk answers 413 (the SDK, `ssh tail` and the W&B door's history tail use it; a "last N rows" read is the proper follow-up). A history read refuses more than 8M dense cells before stride.

## Residuals carried

As r11, plus: startup `repair_tail` reads each JSONL whole (sequential, not request-triggered); a read waiting for the budget parks a blocking thread up to 20 s; the 413 for keyless history ignores `?from=&to=`.

## Direction

`obs-client-side.md`: the dashboard reads committed byte ranges and parses in a wasm worker, so the server stops parsing on the dashboard's behalf; the caps above then guard only SDK, API and MCP reads.
