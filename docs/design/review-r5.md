# Security review round 5: end-to-end red team (2026-10-31)

No way found to read another tenant's private data or write into another tenant's project, except the passkey takeover below.

## Status

| finding | status |
|---|---|
| 01 passkey registration of a known credential id signed in to its owner (high) | fixed 4fdf1ae, regression test |
| 06 pretty-printed JSON ~100x past quota (high) | fixed c181067 (compact, depth 32, config cap at create) |
| 02 store root served as static: SSH host key (high for self-hosters) | fixed 0617f85 |
| 03 account deletion vs running jobs | fixed 2f2d1e1 (writers revoked first) |
| wb_02 sweep config amplification | fixed c181067 (compact) |
| wb_01 empty files, directories for 0 bytes | fixed (4 KiB minimum per new file or artifact record) |
| wb_03 global artifact commit lock | fixed (per project) |
| 05 pasting someone else's SSH key | fixed (claims expire after 1 h, 10 per account) |
| 04 HTTP/3 bodies read before the rate limit | open (HTTP/3 off on modgrad.com): residual |
| 07 SSH door limits per source address behind a rewriting forwarder | open (door on loopback today): deploy note |

---
# 01: passkey registration with an already-registered credential ID signs the caller in to that credential's account

Severity: High (account takeover). Precondition: the attacker knows the victim's passkey credential ID. Credential IDs are not secret in WebAuthn, but this server never shows them to other users, which is why this is not Critical.
Status: confirmed by reading the code. Not run: confirming it live would mean building a forged registration, which was left out of scope on purpose.

Where:
- crates/modgrad-obs-server/src/webauthn.rs `verify_registration`: attestation is not verified (by design), so the caller picks the cred_id and the public key.
- crates/modgrad-obs-server/src/portal.rs `passkey_register_verify` → `finish` → account.rs `Auth::sign_in`.
- account.rs `sign_in`: the credential is matched by `CredKind::key()` = `passkey:<cred_id>` alone. The branch `(Some(holder), None)` gives back the holder's account, and `touch()` updates only `sign_count`. The stored public key is never compared.

Attack in plain words: a signed-out client asks for passkey register options, then completes registration using the victim's credential ID and a key it made up. The server finds an existing holder of `passkey:<victim cred_id>`, treats the registration as a sign-in to that account, and returns a session cookie for the victim's account. The victim's own passkey keeps working, so nothing looks wrong to them. A client that is signed in gets 409 cred_taken instead.

Ways a credential ID can leak: it is in every login assertion (`rawId`), so it can show up in proxy or access logs, browser extensions, HAR files or support dumps. WebAuthn §7.1 step 26 tells the relying party to refuse a registration whose credentialId is already registered, because the ID is not treated as secret.

Fix: in `passkey_register_verify`, refuse with 409 when `st.auth.passkey(&cred_id)` already exists, before calling `finish`. Also make `sign_in` refuse to treat a Passkey credential as proven unless it came from `passkey_login_verify`, for example by refusing any registration whose key is already held, or by comparing the stored COSE key. Add a regression test: registering a second time with the same cred_id and a different key gives no session.

---
# 02: when the static dir is the data root, `GET /ssh_host_ed25519` serves the SSH host private key

