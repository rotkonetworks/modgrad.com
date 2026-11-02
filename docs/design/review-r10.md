# Security review round 10: systematic allocation and length sweep (2026-10-31)

Three High (availability; two need no credential), three Low, one Info. No cross-tenant read or write; no request-reachable panic under the auth lock. Fixed in 9ae7676; the reviewer's payloads replayed against the release build (peak RSS 54 MB, server up); W&B conformance 25/25 in all three modes.

## Status

| finding | status |
|---|---|
| R10-01 High, no token: a run with a new key per row made keyless history keys x rows (8k keys: a 214 KB write, 4.7 GB to read); a config write then stalled every tenant's live stream for 13 s | fixed: at most 4096 distinct metric keys per run (refused at ingest with a 400 that says what to do); history reads over 4M values are refused before columns are built (413 naming keys/range/stride); the index entry builds all series in one pass (was a scan per key) and the small table sums present values only |
| R10-02 High, no token (`--mcp`): a 2 MB batch of 36,000 `tools/list` made 188 MB of output, 8 parallel past 7 GB | fixed: batches at most 64 requests; `/mcp` runs eight at a time |
| R10-03 High: the W&B door's history specs bypassed the r8 key cap (550,000 copies of one key, 2.34 GB from a 5.8 KB body) | fixed: de-duplication and the 256-key cap moved into the read service, so every caller has them; the cell cap applies there too |
| R10-04 Low: an unknown metric key panicked a worker (`columns[0]`) | fixed: 404 |
| R10-05 Low: a tokenless 60 MiB PUT is buffered before the auth check | carried (not amplification; nginx buffers in front) |
| R10-06 Low: full keyless reads in MCP, SSH and the W&B resume path | fixed by R10-01's caps |
| R10-07 Info: each W&B history line is still parsed into a tree (bounded by the two big-body permits and worker count, ~1.2 GB ceiling on 32 cores) | carried, as stated |

Behaviour change worth knowing: a keyless history read of a large run (keys x rows over 4M, e.g. 400 keys x 10k steps) now answers 413 with how to narrow it; the dashboard and SDK read per key.

## Checked and sound (from the report)

Allocation sizes (`vec!`, `with_capacity`, `repeat`, `resize`) bounded; `as usize` casts and products checked; step/range/stride edges (`stride=0`, `from>to`, `u64::MAX`, NaN, negatives) clamp or refuse; JSON trees on request data bounded by body limits and worker count; only one request-reachable panic (R10-04); the auth RwLock's critical sections return errors, other maps recover from poisoning; ingest writer and live diff have no request-reachable panic; SSE 16 per /64; big-body parse permits.

## Residuals carried

As r9, plus: read `spawn_blocking` uncapped (full-run reads); bodies buffered before auth (R10-05); no global SSE cap; W&B history lines parsed as trees (R10-07); a W&B history request over the cell cap gets empty rows rather than an error.
