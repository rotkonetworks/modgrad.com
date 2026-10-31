# Security review round 3B: storage, quotas, data plane, W&B door (2026-10-31)

## Status

| finding | status |
|---|---|
| 01 index rebuilt every run | fixed 0a83bf8 (pre-filter, caps, per-run cache) |
| 02 samples and media not counted | fixed 80e4c0c |
| 03 finish created runs | fixed 80e4c0c (404); 03b summary growth fixed dc1613c |
| 04 boards unmetered | fixed ad739be |
| 05 concurrent overshoot | fixed ad739be (reserve at check) |
| 06 keys-only accounts per project | fixed 80e4c0c (summed, 50 projects/account) |
| 07 metadata re-serialised per write | open: residual (row diffs on disk, but the document is rebuilt in memory per change) |
| 08 retention vs claim race | fixed ad739be |
| 09 retention gaps | boards fixed ad739be; never-written anonymous projects and SSH-key projects: open |
| 10 reads parse the whole run | open: residual (needs a per-run columnar cache) |
| 11 live stalls | mitigated (adaptive throttle, this commit) |
| 12 no per-client limits | fixed 790d9e6 (requests, streams) |
| 13 IPv6 per address | fixed ad739be (/64) |
| 14a revoked stream | fixed 790d9e6; 14b fixed 192222a; 14c fixed ad739be; 14d signed URLs: fixed (per-project epoch, bumped on revoke, claim, visibility, deletion, retention) |
| 15 walks on async workers | open: residual |

# 01 — Unauthenticated `GET /api/index` rebuilds the full export of every run on the server

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). FIXED at 0a83bf8 per its commit; re-checked on a 12:42 working-tree build: unauthenticated /api/index 0.65 ms with a 6.5 MB anonymous run present.

Severity: High (cross-tenant DoS; no credential needed; cost scales with everyone's data)

Where:
- crates/modgrad-obs-server/src/http.rs:308-328 (`index`): with no `?project=` and no project token, `filter` is None.
- crates/modgrad-obs-server/src/read.rs:104-116 (`ListRuns`): for every run in the snapshot (all tenants: anonymous, private, operator) it calls `read_run_limited` (whole metrics/arrays/events parsed into memory), `build_run` (crates/modgrad-obs/src/export.rs:189-222: builds the JSON for *every* metric key over all rows, the small-series block, and every array series, then throws the files away to keep one entry) and `count_samples` (reads the whole samples.jsonl).
- Only afterwards does `index` drop anonymous and unreadable runs (`keep`). So the visibility filter costs nothing to bypass: the work is done before it.
- `?filter=<substring>` is caller-supplied and only narrows by substring; `filter=/` selects everything too.
- No cache: every request repeats the whole walk on the blocking pool.

Abuse: one script loops `curl $OBS/api/index` (a few in parallel). Each request parses and re-serialises the entire store; a handful in flight pin all cores and multiply peak RSS. Anyone can grow the store cheaply first (findings 02/03/05).

Confirmed (scratch server, debug build): one anonymous project with a single 38 MB metrics.jsonl (150k rows x 20 keys). `GET /api/index?project=<other>` = 1.5 ms. `GET /api/index` (no auth, no project) had not returned after 7 min at 100% CPU (killed); RSS went from 26 MB to 1.15 GB (peak 1.21 GB) for that one request. Debug build exaggerates the time, not the memory pattern: 30x the file size held per in-flight request.

Same pattern elsewhere: `Live::entry` (live.rs:187-192) runs `ListRuns{filter: Some(run)}` on the single live task for every arrays append or config change (finding 11); the SSH `runs` verb (ssh.rs:594) does it for one project.

Minimal fix: keep a per-run index entry (summary, keys, last step, counts) maintained by the writer or cached by committed length, never derived from a full export; apply the project/visibility filter before loading anything; require `project` (or page) for `/api/index` on a public deploy.

# 02 — Sample bytes are never counted: anon quota exceeded ~200x in 20 s

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). FIXED at 80e4c0c: re-checked, 10 s of 1.8 MB sample posts -> 1 accepted, 691 refused (413), project 1.80 MB of 2 MiB.

Severity: High (storage quota bypass, any anonymous client)

