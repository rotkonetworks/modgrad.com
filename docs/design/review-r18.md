# Security review round 18: the deployed build (2026-11-01)

First round against what runs at app.modgrad.com (00d635d: bkk07 CT 7470, MemoryMax=6G, 8 cores, the files in
`deploy/app/lxc/`). New reporting convention, kept from here on: every availability finding gets its
**amplification** (bytes allocated per byte sent, and concurrency per client and per /64), a **live verdict**
(locally under `MemoryMax=6G CPUQuota=800%`, which is what the deployment has) and a **reference verdict** under
the 700 MB cap used since round 11. Severity follows the live verdict.

## Verdict

**Converged for the live system: nothing above Low live.** No cross-tenant read or write; every r13-r17 probe set
reproduces its fixed outcome; the r17 changes (bounded embedded JSON, `/mcp` ordering, the disk floor on every
write path, real retention of unclaimed idle anonymous projects only, 401 for tokenless writes, email off, boards
served as stored, SocketBind and the egress drop) hold. The reviewer recommended shipping.

## Finding

| finding | status |
|---|---|
| R18-01 Medium (live: transient, survives; reference: kill): `file_stream` built every history line into one `Vec<Record>` after the bounded parse. A 31 KB gzip body of 1.29M identical tiny lines (15 MB inflated, under the 16 MiB cap) became 1.29M records: ~20,000x; live a ~2.8 GB transient plateau, at 700 MB a kill with N=1 | **fixed**: the body's files are read typed, keeping only `wandb-history.jsonl` and `wandb-summary.json` (others skipped, not copied), each at most 65,536 lines, enforced while deserialising (413 before a line past the cap is copied or a record built); history lines become records lazily and are sent to ingest in batches bounded by `TEXT_BATCH_ROWS` / `TEXT_BATCH_LEAVES`, in order |

Replay (release builds, `MemoryMax=700M`, no swap; probe in `tmp/r18me`):

| probe | before (00d635d) | after |
|---|---|---|
| 1.29M tiny lines, 31 KB gzip, N=1 | **killed** | 413, peak 32 MB |
| same, N=16 | (killed at N=1) | 413 x16, peak 86 MB |
| 65,536 lines (the cap), N=16 | n/a | 200 x16, peak 92 MB |
| 60,000 distinct lines, N=4 | 200, 26 MB | 200, 25 MB |

Regression: r13 replay (11 scenarios) all survive, peaks 14-130 MB (a few codes differ from r13-r17 because the
seeding bodies of a, d, e now hit the r16 row limits, so those attacks run against smaller runs). Tests: the five
crates pass, plus `history_lines_are_batched_and_capped`. W&B conformance 25/25 in all three modes.

## Behaviour change

A `file_stream` push with more than 65,536 lines in one file is refused with 413 ("send smaller pushes"); the SDK
pushes far fewer. Files other than the history and summary in a push are ignored (they were never read).
