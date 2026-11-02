# Security review round 11: bypassing round 10, caches, deploy config (2026-10-31)

Several High (availability), three of them bypasses of round-10 fixes; the "full-run reads" residual turned out superlinear. No cross-tenant read or write, no access leak through the caches, nothing reachable from a fork in CI. Fixed in adefd39; replayed against the release build: nested MCP batch refused, a cold index read of a 4090-key run peaks +9 MB (was +268 MB), 16 parallel after invalidation peak 105 MB (was 3.2 GB), the key cap holds across re-create and restart and counts array keys; W&B conformance 25/25 in all three modes; the nginx config passes `nginx -t`.

## Status

| finding | status |
|---|---|
| R11-01 High, no token: nested batches (`[[[…]×9]×64]×64`) passed the per-level cap: 36,864 answers from one 1.96 MB POST | fixed: a batch element that is itself a batch is refused (JSON-RPC has no nested batches) |
| R11-02 High, no token: the index built every plot file and kept only the entry (cold read of a 4090-key run 268 MB; 16 parallel 3.2 GB); no single-flight | fixed (shared root): `export::build_entry` builds the entry alone in one pass; one build per run directory at a time; cache bounded at 64 MB |
| R11-03 High: array keys did not count toward the key cap (40 runs x 10k array keys held 1.3-2.2 GB) | fixed: the cap counts metric and array keys together; entries are byte-bounded |
| R11-04 High, cross-tenant: arrays scanned per key (records x keys) inside the live loop; a config write froze another project's stream 13.9 s | fixed: arrays grouped by key in one pass; config-triggered rebuilds wait for the throttle; the live loop waits at most 2 s for an entry (then `resync` and retry) |
| R11-05 High: the key count came from the summary, which a re-create or restart reset (12,000 keys confirmed) | fixed: the key set is persisted in `.keys.json` (written when it grows; legacy runs are scanned once), and creating a run that is already open resumes it |
| R11-06 Medium, no token: the history merge did rows x keys work before the cell cap (3.3 s CPU, then 413) | fixed: refused first from a distinct-row bound; the merge reads each record's own values against a set; `known` is a set |
| R11-07 Medium-High: `make_board` loads every run keyless; one client held all 8 MCP slots for minutes | fixed: two MCP requests in flight per client, 60 s per request (slot wait included); keyless loads are bounded by the read caps |
| R11-08 Medium: the app container had no memory, pid or capability limits | fixed: `--memory 700m --memory-swap 700m --pids-limit 512 --cap-drop ALL --security-opt no-new-privileges` (read-only root not yet: untested) |
| R11-09 Low: 1 h timeouts and 65 MB bodies on every `/app/` path, no connection limit | fixed: 60 s outside the live streams (a nested location keeps 1 h for them), `limit_conn` 64 per client |
| R11-10 Medium (suspected): fresh runs with heavy entries built inline in the live loop | fixed by R11-04's timeout and the one-pass builder |
| R11-11 Low (suspected): an MCP read that times out keeps running in `spawn_blocking` | carried: bounded by the read caps; cancellable reads are future work |

## Checked and sound (from the report)

Caches hold nothing viewer-specific and every read path checks access before using them; a project turning private stops streaming. The manifest cache is keyed by path, size and mtime. The W&B door, MCP writes and summary/finish merges go through the counted ingest path. CI: push to master and `workflow_dispatch` only, actions pinned, secrets by name. Container runs as uid 10001; SSH door on loopback; HTTP/3 off.

## Residuals carried

As r10, plus: R11-11; read-only container root (needs a test deploy); the JMAP password lives in the app container's environment.