Where:
- crates/modgrad-obs-server/src/auth.rs:928-930 — after a write, `quota.note()` adds `committed(after) - committed(before)`.
- crates/modgrad-obs-server/src/auth.rs:843-845 — `committed()` sums `RunCommit.committed`, which is `[metrics, arrays, events]` only (crates/modgrad-obs/src/lib.rs:516 `committed() -> [u64; 3]`).
- `samples.jsonl` (lib.rs:505) is outside that triple, so sample writes add 0 to the cached usage.
- auth.rs:905 — the pre-write check passes `extra = merged.unwrap_or(0)`, i.e. 0 for Rows/samples, so the request body size is never checked either.

Abuse: `POST /api/v1/projects` (no auth) -> token; then loop `POST /api/v1/runs/<r>/samples` with 2 MB bodies. Every write passes until the next directory walk (quota::TTL = 30 s), then the walk counts it. Each 30 s window lets one project take whatever the server ingests in 30 s. 10 anon projects per IP per hour (more over IPv6, see finding 13).

Confirmed (scratch server, `--quota-anon-mb 2`): 220 sample POSTs of ~1.8 MB in 20 s, all 200; project held 396,462,488 bytes on a 2 MiB limit.

Same gap, same cause:
- files.rs:284-286 — W&B media (`media/images/*.png`, `media/table/*.table.json`) turn into a Rows record sent to `st.ingest` directly, not through `Authed`: never checked and never noted. A tiny compressed PNG decodes to up to 262,144 elements (files.rs:42) written as a metrics/arrays line, so the stored bytes are far larger than the upload (only the PNG's bytes are noted, files.rs:281). Suspected scale, not measured.
- wandb_sweep.rs:459 — `heartbeat` appends to `<sweep>.handed.jsonl` with no check (bounded per sweep by MAX_RUNS 10,000 lines; sweeps per project unbounded).

Minimal fix: make the note count what the write actually added on disk: include `samples.jsonl` length in the committed snapshot (a 4th slot), or have State return bytes written per request; check `used + body_len` before the write (not `used + 0`); route media records through `Authed` (or check+note them in put_file).

# 03 — `finish` skips every quota check and auto-creates runs: run cap bypass, open-fd exhaustion

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). Run-creation part FIXED at 80e4c0c (re-checked: finish on new names -> 404). 03b below is still open.

Severity: High (cross-tenant DoS of the whole server, from any anonymous token)

Where:
- crates/modgrad-obs-server/src/auth.rs:903 — `if !matches!(req, IngestRequest::Finish { .. }) && ...` skips `quota.check`, including the `new_run` / `runs_per_project` test.
- auth.rs:921-923 — the `other` branch then auto-creates a run that does not exist (`CreateRun`) before the Finish, and `register_run` persists a new run (and run token) row.
- state.rs:164 / 115 — every run keeps a `modgrad_obs::Run` in `State.runs` for the life of the process; `Run` holds 3 open `File`s (metrics/arrays/events, lib.rs:133-139, 4 with samples). Startup reopens every run on disk (state.rs:105-116).

Abuse: with one anonymous project token, `POST /api/v1/runs/<new-name>/finish` in a loop. Each call creates a run (dir + config.json + summary.json + 3 jsonl files), 3 fds held forever, and two auth-DB rows. When the process hits RLIMIT_NOFILE, every tenant's accepts, run creations, uploads and reads fail; it survives restart (all runs are reopened at start, so the server may not even come up under the same limit). Also inflates finding 08 (auth DB persistence cost) and inodes.

Confirmed (scratch, `--quota-runs-per-project 5`): log to r1..r7 -> 200 x5 then 413 x2 (cap works for log); then 40 `finish` calls to new names -> all 200; 45 runs on disk in that project.

Note the cap alone does not bound fds either: runs_per_project x projects is unbounded (anon projects 10/IP/h, accounts unlimited projects, finding 06).

Minimal fix: a Finish for a run that does not exist must not create it (404), or go through the same new-run check; separately, do not keep idle runs' files open (open on append, LRU of handles) so fd use is bounded by activity, not by store size.

## 03b — the Finish exemption also lets an existing run's summary grow without bound (still open at 80e4c0c)

