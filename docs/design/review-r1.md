# obs-merge security review, round 1 (onboarding..obs-merge, server + python client)

Threat model: an untrusted user on the internet who can get unlimited anonymous project
tokens (`POST /api/v1/projects`) or sign up. Assets: other tenants' private data, the
availability of the shared host (disk, RAM, CPU, global locks), the quota/free-tier promise,
and secrets at rest.

Method: read every new module end to end and traced each W&B op to its authz check. Then
built `modgrad-server` at a622b91, ran it on 127.0.0.1:18790 (scratch root,
`--quota-anon-mb 1`, store root served as static) and sent probes
(`scratchpad/probe/probe.py`). "Tested" below means I saw the result live. "Code" means I
traced the code path without running it.

---

## Confirmed

### 1. HIGH: the storage quota can be exceeded through four write paths (tested)
Paths that write to disk and never call `quota.check`:
- **CreateArtifact**: `wandb.rs:560-579` calls `wandb_artifacts.rs:74-93 record_pending`. Each new
  `digest` creates a new dir and a `.artifact.json`. `metadata` and `description` have no
  length cap; only the 4 MiB GraphQL body limits them.
  Probe: 4 calls with 3 MiB of metadata, against a 1 MiB anon quota. All returned 200, and the
  project grew to **12.6 MB**.
- **UpsertSweep**: `wandb_sweep.rs:306-363` writes to `<root>/.wandb-sweeps/<proj>/`. That is
  outside `runs/<project>`, so it is never counted and never checked. `description` and
  `displayName` have no cap, and a token can create any number of sweeps.
  Probe: 3 sweeps produced **9.4 MB** of sweep files.
- **Config / Summary / Meta**: `auth.rs:880-887` exempts them from the quota by design.
  `modgrad-obs/src/lib.rs:537-580 update_config` and `update_meta_extra` merge in any new key
  and rewrite the whole `config.json` on each call. The same holds for the summary, which is
  also kept in memory for every live run.
  Probe: 3 UpsertBuckets, each adding a 3 MiB config key, made the project **22 MB** against
  the 1 MiB limit. This also costs O(n²) I/O, and every Runs or Sweep listing reads `config.json`.
- **Stale quota cache**: writes on the paths above never call `note()`, so for up to `TTL`
  (30 s) the cache still says roughly 0 bytes. Right after the 22 MB of writes, a normal
  `/log` and a file PUT were both accepted (tested). I did not wait out the TTL to watch a
  refusal; that it refuses afterwards is from reading the code.

Fix:
- Exempt only `Finish`.
- Cap config, summary and meta patches (for example 64 KiB per request, and a cap on
  `config.json` and `summary.json` size, returning 413).
- Call `quota.check` in `record_pending` and `upsert`, and cap `description` and `metadata`
  (for example 64 KiB).
- Move sweeps under `runs/<project>/.sweeps/` so the walk counts them, or count them separately.
- Call `note()` with the bytes each path actually wrote.

### 2. HIGH (design and deploy): the quota does not limit an attacker's total disk
- `v1.rs:429 new_project` calls `auth.rs:630 new_anon_project_named` with no rate limit,
  per-IP limit or global cap (confirmed: the handler and the anon path have no limiter; the
  only rate limits in the crate are on sign-in mail and SSH sessions). Each anon project gets its own
  `anon_bytes`, so one client with a loop gets N × quota.
- `deploy/obs/Containerfile:54` passes no `--quota-*` flags, and quotas are off by default
  (`quota.rs:41`). As shipped, no limit applies at all. The per-run cap
  `files.rs MAX_RUN_FILES` of 1 GiB is multiplied by any number of runs.

Fix:
- Add a per-client token bucket on `POST /api/v1/projects`, plus a global cap on live
  unclaimed anon projects.
- Set quota flags in the Containerfile, or make them default-on when `--public-url` is https.
- Consider a server-wide disk high-water mark that refuses all growth.