Severity: High for self-hosters who use the default (an impersonated SSH door: it collects users' logs and `ssh … login`/`token` output, including sign-in links and project tokens). Not reachable on modgrad.com, whose image passes `--static /srv/obs`.
Status: confirmed live on a scratch server (`--root D --static D --ssh …`): `GET /ssh_host_ed25519` → 200, body `-----BEGIN OPENSSH PRIVATE KEY-----`. That is the same layout the binary picks by itself (bin/modgrad-server.rs:160-172) whenever `<root>/dashboard.html` exists or `obs/web/dist` was not built next to the binary's source checkout, as with `cargo install` or a copied binary.

Where: http.rs:520-563 `static_file`. It refuses only dotfiles, `runs/`/`boards/` paths that fail the guard, and uploaded run files. Everything else under the root is served unauthenticated, including `ssh.rs:52` `HOST_KEY_FILE = "ssh_host_ed25519"` (mode 0600 does not help, since the server reads it as its own user) and `h3-self-signed.pem`.

Attack in plain words: request `GET /ssh_host_ed25519` from such a server. The response is the door's host key. With it, an attacker on the network path (or behind DNS for the host) can pose as the SSH door. Users' `python train.py | ssh host` streams, the `ssh host token` project tokens and the `ssh host login` sign-in links then go to the attacker, with no host-key warning.

Fix: serve static files only from an allow-list (the app's dist, or `dashboard.html` + `pkg/` + `runs/`/`boards/` through the guard), never the root as such. Or keep server secrets out of the root (`<root>/.ssh_host_ed25519`, which is a dotfile and already refused). Also rename an existing host key on start.

---
# 03: deleting an account while its tokens are still writing leaves runs behind; they become public and show in the public index (bypass of the r4b fix adf1fd2)

Severity: Medium (a deleted private project's data becomes world-readable; it happens to an ordinary user with a training job still running, so no attacker action is needed beyond reading the public index)
Status: confirmed live on a scratch server. A signed-in email account made a private project `lab1-x` and minted a project token. 8 parallel writers logged with that token while `DELETE /api/v1/me {confirm}` ran (204). Afterwards `runs/lab1-x/w3-1` still existed, `GET /api/v1/runs/lab1-x/w3-1/history` with no credential → 200 with its rows, and the unfiltered `GET /api/index` listed `lab1-x/w3-1`. 1 of 2 valid trials left a run (the third trial hit the per-client rate limit).

Where: portal.rs:396-425 `delete_me`. It sends `DeleteProject` for each project, then removes board and sweep dirs, then calls account.rs `delete_account`, which is the first step that revokes the project's tokens and run tokens and drops ownership. In between, writes keep passing `Authed::call` (auth.rs:474-560). A write to a run that no longer exists auto-creates it (auth.rs:550-552). Once `delete_account` drops `owned[project]`, the project is unowned and not `anon-`, so `Auth::readable` → `Access::Open` and quota `Payer::Unlimited`. The name is also burned, because `create_project` sees runs under it (`in_use`).

Attack in plain words: no attack is needed. A user deletes their account while a job is still logging with a project token. The run the job recreates during deletion stays on the server, readable by anyone, and is listed on the public index. An attacker who watches `GET /api/index` (or the public SSE stream) picks it up.

Fix: in `delete_me`, revoke first. Under each project's `files::project_lock`, remove the project's tokens, run tokens and SSH routes, and mark the projects as deleting, so `Authed` refuses writes to them. Then delete the data. Remove ownership last, and only after a final check that no run of the project is in the snapshot (repeat the delete if one is). Add a regression test: a delete running alongside a writer leaves no run, and nothing readable with no credential.

---
# 04: HTTP/3 buffers every request body (up to 2 MiB) before the rate limit, 100 streams per connection, no per-address connection cap

Severity: Medium for servers run with `--h3` (memory exhaustion of the whole process by an unauthenticated client). Not on modgrad.com today: deploy.yaml does not pass `--h3`. HTTP/1 there is fronted by nginx, which buffers request bodies (`proxy_request_buffering` defaults to on).
Status: confirmed by reading; not run (no HTTP/3 client in the sandbox).

Where: h3.rs:96-123 `serve` accepts every QUIC connection with no per-address count. h3.rs:130-145 `handle` reads the whole body into memory (cap `MAX_BODY = 2 << 20`, h3.rs:30) before `app.oneshot`, so before `portal::rate_layer` and every handler check. quinn's default transport allows 100 concurrent bidirectional streams per connection. `max_idle_timeout` is 60 s, and client keep-alives reset it.

Attack in plain words: open many QUIC connections. On each, open 100 request streams, send just under 2 MiB of body per stream, and never send FIN. Keep the connections alive with PINGs. The server holds about 200 MiB per connection, with no limit on connections and no per-client 429 (the limiter never sees the requests). Memory held grows with bytes sent, so a few GB of upload takes down the process, along with every tenant's HTTP/1 traffic and the SSH door, which share it.

Fix: count QUIC connections per address (as ssh.rs does, 16) and cap total ones. Set `max_concurrent_bidi_streams` low (e.g. 16). Run the per-client rate check on the request head before reading the body. Stream the body into the router (`Body::from_stream`) instead of buffering it, so the handlers' own limits apply. Add a read deadline for the whole body.

---
# 05: pasting someone else's public SSH key blocks their first push, with a message that points them at the squatter's account; no cap on pasted keys

Severity: Low (targeted or bulk denial of the SSH door's zero-signup path; recoverable; also grows the metadata DB)
Status: confirmed live on a scratch server. A free email account sent `POST /api/v1/me/creds/ssh {public_key: <victim's .pub>}` → 201 `verified:false`. The victim's first `echo "step 1: loss 0.5" | ssh -p … host` was then refused: "this key was added to a modgrad account on the web but not confirmed; run `ssh <server> login` and open the link signed in to that account".

Where: account.rs `add_ssh_key` (no proof, no per-account cap). auth.rs:276-283 `ssh_key_project_with` returns `Unconfirmed` for any key held unverified by any account. ssh.rs:395 refuses every verb but login/help.

Attack in plain words: public keys are public (github.com/<user>.keys). From one free account, the attacker pastes the keys of every user it wants to block, one request each, limited only by the per-client request limit (3000/min). Any of those users who has never used the SSH door gets refused on the first `ssh` push. The refusal tells them to open the login link "signed in to that account", which is the attacker's account, not theirs. They recover only by running `ssh … login` and opening the link signed out (that drops the attacker's claim). Each pasted key is a credential row persisted with the whole DB (r3b-07), so bulk pasting also grows the store.

Fix: an unconfirmed claim held by another account must not block the key. Route the key as a new key (its own auto account and project) and leave the web claim pending until that account proves it, or drop the claim then. Cap unconfirmed keys per account (e.g. 10) and their age (e.g. 24 h). Rewrite the message so it does not mention "that account".

---
# 06: boards and run configs are charged their compact request size but stored pretty-printed: 100x disk amplification past the quota

Severity: High (storage quota bypass from an anonymous token; operator disk cost at about 80 MB per request; also a CPU amplifier on reads). On modgrad.com retention runs as `--retention-dry-run`, so nothing reclaims it.
Status: confirmed live on a scratch server with `--quota-anon-mb 2 --quota-runs-per-project 5`, using one fresh anonymous token from `POST /api/v1/projects`:
- `PUT /api/v1/boards/b1` with an 800,206-byte body → 200; `boards/<anon>/b1.json` is 82,020,607 bytes. b2 was also accepted (157 MB on disk for the 2 MiB project); b3 → 413, after the quota walk saw the real size.
- `POST /api/v1/runs {"name":"big","config":<same nested value>}` (≈800 KB) → 201; `runs/<anon>/big/config.json` is 82,821,202 bytes. That is also 80x past `MAX_MERGED_FILE` (1 MiB), because create is not a "merge" and is not capped by `check_merge`.
- `GET /api/v1/runs/<anon>/big/config` with no credential → 200 in 0.87 s per request (parsing an 82 MB file), with up to 3000 requests a minute allowed per client.
- After that the project was over quota (`POST …/big/log` → 413), yet `POST /api/v1/runs/big/finish {"summary": <120-deep nested, 62,258-byte body>}` → 200 and `summary.json` is 7,687,106 bytes. Finish is exempt from the storage quota (auth.rs:524), and the r3b/r4b `MAX_MERGED_FILE` check compares on-disk size plus the *compact* merge size (auth.rs:508-516), so a run's first big finish stores about 7.7 MB. Repeat once per run, on a project that is already full: 100 runs (the deploy's cap) is about 770 MB more, past a 200 MB quota.
The test data was deleted afterwards.

Where:
- v1.rs:690-735 `put_board`: `MAX_BOARD` and the quota `grow` use `body.len()`; the file is `serde_json::to_vec_pretty(&b)` (v1.rs:725).
- modgrad-obs/src/lib.rs:438-447 `Run::create_in` writes `config.json` with `to_vec_pretty` (as do lib.rs:549, 575 for config updates and lib.rs:717). auth.rs:528 charges `approx_bytes` = compact `config.to_string().len()` (quota.rs `approx_bytes`, `R::CreateRun`). auth.rs:498-503 applies `check_merge` to Config/Meta/Summary/Finish but not to CreateRun.
- Pretty output indents every element by 2 x depth spaces plus a newline: `[[…100 deep…[1,1,1,…]]]` is about 2 bytes per element sent and about 203 bytes stored.

Attack in plain words: get an anonymous token. PUT two boards and create a couple of runs, each with ~1 MiB of 100-deep nested arrays. The server stores about 80 MB per request against a 2 MiB allowance, and keeps accepting until the next 30 s quota walk. Per anonymous project that is roughly 300 MB (two boards plus two runs). Repeat across the 10 anonymous projects an address may make per hour (600 per hour in total). Then fetch the configs without a credential to keep the server parsing 82 MB files.

Fix: never pretty-print attacker-controlled JSON. Write compact (`serde_json::to_vec`), or the bytes as received, and charge the exact serialized length. Apply `check_merge`'s 64 KiB cap to the CreateRun config and meta. Cap JSON nesting depth (e.g. 16) on boards, configs and summaries.

---
# 07 (suspected, deployment-gated): once the SSH door is exposed through a forwarder, its per-address limits become global

Severity: Medium once exposed (one anonymous client denies the whole door to everyone). Not reachable today: deploy.yaml:144 binds the door to 127.0.0.1.
Status: suspected. The code path is confirmed by reading; whether the deployed forwarder rewrites source addresses was not checked.

Where: ssh.rs serve() keys `MAX_CONNS_PER_IP` (16) on the raw TCP `peer.ip()`, and `auth_publickey` keys `NEW_KEYS_PER_IP` (5/h) on the same address. russh does not parse the PROXY protocol, and the door has no `--trust-proxy` equivalent.

Attack in plain words: if the door is later opened through haproxy (TCP mode) or a port forwarder that rewrites sources (rootlesskit/slirp4netns), every client arrives from the same address. One client then holds 16 idle pre-auth sockets, or connects with 5 throwaway keys, and every other user is refused: no connections, or no first-time keys, for an hour.

Fix: before opening the door, either keep the client's source address end to end (pasta, or host networking for that port) or accept PROXY protocol v2 from configured proxies and key the limits on the address it carries. Add a global new-key ceiling that is separate from the per-address one.

---
# 01 — File/directory quota is byte-only: 0-byte files + deep dirs exhaust inodes and disk off-quota (cross-tenant DoS)

Severity: Medium (confirmed; cross-tenant resource exhaustion on shared storage; High if it exhausts the filesystem's inodes)
Status: confirmed on scratch server (127.0.0.1:18750, --quota-anon-mb 2 --quota-account-mb 5 --quota-runs-per-project 5)

Where:
- crates/modgrad-obs-server/src/files.rs:64-81 `dir_usage` — counts `is_file()` bytes and file count only; directories are pushed on the walk stack but never counted.
- crates/modgrad-obs-server/src/files.rs:249-254 — the run's limits are `MAX_RUN_FILES` (1 GiB of *file bytes*) and `MAX_RUN_FILE_COUNT` (10_000 *files*). No cap on directory count or inodes.
- crates/modgrad-obs-server/src/quota.rs:218-232 `dir_size` (feeds `project_bytes`) — same: file bytes only. So `anon_bytes` / `account_bytes` never see directory or inode cost.
- crates/modgrad-obs-server/src/files.rs:292-294 — an upload is charged `grow = body.len - old`. For a 0-byte body `grow = 0`, so `quota.check` passes and `note` adds 0.
- clean_path allows up to MAX_DEPTH=16 segments (files.rs:99), i.e. 15 fresh directories per upload.

Attack in plain words: an attacker with a free anonymous project token (POST /api/v1/projects) PUTs many **0-byte** files at distinct 15-deep paths:
`PUT /api/v1/runs/<proj>/<run>/files/d0x0/d0x1/.../d0x14/f` (body empty).
Every request returns 200. The byte quota stays at ~0 (files are empty, directories uncounted), so none of `--quota-anon-mb`, `--quota-account-mb` or the 1 GiB per-run cap ever triggers. The only limiter reached is `MAX_RUN_FILE_COUNT` (10_000 files per run); with `--quota-runs-per-project 5` that is 50_000 files and ~750_000 directories per anonymous project, all metered as near-zero bytes. Anonymous projects are rate-limited at 10/IP/h and 600/h total, so the ceiling is large. On the deployed ext4 `/data` each directory is ≥4 KiB → multi-GB of real disk and hundreds of thousands of inodes consumed while the project's reported usage is a few hundred bytes. Exhausting inodes or disk on the shared store degrades or halts every tenant.

Confirmed measurement: 300 PUTs of empty files at depth 15 →
- 4503 directories, 304 files created;
- `find -type f -printf %s | sum` = 228 bytes (what the quota counts);
- all 300 requests returned 200 with `--quota-anon-mb 2` in force.
(Scratch FS is tmpfs, which understates du; the inode/dir count and the zero metered-bytes are the point, and both reproduce regardless of FS.)

Secondary amplification (same root cause): `store()` calls `dir_usage(&base)` — a full recursive walk of the run's `files/` tree — on *every* PUT, inside the per-project `project_lock` (files.rs:248, 289-299). As the tree grows to n directories each PUT costs O(n), so filling a run is O(n²) CPU, serialized under the project lock. The `MAX_RUN_FILE_COUNT` guard that would stop it is computed *from the same walk*, so it does not bound the walk's own cost.

Second path that skips even the file-count cap (confirmed live): `CreateArtifact` → `wandb_artifacts.rs:74-93 record_pending` does `create_dir_all` + `write_meta` directly, never going through `store()`, so neither `MAX_RUN_FILE_COUNT` nor `MAX_RUN_FILES` applies. Each call with a distinct `artifactCollectionName`/`digest` makes 2 fresh directories + one ~257-byte `.artifact.json`, while wandb.rs:580-584 charges only the compact `{description,metadata,aliases}` (~50 B when they are null). Measured on project B: 5 calls → 11 directories and 5 `.artifact.json` files, all 200. At ~50 B charged per call, a 2 MiB anon project admits roughly 40 000 calls → ~80 000 directories and 40 000 files, past the 10 000-file cap that finding's main path relies on. Every pending directory is also re-scanned on each later commit (finding_wb_03).

How it reaches other tenants (not only disk): `quota.project_bytes` (quota.rs:148-158) runs `dir_size` on the calling thread, and in `put_file` (files.rs:294) that is a tokio async worker (the walk-on-async-worker residual, r3b #15, is still open). Once a project holds hundreds of thousands of directories, every quota check in that project, at most every 30 s TTL, is a multi-second walk that stalls an executor worker shared by all tenants.

Minimal fix:
- Meter directories/inodes, not just bytes: in `dir_usage`/`dir_size` add a per-entry floor (e.g. count `max(len, 4096)` for files and a fixed cost per directory), or track an inode/entry count against a cap (e.g. `MAX_RUN_FILE_COUNT` should also bound directories, and `project_bytes` should add a per-entry overhead). A simple, robust choice: charge every stored file and directory a minimum of one filesystem block (4 KiB) in both accounting walks, so a 0-byte file costs ≥4 KiB of quota.
- Optionally cap total directories per run and shrink MAX_DEPTH, and replace the per-PUT full walk with an incrementally maintained (bytes, count) so a PUT is O(1), not O(tree).

---
# 02 — W&B UpsertSweep: quota counts the compact YAML input, disk stores pretty-printed parsed config (~36x; off-quota amplification)

Severity: Medium (confirmed live; storage-quota bypass → disk amplification on shared store; repeatable)
Status: confirmed on scratch server (127.0.0.1:18750, --quota-anon-mb 2), with the lead's `to_vec_pretty` tip

Where:
- crates/modgrad-obs-server/src/wandb_sweep.rs:340-343 — the size that is checked and charged is `sent = {config, description, displayName}`, where `config` is the raw YAML **string**; `check_merge` measures its compact JSON (≤ MAX_MERGE 64 KiB) and `quota.note(&proj, n)` records that compact size.
- crates/modgrad-obs-server/src/wandb_sweep.rs:383 + 319-322 — the sweep object stored is `s["config"] = j` (the **parsed** YAML), and `save` writes it with `serde_json::to_vec_pretty`. Pretty-printing puts every array element on its own line indented by its depth, so a deeply-nested array inflates massively.
- crates/modgrad-obs-server/src/wandb_sweep.rs:195-233 `search_of` validates only `method`, `parameters`, `run_cap`, `early_terminate`; it ignores unknown top-level keys, so a nested blob under any other key (e.g. `x:`) is accepted, stored and pretty-printed without any size/shape bound beyond MAX_CONFIG (64 KiB) on the input and MAX_NEST (32) on depth.

Attack in plain words: with a free anon project token, send
`mutation UpsertSweep` with a valid minimal sweep plus a non-parameter key holding a ~31-deep flow array whose innermost list has tens of thousands of scalars, as a ~60 KB YAML string.
The server returns 200, charges the project ~60 KB of quota, and writes an 854 KB–2.2 MB `.json` on disk. Each call with no `id` mints a new sweep file (`new_id()`), so the attacker repeats; `project_bytes` only re-walks every `TTL` (30 s), so within each window many calls are admitted before the real size is seen.

Confirmed measurements:
- 24 113-byte YAML (depth 30, 12 000 leaves) → stored `wxhphu6g.json` = **854 780 bytes** (~35x).
- 60 113-byte YAML (depth 31, 30 000 leaves) → stored `f91c9d2v.json` = **2 192 849 bytes** (~36x).
- After both calls the anon project (`--quota-anon-mb 2`) held **3 047 629 bytes** of `.wandb-sweeps/` alone — above its 2 MiB limit — because each `quota.note` recorded only the ~24 KB / ~60 KB compact input.

This is the same root cause the lead filed for boards (finding_06), but a distinct code path (sweeps) with its own check/store mismatch. Artifact metadata (`wandb_artifacts.rs:69` `write_meta` → `to_vec_pretty`) does **not** amplify meaningfully: `create_artifact` caps `{description, metadata, aliases}` compact at 64 KiB and `metadata`/`description` are forced to strings (`filter(Value::is_string)`), aliases ≤64 of ≤128 chars, so the stored object is small and flat — checked, found sound.

Also: `create_agent` and `heartbeat` re-`save()` the whole inflated file with `to_vec_pretty` on every call (wandb_sweep.rs:421, 450, 463), and `load()` (:310-317) reads and parses it with no size cap (unlike `read_meta`'s 1 MiB). Each agent call therefore re-parses and rewrites ~2.2 MB. That is serialised by the per-sweep lock, so it mostly costs the attacker's own sweep, but it is CPU and I/O that the quota doesn't count.

Minimal fix: charge/limit the **stored** size, not the input string. After parsing, either (a) store the sweep with `serde_json::to_vec` (compact) instead of `to_vec_pretty` and `note` the actual written length, or (b) `check_merge` against the parsed config's compact serialization and reject unknown top-level keys / bound total node count and array lengths (as the Runs filter does with MAX_FILTER_NODES). Option (a) alone removes the 36x disk amplification; add a parsed-node cap to also bound parse-time memory.

---
# 03: CommitArtifact holds one process-wide mutex for every tenant while it scans a project and parses a manifest of up to 64 MiB

Severity: Low-Medium (cross-tenant serialisation and DoS; confirmed by reading, not run under load)
Status: still open. This is the r1 suspicion ("I did not exercise CommitArtifact while holding the global COMMIT mutex… likely another cross-tenant"). The r1 fix 9150da9 made sweep locks per sweep but did not touch artifacts: `git log -S "static COMMIT"` lists only 0745723, the commit that introduced the lock.

Where:
- crates/modgrad-obs-server/src/wandb_artifacts.rs:37: `static COMMIT: Mutex<()>`, one lock for the whole process.
- wandb_artifacts.rs:125-147 `commit()` takes it and, while holding it:
  - calls `scan(snap, c, proj, coll)` (:96-114), which does a `read_dir` of `artifacts/<coll>` under every run of the caller's project and a `read_meta` (up to 1 MiB read + JSON parse) for every version directory, pending ones included;
  - calls `read_manifest` (:150-157), which reads `wandb_manifest.json` and parses it into a `serde_json::Value`, up to `MAX_MANIFEST` = 64 MiB. Parsed size is several times the file in RAM.
- It runs on the blocking pool (wandb.rs:634 `spawn_blocking`). Every other tenant's `CommitArtifact` waits on the same std mutex, each wait holding a blocking-pool thread.

Attack in plain words: tenant A logs runs with many pending artifact directories (finding_wb_01: `CreateArtifact` with distinct digests is cheap and skips the file cap) and uploads a large `wandb_manifest.json`. A then calls `CommitArtifact` repeatedly. Each call holds the global lock for the whole scan plus the manifest parse. Meanwhile every other tenant's `log_artifact` (CommitArtifact) blocks behind it, and the waiters use up blocking-pool threads. How large a manifest A can upload depends on its quota tier, so the length of each hold is suspected, not measured.

Related (suspected, same parse cost without the lock): `GetArtifactMembershipFileUrls` / `ArtifactMembershipFiles` (wandb_artifacts.rs:283-287) re-read and re-parse the whole manifest on every call, with no cache. Then `contents.as_object().cloned()` copies it, and `want.contains(k)` runs for every key (keys × requested `fileNames`). Tables were capped at 4 MiB for parsing in r1 (files.rs `MAX_TABLE_PARSE`); manifests still parse at up to 64 MiB, at up to 3000 requests a minute per client.

Minimal fix: lock per (project, collection), as sweeps now lock per sweep, so one tenant can't serialise another. Read the manifest and its size totals outside the lock. Cap manifest parsing at a few MiB as tables are (or stream it), and cache the parsed contents per committed version. Turn `fileNames` into a HashSet before filtering.

---
# Round 5: checked and found sound (main reviewer; W&B door + files in sound_wb.md)

Method: read auth.rs, account.rs, portal.rs, http.rs, v1.rs, ssh.rs, h3.rs, mcp_http.rs, quota.rs, webauthn.rs (registration/assertion paths), the bin's flag handling and the deploy config. Live probes ran on a scratch server built from obs-merge HEAD (ports 18701/18702, data under r5/me, deleted afterwards).

## Round-4 fixes re-checked (fc0dd50..92f5a5a)
- c61ff72 HTTP/3 peer address: `ConnectInfo(remote)` is inserted before the router (h3.rs:150), so `rate_layer` keys on the QUIC peer. Sound. Residual: finding 04, where the body is read before the limiter.
- c61ff72 MCP per-caller limits: `with_forwarded_for` writes `X-Real-IP` only from a client_ip filtered to `[0-9a-f.:/]` (modgrad-obs net.rs:104), so there is no header injection. Tool run arguments resolve against index names (`resolve_run`/`resolve_runs`) before any loopback path is built, so there is no CRLF or path injection into the raw HTTP/1.1 loopback client. The loopback calls carry only the caller's bearer, never a session, so /mcp grants nothing beyond the caller's token.
- 61760cf epoch bump after the authorised change: set_visibility, claim, revoke_token and delete_account bump only after their ownership checks pass (revoke_token bumps before `remove`, but after the owner match).
- 61760cf run-cap lock: `project_lock` is held from the count until the create; `exists` is re-read under the lock. No bypass found.
- adf1fd2 account deletion: data is deleted before ownership is dropped. A concurrent writer still defeats it: finding 03.
- 982215d SSH revocation: `ssh_key_routes_to` is checked at channel open and on every ingest write. `token` and `runs` run once per channel, and the channel open is checked. Sound apart from the known open `tail`-in-progress note.
- 92f5a5a overwrite growth / finish cap: the growth arithmetic is sound. The cap compares on-disk size against compact request size, which the pretty-printed writes defeat: finding 06.

## Authorisation and tenancy
- `Auth::check`: a project token covers only `p/…` (the prefix must end at `/`); a run token covers only its own id; tokenless writes need `--dev`. `valid_run_name` refuses empty, `.` and `..` segments and anything outside `[A-Za-z0-9_.-]`, with at most 3 segments.
- Reads: `guard`, `readable`, `readable_run` and `access` (an empty project is Denied). /api/index keeps only `readable_run` ids, so `total` does not count private runs, and `?filter=` cannot reach private or anonymous runs. SSE checks `readable_run` per message and in hello, and re-checks the credential every 10 s.
- `create_project` refuses names known to the token DB, the run snapshot or boards, reserved names and `anon-`; at most 50 per account. `claim` needs a live token or claim for that exact anon project and refuses already-owned projects.
- Boards: the name is one segment; the id comes from the project token, never the body; reads guard `p/name` (the known r4 run-token open item aside).
- Profiles (`/api/v1/u/<handle>`) list only public projects and return no account id.

## Sign-in
- Email: links are bound to the requesting session for linking (409 link_other_session); peek is read-only; consume is single-use and removed before the expiry check.
- SSH login link while signed in: only for a key this account already pasted (409 paste_key_first).
- zafu: the challenge is bound to the session and the origin is checked; the ed25519 signature is verified with ring.
- Passkey login: the challenge is single-use, type/origin/rpIdHash/UP are checked, the signature is verified, and the counter rule is documented. Registration: see finding 01 (a duplicate cred_id is not refused).
- CSRF: Sec-Fetch-Site, else an Origin match, else no cookie allowed. Cookie: HttpOnly, SameSite=Lax, scoped to the --public-url path.
- `client_ip`: forwarded headers are believed only from loopback or `--trust-proxy` peers; IPv6 is keyed by /64.

## Not findings / residual notes
- The SSH door and any future `--h3` port sit behind the deploy's port mapping. If podman's port forwarder rewrites the source address (rootlesskit/slirp4netns), every SSH client shares one `MAX_CONNS_PER_IP` (16) and one `NEW_KEYS_PER_IP` (5/h) bucket, and HTTP/3 peers would fall in `--trust-proxy 10.0.0.0/8` and have their `X-Real-IP` believed. Not checkable from the repo; check `ss`/the logs on the host when the door is opened.
- /api/index across projects stats every public run's metrics.jsonl when there are more than 200, on each unauthenticated call (rate limited to 3000/min per client). Cost grows with the public run count; not measured.
- HTTP/1 slow-body memory pinning is absorbed by nginx's default request buffering on modgrad.com; a self-hosted server with no proxy has it (bodies up to 64 MiB on file PUTs, 3000 requests/min per client).
- A finished run whose project was deleted cannot be re-created by another tenant: the name stays `in_use` (that is part of finding 03's harm, not a separate issue).

## fc0dd50 (web + deploy) re-checked
- `#run=`/`#project=` are filtered by RUN_ID / PROJECT regexes before use (obs/web/src/lib/hash.ts:19-29).
- A failed link peek stops and shows an error; it never falls through to consume (stores/account.ts:97-109).
- `?research=` and `?brain=` go through `sameOrigin()` (logic/research.ts:36, views/LiveChase.tsx:29).
- Every action in deploy.yaml is pinned to a 40-hex commit SHA (lines 29-81).
- The SSH door is published as `-p 127.0.0.1:2222:2222` (deploy.yaml:144), so it is not reachable from outside today (see finding 07).

---
# Round 5 — W&B door + file plane: what was checked and found sound

Scope: wandb.rs, wandb_read.rs, wandb_artifacts.rs, wandb_sweep.rs, files.rs, and their use of auth.rs (cred/check/readable), account.rs (readable_run/project_of), http.rs (guard), quota.rs. Method: full read of all six files + the auth helpers; scratch server on 127.0.0.1:18750 (quota flags set) with single targeted requests (no load tooling). Two findings filed (finding_wb_01 inode/dir quota bypass; finding_wb_02 sweep pretty-print amplification).

## Cross-tenant read — SOUND
- `read_scope` (wandb_read.rs:50-57) forces the project GraphQL variable to equal the token's project; a differing `project` is refused, not answered empty. Confirmed live: project-A token querying `Runs`/`RunFiles` with project=B → 403 "this token reads project … only".
- `may_read` / `readable` (wandb_read.rs:60-77) bind run reads to the token's run/project. The entity variable is recorded only (`meta_patch`/`entity_of`), never used for authz.
- `Cred::Project` prefix check uses a trailing `/` (`id.strip_prefix(p).starts_with('/')`), so project-name prefix confusion (`anon-da` vs `anon-da3d…`) does not grant access. Same guard in `auth.check` for writes.

## Cross-tenant write — SOUND
- `run_id` (wandb.rs:130-147) seg()s the project then calls `auth.check`, which requires the run id to start with the token's project. A project token writing another project → 403. Can't create or write cross-project runs/files/artifacts/sweeps.

## Artifact id forgery / shared blobs — SOUND
- Artifact ids are base64(JSON[run,coll,ty,digest,step]); on every use `art_of` (writes, wandb.rs:560-570) calls `auth.check(run, cred)` and `by_id` (reads, wandb_artifacts.rs:227-238) calls `may_read(c, run)`. Decoded run is never trusted alone. Confirmed live: A forging an ArtifactByID for B's run → 403.
- No shared content-addressed store: an artifact version lives under its **producing run's** own file store (`runs/<run>/files/artifacts/<coll>/<digest16>`). No cross-tenant path exists to read or overwrite another project's blobs. Digest is used only for intra-project dedup and as a dir-name fragment.
- Version numbering (`commit`/`scan`) filters `may_read`, so it only sees the caller's own project.

## Signed URL forgery / reuse — SOUND
- `sig_msg` = `purpose\nrun\npath\nexp\nepoch` under a per-process 32-byte urandom HMAC-SHA256 key (files.rs:138-162). Purpose, full run id (incl. project), path, and per-project epoch are all signed, so a signature does not cross purpose/run/path/project, and `bump_epoch` (revoke/claim/visibility/delete/retention, wired in account.rs) voids outstanding URLs. Upload/download purposes are distinct strings. Epoch-void behaviour has a unit test (files.rs:431-439).

## File-name traversal on upload — SOUND
- `clean_path` (files.rs:91-115) rejects empty/`.`/`..`/leading-dot/`\`/`:`/control components, absolute paths, >512 bytes, >16 depth, and re-checks with `Path::components()==Normal`. `store` additionally canonicalizes base+parent and refuses symlinked components and non-file targets (files.rs:238-246); `get_file` refuses symlinks and anything outside the store (files.rs:329-331). Static handler refuses `under_run_files` and dotfiles (http.rs:540-549). Encoded-segment/`%2F` tricks are moot because the stored path is the decoded value and is clean-checked both when signing and when serving.

## Sweep ids guessable/shared — SOUND
- Sweeps live per-project under `.wandb-sweeps/<proj>/` (a dot-dir, never served). `scope` (wandb_sweep.rs:74-79) requires a `Cred::Project` for *that* project to create/change/read/heartbeat; agent ids are re-scoped through `scope` on every call (`agent_of`). An 8-char id is not a cross-project authority because the directory is project-scoped and the token is checked first.

## Quota on W&B uploads/artifacts/media — SOUND (except finding_wb_01/02)
- W&B file uploads go through `put_file` → `quota.check`/`note` on actual body growth; decoded PNG/table media are re-checked and counted (files.rs:303-310). Artifact description/metadata counted (wandb.rs:581-584). Sweep config counted (but under-counted vs stored size — finding_wb_02).

## Residual / minor (not filed separately)
- `heartbeat` appends to `<sweep>.handed.jsonl` with no quota check at append (wandb_sweep.rs:459); noted in review-r3b. Bounded per sweep by `search.cap` ≤ MAX_RUNS (10 000 lines, ~0.6–1 MB) and the file lives under `.wandb-sweeps/<proj>`, so `project_bytes` catches it on the next walk. Low impact given finding_wb_02 already covers sweep-storage under-counting.
- `media_record` double-counts a media upload (stored as file AND as an ingest record); over-counts quota, safe direction.