`finish_in_place` *merges* into the summary (crates/modgrad-obs/src/lib.rs:522-526 -> merge_summary) and rewrites the whole summary.json; Finish is exempt from `quota.check` (auth.rs:903) and only `check_merge` caps each call at 64 KiB. Repeated `POST .../finish` with fresh keys grows summary.json forever on a full project, and each call rewrites the whole file (write amplification), re-ships it on every live subscriber (live.rs:255-259) and into every index entry.

Confirmed on a binary built from 80e4c0c (+ working tree at 12:42), `--quota-anon-mb 1`: log -> 200; 40 finishes of ~50 KB fresh keys each -> all 200; summary.json = 2,060,717 bytes; a following log -> 413 (project over quota, Finish still accepted).

Fix: exempt Finish only up to a small fixed summary growth (or only when the summary does not grow), or replace instead of merge on finish when over quota.

# 04 — Boards are unmetered: no quota, no count cap, not deleted by retention

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). STILL OPEN at 80e4c0c: re-checked, 20 x 1 MiB boards accepted on a 2 MiB anonymous project.

Severity: Medium-High (storage quota bypass; data that outlives retention)

Where: crates/modgrad-obs-server/src/v1.rs:661-688 (`put_board`).
- No `quota.check` / `note`; body capped only by axum's default 2 MB.
- Any number of names per project (`<root>/boards/<project>/<name>.json`).
- quota.rs:110 counts `runs/<project>` and `.wandb-sweeps/<project>` only, never `boards/<project>`.
- retention.rs:339-347 deletes runs and sweeps, not `boards/<project>`. (delete_me in portal.rs:719-728 does delete boards, so the account path is fine; retention is not.)

Abuse: anonymous token -> `PUT /api/v1/boards/b<N>` with a 2 MB JSON object, N unbounded. Disk fills with no limit; nothing ever reclaims it, even after the project's retention.

Confirmed (scratch, `--quota-anon-mb 2`): 20 PUTs of 1 MiB boards -> all 200; boards/<anon project> = 20,971,860 bytes while the project's runs dir held 0 bytes.

Minimal fix: count `boards/<project>` in `project_bytes`, check+note the board size in put_board, cap boards per project (e.g. 200) and board size (e.g. 1 MiB), and remove `boards/<project>` in the retention sweep.

# 05 — The ingest quota check ignores the request's own size; concurrent writes all pass

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). STILL OPEN at 80e4c0c despite the own-size check: re-checked, 32 of 64 concurrent 0.8 MB log batches accepted, 21,651,108 bytes on a 2 MiB limit (the race is check-then-note, not the missing size).

Severity: Medium (quota overshoot bounded by concurrency x body size, per project, per 30 s)

Where:
- crates/modgrad-obs-server/src/auth.rs:903-906: `quota.check(&auth, &p, merged.unwrap_or(0), ...)` — for Log/LogArray/Event/Rows (the bulk of the data) `extra` is 0, so a write is admitted if usage *before* it is under the limit.
- The cached usage is raised only after the write commits (auth.rs:930), so N requests in flight all see the same pre-write value.
- http/v1 body caps: 2 MB (axum default) for `/api/v1/runs/*` POST, 32 MiB for W&B `file_stream` (wandb.rs:48, gzip allowed so 32 MiB decompressed from much less on the wire), 4 MiB GraphQL; ingest concurrency is 1024 (ingest.rs:319).
- Same race for `runs_per_project` (auth.rs:904: run count read before the create, no lock) and for accounts: `files::project_lock` is per project, but an account's limit is summed over its projects, so uploads to N projects of one account race each other.

Abuse: one anonymous token, 32-64 parallel log requests of ~1-2 MB each (or file_stream 32 MiB each); every one is accepted.

Confirmed (scratch, `--quota-anon-mb 2`): 64 POSTs of a 0.8 MB log batch through 32 threads -> 32 accepted, 32 refused after the notes landed; the project held 21,651,108 bytes on a 2 MiB limit (10x). With file_stream bodies the same race is 16x larger per request (suspected, not run).

Minimal fix: pass the decoded request size as `extra` and reserve it in the cache before the write (add on admit, correct after commit), under the same per-payer lock the upload path uses (keyed by payer, not project).

# 06 — Keys-only accounts get 200 MB *per project* and may create unlimited projects: unbounded storage from one free sign-in

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). FIXED at 80e4c0c: re-checked, 2nd-4th projects of a zafu account refused (413), /me usage summed.