### 3. HIGH: memory and CPU amplification in the W&B read path (code)
- `wandb_read.rs:195 rows()` loads the **whole** history as `Vec<Map<String,Value>>`, with every
  key string cloned per row. This takes roughly 100+ bytes of RAM per cell against about
  10 bytes on disk. Callers:
  - `RunFullHistory`, `RunSampledHistory` and `SampledHistoryPage` sample only after loading
    everything.
  - `HistoryPage` loads the whole lo..hi range and then `take(n)`.
  - `RunParquetHistory` checks `MAX_CELLS` only after loading.
  - `RunHistoryKeys`.
  - `Runs` with `historyKeys` does this for up to 1000 runs per page (`:423-426`).
  - `wandb.rs:323 history_rows` does it on **every UpsertBucket and RunResumeStatus**
    (`bucket()`, `:357`).

  A run of about 100M cells (well within 1 GiB on disk) costs about 10 GB of RAM per request.
  A few concurrent requests take down the process, and with it every tenant.
- `wandb_read.rs:350`: `$regex` is recompiled for every run and every filter node, inside
  `matches()` on the async worker (not `spawn_blocking`). That is up to 20 000 runs × about
  128 regex nodes, each up to 256 bytes with a 1 MiB size limit, so millions of compiles per
  request. It stalls a tokio worker for seconds to minutes.

Fix:
- Push key, range and stride selection into `ReadRequest::History`.
- Enforce `MAX_CELLS` and `pageSize` before loading rows, and stream or keep columnar data.
- Don't read history in `bucket()` when `resume == false`.
- Compile each regex once in `check_filter` and pass the compiled filter down.
- Run filtering in `spawn_blocking`, and limit concurrent heavy GraphQL calls per token.

### 4. MEDIUM: sweeps put one global lock and unbounded rewrites in front of every tenant (code)
- `wandb_sweep.rs:43`: one process-wide `static LOCK` serialises UpsertSweep, CreateAgent and
  Heartbeat for **all** projects.
- Each Heartbeat (`:398-433`) reads, parses, `to_vec_pretty`-writes and renames the whole sweep
  file while it holds the lock. `handed` grows to `MAX_RUNS` = 10 000 entries, each holding
  the full `params` (up to 256 leaves; `values` items are copied from a config of up to
  64 KiB). A file can reach hundreds of MB, rewritten on every heartbeat, which blocks every
  other tenant's agents and ties up blocking-pool threads.
- `sweep_query` (`:445-449`) runs `load_info` (reads config.json and summary.json) for
  **every** run in the project before `take(MAX_LIST)`. Combined with finding 1, that read is
  inflated as well.

Fix:
- Use a lock per sweep, for example a `Mutex` in a `DashMap` keyed by (project, id).
- Store `handed` as a counter plus an append-only jsonl, or cap the size of each param value.
- Filter `sweep_id` from the snapshot or meta index, or stop scanning at `MAX_LIST`.

### 5. MEDIUM: static fallback is bypassed by `//` and `/./` (tested)
`http.rs:506-530 static_file` uses the raw `uri.path()`:
- `files::under_run_files(rel)` (`files.rs:97`, which uses `split_files`) needs a literal
  `<run>/files/`.
- The guard does `project_of(rest)`.
- Then `Path::components()` drops empty and `.` components, and the file is served with a
  content type based on its extension.

Two results:
- **Stored XSS on the app origin.** I uploaded `x.html` through the file store. Requesting
  `/runs/<p>/r1//files/x.html`, `/runs/<p>/./r1/files/x.html` or `/runs/<p>/r1/./files/x.html`
  returned **200 `text/html`** with the script body. The canonical path returned 404. The
  `mg_session` cookie is HttpOnly, so it cannot be stolen. But a script on the app origin
  runs with the victim's session and passes the CSRF rule (`Sec-Fetch-Site: same-origin`,
  `portal.rs:214`). So it can call every `/api/v1/me/*` endpoint: mint tokens, change
  visibility, link credentials.
- **Private-project read** (code, plus the path normalisation tested on `config.json`).
  `/runs//<private>/<run>/metrics.jsonl` makes `rest = "/<private>/…"`, `project_of` returns
  `""`, `portal::access` finds `owned("")` empty, and returns `Access::Open`
  (`portal.rs:206-210`). The guard passes and the file is served.
  The guard bug existed before this branch, but the file store makes the impact much larger.

Scope: the shipped Containerfile uses `--static /srv/obs` (the dist), so prod at
modgrad.com/app is not affected. Affected: the default `modgrad-server` when `obs/web/dist`
isn't built or the root has `dashboard.html` (`bin/modgrad-server.rs:143-153`), which is how
self-hosters run it. Severity would be High for any deploy that serves the store root.

Fix:
- In `static_file`, refuse any `rel` with an empty, `.` or `..` component before any check.
- Run `under_run_files` and the guard on the normalised component list.
- Better: never serve `runs/` and `boards/` from the static handler, because the API already
  serves them.

### 6. MEDIUM: file store limits are racy and cost O(n) per write (code)
- `files.rs:210`: `dir_size(base)` walks the run's whole `files/` tree on every PUT, and there
  is no limit on file count. Zero-byte files cost nothing against byte quotas, so millions of
  tiny files give O(n²) work and use up inodes. `list_files` and `RunFiles` walk the tree
  twice per call (`wandb_read.rs:483, 628`).
- Check-then-write with no reservation: `files.rs:245` (`quota.check`) and `:210`
  (`MAX_RUN_FILES`) both run before the `spawn_blocking` store. N concurrent PUTs all pass and
  overshoot by N × 64 MiB. `Quota::check` → `note` has the same race.
- `files.rs:214`: the temp file name `.{name}.tmp{pid}` is the same for concurrent PUTs to the
  same path, so writes interleave and the renamed file can be torn.
- `files.rs:306-308 media_record`: up to 64 MiB of table JSON is parsed into a `serde_json::Value`
  (several times larger in memory) before the 64 KiB text cap. `decode_png` (16 MiB limit) runs
  on the async worker.
- Bodies: the PUT route takes 64 MiB in memory per request, and there is no concurrency limit
  in the app. nginx's `client_max_body_size 4m` caps this in prod today.

Fix:
- Keep a per-run byte and file counter in the snapshot (or a lock per run around check plus
  write), and add a file-count cap.
- Use a random suffix for temp names.
- Skip `media_record` for bodies over the table cap.
- Move PNG decode into `spawn_blocking`.

### 7. LOW: `seg()` keeps a leading dot (tested)
`wandb.rs:116`: `artifactCollectionName: ".hidden"` created
`runs/<p>/r1/files/artifacts/.hidden/`. This is inert, because `clean_path` refuses uploads
into it and `list_files` hides it. It is still an invariant break that the next feature could
rely on. Fix: strip leading dots in `seg`, or map them to `-`.

### 8. LOW: signed URLs are bearer secrets in query strings, cannot be revoked, and use one key per process (code)
- `files.rs:144-159`: the `?exp=…&sig=…` URLs are full bearer credentials: 1 h for a download,
  including files of **private** projects, and 6 h for an upload.
- They land in nginx access logs (`$request` includes the query string) and in any proxy logs.
- They survive token revocation, project deletion and visibility changes.
- The per-process key means a restart or a second replica breaks in-flight W&B uploads
  (availability only).

Fix:
- Strip `sig` from access logs for `/app/api/v1/runs/`.
- Shorten download TTL to minutes, and bind the URL to the token's hash (sign `tok_hash` and
  check that it is still live).
- Load the key from a 0600 file in the root so it survives restarts and can be rotated.

### 9. LOW: secrets at rest (code + observed)
- `.obs-meta.sqlite`, `-wal` and `-shm` were all observed at 0600. Good.
- `meta.rs:225-231`: `create_private` runs only when the file is fresh. An existing file (for
  example one restored from a backup) keeps whatever mode it has, and nothing re-chmods it.