Severity: High (storage quota bypass; regression introduced by caf9550)

Where:
- crates/modgrad-obs-server/src/quota.rs:94 — an owned project whose owner is `auto` or has no email credential pays as `Payer::Anonymous(project)`: the anonymous allowance for *that project alone*, not summed over the account.
- crates/modgrad-obs-server/src/portal.rs:745-754 + account.rs:497-511 — `POST /api/v1/me/projects` has no per-account project count and no rate limit.
- Sign-in with zafu (an Ed25519 key the client generates; portal.rs:534-560) or a passkey costs nothing; challenges are limited to 30 / 10 min per address only.
- Unlike `anon-…` projects, these are owned, so retention never touches them (retention.rs:316).

Abuse: generate an Ed25519 key, sign the challenge, `POST /api/v1/me/projects {"name": "p<N>"}` N times, mint a token for each, fill each to the anonymous limit. Storage = N x anon_bytes, forever. Before caf9550 such an account was capped at `account_bytes` total; now there is no account-level cap at all.

Confirmed (scratch, `--quota-account-mb 3 --quota-anon-mb 2`, real zafu sign-in via Python `cryptography`): 4 projects created, 2 log batches each accepted (all 200), 5,413,292 bytes held by one account; `/api/v1/me` itself reports `usage.bytes 5412600` against `limit_bytes 2097152`.

Minimal fix: for such accounts sum usage over all their projects against `anon_bytes` (Payer::Account with the smaller limit), and cap projects per account (and rate-limit creation per account/address).

# 07 — Every auth write re-serialises the whole metadata DB under the global lock; rows only grow

Severity: Medium (cross-tenant latency/DoS that worsens with store size; confirmed by code, cost not measured)

Where:
- crates/modgrad-obs-server/src/auth.rs:583-598 (`persist`): builds one `json!` of *all* sections (runs, projects, claims, ssh_keys, accounts, owned, sessions, ...), and meta.rs:90-123 then `to_string`s every row and compares it to a shadow copy. Called with `db.write()` held (e.g. register_run auth.rs:791-796, new_anon_project, ssh_project_token, every account op).
- `Auth::cred` (auth.rs:734-757), on every authenticated request, takes `db.read()` and once a minute per token `db.write()`; all of them wait behind a running persist.
- Nothing shrinks the tables: `Db::prune` (auth.rs:348-353) drops sessions and one-time secrets but never expired project tokens; anonymous projects that never wrote a file are invisible to retention (retention.rs:312 lists `runs/` only), so their token + claim rows stay forever; `ssh <server> token` (ssh.rs `token`, auth.rs:719-727) mints and persists a new non-revocable-by-the-user token row per call; every run created adds `runs` + `run_tokens` rows (unbounded via finding 03).