- `Meta::snapshot` (`VACUUM INTO`, `meta.rs:317`) creates the copy with the default umask
  (0644 typically). It is unused today, so this is latent.
- `.obs-auth.json.migrated` and `.v1` stay at 0600 and hold only SHA-256 hashes. However,
  they are a frozen copy: following the rollback note (restoring the JSON) brings back every
  token and session revoked since the migration.

Fix: `fchmod` 0600 on open; create the snapshot target 0600 first; mention revocations in the
rollback note, or delete the `.migrated` file after N days.

### 10. OPS (not a vulnerability): nginx body limit vs the W&B door
`deploy/nginx/modgrad.conf:89` sets `client_max_body_size 4m`, while `MAX_FILE` is 64 MiB,
`MAX_STREAM` is 32 MiB and `MAX_GQL` is 4 MiB plus envelope. W&B `save()` of a checkpoint and
large file_stream batches will get 413 at the proxy. If this is raised, findings 3 and 6 grow
with it.

---

## Suspicions (not confirmed)
- `wandb.rs:663`: `tracing::debug!` logs **all** GraphQL variables, including whole W&B configs,
  which users sometimes fill with keys or paths. The level is debug, so the risk depends on
  log config. Suggest logging only the variable names.
- Python client (`_net.py:54-72`, `_api.py:35`): urllib's `HTTPRedirectHandler` copies the
  `Authorization` header to a cross-host redirect on GET. This existed before the branch and
  needs a malicious or MITM'd server (or http:// on a hostile network). Suggest a redirect
  handler that drops `Authorization` when the host changes.
- I did not exercise `CommitArtifact` while holding the global `COMMIT` mutex
  (`wandb_artifacts.rs:37`) during a full project scan. It is likely another cross-tenant
  serialisation point like finding 4.

## Areas checked and sound
- **Cross-tenant authz in the W&B door**:
  - Every write resolves through `run_id` → `auth.check`.
  - Reads go through `read_scope` and `may_read` (token's own project or run only, whatever
    the visibility).
  - Artifact ids are decoded and then re-checked (`art_of` for writes, `by_id` and `scan` with
    `may_read` for reads).
  - Agent ids are re-scoped (`agent_of` → `scope`), and the sweep dir is built from the scoped
    project.
  - I found no path from project A's token to project B.
- **Signed-URL crypto**: HMAC-SHA256 over `purpose\nrun\npath\nexp`, with a 32-byte urandom
  key. Upload and download purposes are separated, the URL is bound to the run and path, and
  expiry is checked. `ring::hmac::verify` compares in constant time. Newline or field
  injection is blocked by `valid_run_name` and `clean_path`.
- **File store paths via the API**: `clean_path`, canonicalize and symlink refusal on both PUT
  and GET; dotfiles (`.artifact.json`) are never signed or listed.
- **Download headers**: `application/octet-stream`, `attachment`, `nosniff`, CSP `sandbox`.
- **Frontend**: obs/web uses Solid with no HTML sinks.
- **Secrets**: tokens and sessions are stored hashed.
- **Sweeps authz**: only an `obsp_` token for that project can create, advance or read a
  sweep. Sweep ids are 8 random characters, scoped by directory.
- **`GET /api/v1/me` usage** (`portal.rs:592-603`): shows the signed-in account's own data
  only, with no cross-tenant exposure. Each call can trigger one cached `dir_size` walk per
  owned project (30 s TTL), so an account with many projects can make the server do extra
  work for its own requests. Minor.
- **Python client**: the token is sent only in the `Authorization` header (never in a URL or
  log), and the spool and token files are created 0600.

Not run: `cargo test`. I only built the binary; the probe server has been stopped.
Side effect: `~/rotko/modgrad.com-product/target/debug/modgrad-server` is now built from
obs-merge a622b91 (the product checkout is on `onboarding`). Repro script:
`/tmp/claude-1000/-steam-rotko-modgrad/9c598ddf-65f5-4fc8-96c5-273ced39be8c/scratchpad/probe/probe.py`.