Abuse: grow the rows (finding 03's finish loop, 600 anon projects/hour globally, `ssh ... token` in a loop over 16 connections). Each new row makes every later persist slower for every tenant, and each persist stalls all token checks on the server.

Minimal fix: write only the changed row(s) per operation (the store is already a kv table), keep persist out of the write lock, prune expired project tokens, and have retention also drop anonymous projects with no data after the idle period (by token `created`).

# 08 — Retention deletes a project claimed during the sweep (owner check is not repeated)

Severity: Low-Medium (data loss for a user who claims an idle project; confirmed by code)

Where: crates/modgrad-obs-server/src/retention.rs:316 checks `auth.owned(&name).is_none()` inside `expired()` (a filesystem walk on the blocking pool); `sweep()` (retention.rs:333-349) later calls `forget_project` and `DeleteProject` for each listed project, one after another, without re-checking ownership. `forget_project` (account.rs:659-671) does not check ownership either.

Abuse/accident: an anonymous project idle past the limit is still claimable (claim tokens never expire; account.rs:532). A user claims it after `expired()` listed it but before its turn in the loop (the window is the walk plus every earlier project's delete through the ingest queue, so it grows with how many expire at once). Result: an owned, private project whose tokens, run tokens and data are gone, while the account still lists it.

Also: a write already past `Authed`'s credential check when `forget_project` runs can auto-create the run again after `DeleteProject` (auth.rs:921), leaving a tokenless orphan with a fresh mtime that lingers another full retention period.

Minimal fix: in `sweep`, take the auth write lock, re-check `owned(p).is_none()` and the idle time, and remove the tokens in that same critical section (a `forget_if_unclaimed`); make `claim` refuse projects the sweep has marked.

# 09 — Retention never deletes some things it should

Severity: Low-Medium (storage that nothing reclaims; confirmed by code)

Where / what:
- Boards of an expired anonymous project: retention.rs:339-347 removes runs and sweeps, never `<root>/boards/<project>` (see finding 04).
- Anonymous projects with no non-empty file under `runs/` (created, never written; or only boards / only a sweep dir): `expired()` (retention.rs:312-324) iterates `runs/` directory entries, so they are never listed; their token and claim rows stay in the auth DB forever (finding 07).
- SSH-key projects: each new key gets an `auto` account that *owns* its project (auth.rs:701-712), so retention skips it (retention.rs:316) even though it is as cheap to make as an anonymous project (5 keys/hour/address, more over IPv6, finding 13) and gets the same allowance. They never expire.
- Keys-only web accounts' projects (finding 06): owned, never expire.

Minimal fix: retention also removes `boards/<project>`; list candidates from the auth DB (anonymous project tokens/claims by `created`) as well as the filesystem; treat projects owned by `auto` accounts that never signed in on the web like anonymous ones for retention.

# 10 — Every run read parses the whole run; unauthenticated for public/anonymous projects, unbounded in count

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). STILL OPEN at the 12:42 tree: history (10 rows) 1.24 s, events 0.98 s on a 6.5 MB run.

Severity: Medium (read amplification; cross-tenant CPU/memory pressure)

Where: crates/modgrad-obs-server/src/read.rs:127-189. `History`, `Arrays` and `Events` each call `load()` = `read_run_limited` (metrics, arrays *and* events fully parsed) regardless of the range or keys asked. `Samples` reads all of samples.jsonl (read.rs:181). http.rs `history`/`metric`/`arrays`/`events` and v1 `samples` are guarded only for private projects; anonymous projects are public by design. No cache, no per-client limit; each request takes a blocking-pool thread (tokio default 512).
- W&B door: `RunSampledHistory` with 16 specs (MAX_SPECS, wandb_read.rs:35) calls `rows()` -> `block()` -> full `load()` once per spec; `Runs` with `historyKeys` loads 50 runs fully per page; `RunParquetHistory`/`RunFullHistory` same. (Needs a token, but any anonymous token for the caller's own project works.)
- `events` returns the last 200 events but parses all metrics and arrays to do so.

Confirmed (scratch, debug build): a 6.5 MB anonymous run (30k rows x 20 keys). Unauthenticated `GET /api/v1/runs/<p>/a/history?keys=k1&from=0&to=10` (10 rows, 218 B) took 1.07 s; `.../events` on a run with no events took 0.93 s; peak RSS 528 MB during these. A 200 MB anonymous run (the deploy's limit) multiplies that ~30x per request, and many can run at once.

Minimal fix: read only the file a request needs (events.jsonl for events), seek by step via a per-run step index or the columnar block cached by committed length, cap concurrent heavy reads per client/IP and globally, and cache the parsed block per (run, committed) so repeats are free.

# 11 — One tenant's array logging stalls live updates (SSE) for every tenant

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). STILL OPEN at the 12:42 tree: re-checked 0.023 s -> 14.2-16.4 s.

Severity: Medium (cross-tenant DoS of the live view)

Where: crates/modgrad-obs-server/src/live.rs:157-165, 194-263. A single task handles every snapshot. Per snapshot it walks *all* runs on the server (stat of config.json and summary.json, a `spawn_blocking` for samples per run), and for any run whose arrays length or config mtime changed it calls `entry()` (live.rs:187-192) = `ListRuns{filter: Some(run)}` = the full export build of finding 01 for that run (and for every other run whose id contains it as a substring). It awaits each step serially, so all subscribers on all projects wait.

Abuse: anonymous token; log a tiny tensor item (`{"w":{"tensor":{"shape":[4],"data":[1,2,3,4]}}}`) a few times a second to a run that also holds a large metrics history. Every append forces a full rebuild of that run's entry on the shared task.

Confirmed (scratch, debug build): attacker run with 6.5 MB of metrics; victim in another anonymous project streams `/api/v1/stream?project=<victim>`. Victim's log -> SSE `rows` latency: 0.025 s baseline; 14.7-15.4 s while two attacker threads post tiny tensor logs.

Minimal fix: send a cheap per-run delta (array key + step) instead of a rebuilt entry; rate-limit entry rebuilds per run; diff only runs that changed in this snapshot (State can publish the changed run ids) instead of statting every run on every write.

# 12 — No per-client request rate or concurrency limit anywhere on the data plane

Severity: Medium (enabler for 01, 05, 10, 11; confirmed by code and config)

What exists: per-address windows only for anonymous project creation (10/h/IP, 600/h global, portal.rs:57-58), sign-in challenges/emails, new SSH keys and SSH connections (16/IP, ssh.rs:188).

What does not:
- No request-rate or in-flight limit per client, token or project on any read or write route (no tower rate-limit/concurrency layer in http.rs `router` or the bin's `axum::serve`; deploy/nginx/modgrad.conf has no `limit_req` / `limit_conn`). The H3 listener (h3.rs) and the SSH door are not behind nginx at all.
- Ingest back-pressure is global: one `concurrency_limit(1024)` + `load_shed` (ingest.rs:319, 337) shared by every tenant in front of a single synchronous writer (state.rs). One client holding the slots (or sending 32 MiB file_stream batches the writer must serialise) makes every other tenant's writes 503/timeout; the SSH door retries 3x then drops rows (ssh.rs:329-347).
- SSE: unlimited streams per client (v1.rs:574-611); each costs a socket, a broadcast receiver, and a `hello` that stats metrics.jsonl for every visible run (live.rs:176-185). Keep-alives keep them open past nginx's 1 h read timeout.
- Blocking reads are not cancelled when the client disconnects (spawn_blocking in read.rs:207), so fire-and-disconnect costs the server the full work (finding 01: a 7+ min request).

Minimal fix: a per-client (address /64 for IPv6, and per token) token-bucket + in-flight cap layer on `/api/*`, `/graphql`, `/files/*`; a per-project share of ingest concurrency; a cap on SSE streams per client; nginx `limit_req`/`limit_conn` as a second line.

# 13 — Per-address limits key on the full IPv6 address; the global anonymous cap is a lockout lever

Severity: Medium (limit bypass and global denial of anonymous onboarding; confirmed by code)

Where: crates/modgrad-obs-server/src/portal.rs:319-328 (`client_ip`) returns `ip.to_string()`; `allow_anon` (portal.rs:85-108) keys `by_ip` on it, and the same key feeds challenge, email and new-SSH-key windows. ssh.rs:150 keys connections per address likewise.

Abuse:
- Any IPv6 /64 (what one VPS or home line gets) is 2^64 "addresses": the 10/h anonymous-project limit, 5/h new-SSH-key limit, 30/10 min challenge limit and 16 SSH connections per address do not bind a single client.
- The global window `ANON_TOTAL_HOUR = 600` (portal.rs:58) is then trivially used up by one client, after which nobody can make an anonymous project for the hour (the 429 is global). Repeat hourly.
- Combined with 02/04/05 each fresh project is another storage allowance.

Minimal fix: bucket IPv6 by /64 (and IPv4 by /32) before keying; make the global cap per-prefix-fair (or drop it in favour of the per-prefix one plus disk-pressure shedding).

# 14 — Cross-tenant isolation: revoked credentials keep an open live stream; smaller scope gaps

Status: baseline caf9550 (all first confirmations ran on a caf9550-era build). 14a appears FIXED at the 12:42 tree (re-checked: revoked stream received nothing). 14b addressed by 192222a per its message (not re-checked).

Severity: Medium (14a), Low (14b-d)

14a — An SSE stream keeps the credential it was opened with, after revocation (confirmed)
- crates/modgrad-obs-server/src/v1.rs:574-580: `viewer` (session account + parsed token cred) is captured once at connect; each message is checked with `auth.readable(project, &viewer)` (account.rs:455-473), which compares the cached `Cred::Project(p)` value and never re-validates that the token still exists. Same for a session that was ended or logged out (`viewer.account` is cached).
- Confirmed (scratch): private project, owner mints a "leaked" token; stream `/api/v1/stream?project=<p>` opened with it; owner revokes it (204); `GET .../history` with it now 401; owner logs `secret_metric: 42`; the revoked stream still received `{"rows":[{"secret_metric":42.0,...}]}`. Keep-alives hold it open indefinitely.
- Fix: carry the token hash / session id in the viewer and re-check liveness per message (or close streams on revoke/logout, e.g. a revocation epoch the stream compares).

14b — A run token reads the whole private project on the native API (code)
- account.rs:463 `Cred::Run(r) => project_of(r) == project` grants read of every run, SSE and index entry in the project, although the token is minted as "for this run only" (v1.rs:398) and the W&B door limits it to its run (wandb_read.rs:60-66). Run tokens cannot be revoked by the owner at all (no route).
- Fix: `Cred::Run(r)` covers only run `r` for reads (guard needs the run id, not the project).

14c — Tokens issued while a project was anonymous keep full access after it is claimed, and stop expiring (code)
- account.rs:545-547: claim makes the project private but keeps every pre-claim project token and sets `expires_unix = None`. A token that was public (pasted in a notebook while the project was "unguessable but not private") becomes a permanent read/write credential to the now-private project. Pre-claim run tokens also survive.
- Fix: on claim, revoke the pre-claim tokens (or keep them with their expiry and list them in /me for the owner to revoke).

14d — Signed URLs outlive the credential that asked for them (code)
- files.rs:181-211: upload URLs are valid 6 h, download URLs 1 h, checked by HMAC only; revoking the token, claiming the project (now private) or deleting the run does not invalidate them. A run re-created at the same id later accepts an old upload URL.
- Fix: include a per-project epoch (bumped on revoke/claim/delete) in the signed message.

Checked and found sound: index `?project=` guard and per-run `readable` filter (http.rs:308-328); every native read route calls `guard` (http.rs:333-485, v1.rs:613-637); `get_file` guarded or signed per exact path (files.rs:293-300) and uploads are never served inline; W&B reads scoped to the token's project/run (wandb_read.rs:50-77), artifact ids re-checked against the token (wandb.rs:560-570, wandb_artifacts.rs:221-233); sweeps need a project token for their own project (wandb_sweep.rs:74-79); `GET /api/v1/u/<handle>` (portal.rs:775-789) lists only public projects with name/run count/last write, no account id or private names (it does iterate every run on the server per call, see 12).

# 15 — Quota walks and other per-run filesystem loops run on async worker threads

Severity: Low-Medium (server-wide stalls; confirmed by code, not measured)

Where (caf9550):
- quota.rs:103-113 `project_bytes` -> `dir_size` (quota.rs:167-181) is a synchronous walk of `runs/<project>` + `.wandb-sweeps/<project>`, called on a cache miss from async code: `Authed::call` (auth.rs:905, inside `Box::pin(async move …)`), `files::put_file` (files.rs:275, after `lock.lock().await`), `create_artifact` (wandb.rs:583), sweep `upsert` (wandb_sweep.rs:342), `/api/v1/me` usage. For `Payer::Account` it walks *every* project of the account (quota.rs:125). With the deploy caps (100 runs x 10,000 files per run) one miss can be ~10^6 stat calls on a tokio worker, once per 30 s per active project.
- `files::store` -> `dir_usage` walks the run's whole `files/` per upload (files.rs:232) — on the blocking pool, but under the per-project lock, so uploads in a project serialize behind it.
- portal.rs:653-667 `project_stats` stats files of every run of a project inline in the async `profile` / `me` handlers; `GET /api/v1/u/<handle>` is unauthenticated and filters the full run map per project.
- live.rs:176-185 `hello` stats metrics.jsonl for every visible run inline per SSE connect (Filter::Public = every non-anonymous run on the server).
- v1.rs:661-700 `put_board` / `get_board` use blocking `std::fs` inline.

Abuse: a project with many small files (or many projects per account) and a write every 30 s; or many SSE connects / profile fetches. Each blocks a runtime worker; with few workers (one per core) a handful of these stalls every tenant's requests.

Fix: run the walks under `spawn_blocking`, and better keep a running byte/file counter per project updated by the writer (walk only at startup / periodically in the background).
