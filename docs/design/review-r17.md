# Security review round 17 (2026-11-01)

Target befbd6d (the deployed app.modgrad.com). Eleven findings; all addressed in code, tests and the files under `deploy/app/`. Nothing was applied to a remote host: section "Deploy steps" lists what to run on the CT.

| finding | status |
|---|---|
| R17-01 High: JSON embedded in strings re-parsed with no bounds (file_stream history/summary lines, `filters`, `specs`, `runState`) | **Fixed.** |
| R17-02 High: `/mcp` parsed its 256 KiB body unbounded before the per-client check and held it through a slot wait of up to 60 s | **Fixed.** |
| R17-03 Medium: nothing stops the disk filling (many free anonymous projects) | **Fixed**: free-space floor, `--min-free-gb`, 507. Unit drops `--retention-dry-run`. |
| R17-04 Medium: nginx spools whole responses (128 MiB per connection) | **Fixed** in both nginx files. |
| R17-05 Medium: global `limit rate over 2000/second` in nftables is one bucket for all clients | **Fixed**: removed. |
| R17-06 Low: port 80 redirected API paths (301) | **Fixed**: 308 for the dashboard, 426 for API paths. |
| R17-07 Low: tokenless `POST .../log` is 409 if the run exists, 401 if not | **Fixed.** |
| R17-08 Low: no bind or egress restriction on the app | **Fixed**: `SocketBind*` in the unit, output rules in nftables. |
| R17-09 must-fix: `--mail log` advertised email sign-in and logged the links | **Fixed.** |
| R17-10 Low: `GET` board re-parsed the stored file | **Fixed.** |
| R17-11 Info: `cargo audit` | One advisory remains (`rsa`, no fix exists). |

## R17-01: embedded JSON

`serde_json::from_str` on a string taken out of an already-parsed request has the same amplification R16 closed for bodies: one gzip line (37 KiB on the wire) of `{"x":[{"b":0},{"b":0},...]}` is 8 MiB of text and 1M objects, ~700 MB of tree.

`bounded.rs` gets `parse_embedded(s, max, lim)`: the length is checked against `max` **before anything is built**, then the parse runs under `Limits` (same visitor as R16, so it aborts at the first limit). `parse_embedded_lenient` accepts `NaN`, `Infinity`, `-Infinity` (made `null`, as before): it tries the strict parse and, only on a syntax error, runs a byte scan over the (already size-checked) string that rewrites those tokens outside strings, then parses under the same limits. The scan also fixes a latent bug in the old `lenient()`: an escaped quote (`\"NaN\"`) ended the string state, so `NaN` inside a string after an escaped quote was rewritten.

| `Limits` / max | rows | values | depth | string | tree | text max | used for |
|---|---|---|---|---|---|---|---|
| `EMBEDDED` | 16,384 | 65,536 | 32 | 2 MiB | 12 MiB | 4 MiB (`EMBEDDED_MAX`) | `lenient()`: each file_stream history and summary line; table uploads (`media_record`); `small_json` (config/summary files read back by `raw.rs`) |
| `SMALL` | 256 | 2,048 | 16 | 16 KiB | 1 MiB | 64 KiB (`SMALL_MAX`) | GraphQL `filters`, each history spec, `runState` |
| `MCP` | 64 | 4,096 | 16 | 64 KiB | 2 MiB | n/a | `/mcp` bodies (R17-02) |

Per site:

- `wandb.rs` `lenient()` (history line at `history_records`, summary line in `file_stream`): size check, then `EMBEDDED`. A line over 4 MiB, or over the limits, is skipped like a line that is not JSON (the request still answers 200). This is a behaviour change for a history row of more than 65,536 values or 4 MiB.
- `wandb_read.rs` `filters`: `SMALL`, 400 "filters is too large or too deeply nested"; the 256-node `check_filter` still runs after, on a tree that is already small.
- `wandb_read.rs` `specs`: the array **length is checked against `MAX_SPECS` before any element is parsed**; each spec is a string parsed under `SMALL` (an over-limit spec is dropped, as an unparsable one always was).
- `wandb_sweep.rs` `runState`: `SMALL`.
- `files.rs` `media_record` (table upload body, <= 512 KiB) and `raw.rs` `small_json` (<= 256 KiB file): `parse_one` under `EMBEDDED`. These are request-derived (an uploaded file) and were `serde_json::from_slice`.
- Artifact, sweep-agent and `by_id` ids (`wandb.rs`, `wandb_artifacts.rs`, `wandb_sweep.rs`): a base64url id is decoded into a JSON list; the id is now refused over 4 KiB before decoding (a 4 MiB GraphQL string decoded to a 3 MiB `["","",...]`, a million `String`s).

Grep of the crate for `serde_json::from_str`, `from_slice`, `from_value` (everything else, and why it is safe):

| site | input | why safe |
|---|---|---|
| `wandb.rs` file_stream `StreamBody` | the body | typed (strings, no tree); the body is reserved (`reserve`) and capped at 16 MiB inflated |
| `webauthn.rs:151`, `portal.rs:797` (`clientDataJSON`) | a base64 string from a `PORTAL`-limited body (<= 32 KiB) | typed struct / tiny |
| `http.rs` `from_value` (edges, counts, shape, data), `wire.rs` `from_value` | a `Value` that was built by the bounded parser (`DEV` limits) or a client-side decode | the tree already exists under limits; `from_value` of a typed vector copies at most that |
| `wire.rs:55` | `wire::decode`, used by tests and Rust clients, not by a server route | not request-derived |
| `auth.rs`, `meta.rs`, `account.rs` store loads | the server's own files | written by the server |
| `state.rs:395,401`, `read.rs:412,416`, `live.rs:165,178,246,348`, `wandb_read.rs:158`, `wandb_artifacts.rs:79,181`, `wandb_sweep.rs:64,316` | files the server wrote (rows were validated and bounded at write time; a tail read is 64 KiB; summary/config are capped by `MAX_MERGED_FILE`) | not parsed from a request |
| `ssh.rs:638` | rows listed from the store | server-written |
| `mail.rs` | a JMAP reply from the configured mail server | not a client; off by default |
| `v1.rs:870` (board `GET`) | the stored board | removed (R17-10) |

## R17-02: `/mcp`

`post_mcp` now: (1) the per-client in-flight check (429, nothing held), (2) `bounded::reserve` for the body under `Limits::MCP` (503 when the shared parse budget is full), (3) `parse_limited` under `MCP` (413 over a limit, 400 on syntax), (4) the body bytes dropped, and only then (5) the wait for one of the 8 slots, holding the small parsed message and the reservation (released with the work). A client can have 2 requests in flight, so 2 parsed messages of at most 2 MiB of tree.

## R17-03: disk floor

`quota::DiskFloor`: `statvfs` (`f_bavail * f_frsize`) of the data root, cached 1 s. Below the floor (`--min-free-gb`, default 4, 0 = off) the server answers **507 Insufficient Storage**, body `code: "insufficient_storage"`, "retry in a few minutes", and `Retry-After: 300`, for: `POST /api/v1/projects` (`new_anon_project_named`), portal project creation, every ingest write except `Finish` (`Authed`: run creation, rows, text, samples, config, summary, meta), and everything that calls `Quota::check` (file uploads, W&B artifacts and sweeps, boards). W&B GraphQL maps it to 507 too. Not refused: reads, sign-in and session routes, deletes, and finishing a run (a client can still end its run cleanly). If the volume cannot be asked, nothing is refused. The unit passes `--min-free-gb 4` and no longer passes `--retention-dry-run`: **retention now really deletes** unclaimed anonymous projects with no write for 30 days (hourly), which is also what frees space.

Test: `tests/r17.rs::disk_floor_refuses_new_data_and_keeps_reads` uses the hook `DiskFloor::fake_free` (a tiny fake free size against the 4 GiB floor): project creation, run creation, append and upload are 507 with `Retry-After`, history read and `/auth/methods` and `finish` still 200, raising the fake size resumes writes, floor 0 is off. `free_bytes_asks_the_volume` runs the real `statvfs`.

## R17-04: nginx spooling

Both nginx files (`deploy/app/lxc/app.modgrad.com.nginx`, `deploy/app/nginx/app.modgrad.com.conf`):

- global `proxy_max_temp_file_size` 128m -> **8m**;
- new location `~ ^/api/v1/runs/.+/(files|raw)/` before the SSE location: `proxy_max_temp_file_size 0` (nothing is spooled; nginx reads from the app only as fast as the client takes bytes, and the app's send deadline from r15 drops a stalled reader), `proxy_buffers 8 64k`, `proxy_busy_buffers_size 128k`, `gzip off` so the app's `Content-Length` reaches the client. The location is listed first on purpose: a file named `stream` matched the SSE regex (`runs/.+/stream$`), got `proxy_buffering off` and a 1 h timeout.
- `proxy_temp_path` / `client_body_temp_path` are not set (the paths belong to the CT's nginx build); the README describes bounding them with a small tmpfs.

Validated: `nginx -t` in `docker.io/library/nginx:alpine` for the template as is. The deployed file references `/etc/letsencrypt/...`, which does not exist locally: **a copy with those four lines (`ssl_certificate`, `ssl_certificate_key`, `include options-ssl-nginx.conf`, `ssl_dhparam`) pointed at a self-signed test certificate, an empty include and a generated dhparam** passed `nginx -t`. The diff against the deployed file does not touch the certbot lines. Functionally, with a fake upstream sending a 5 MB `Content-Length` body: the `/files/` and `/raw/` locations returned `Content-Length: 5000000` and the full 5,000,000 bytes, and no file appeared under nginx's cache directory.

## R17-05: nftables

The `tcp dport { 80, 443 } ct state new limit rate over 2000/second drop` rule is removed: it was one bucket for every source, so one flooder used it up and legitimate SYNs were dropped. SYN cookies (kernel default) and nginx/app per-client limits remain. A size-bounded per-source meter (`meter ... { ip saddr timeout 10s limit rate over 200/second burst 400 packets }`, plus the IPv6 /64 form) is in the file as **commented-out** lines: it is only right if the CT sees real client addresses, which should be checked first. The meter lines parse (`nft -c` in `unshare -rn`); this sandbox kernel lacks the `limit`/`nat` modules, so `nft -c` reports "No such file or directory" for the pre-existing `limit rate 50/second` ICMP rule and the `nat` chain as well; those are the only errors on the new file, and none is from the new rules.

## R17-06: port 80

Deployed file, port-80 server (replaces certbot's `if ($host = ...) return 301` and `return 404`): `/api`, `/graphql`, `/files`, `/mcp` -> `426` with "use https://app.modgrad.com ... rotate it" and no redirect; `/llms.txt` -> 426; everything else -> `308 https://app.modgrad.com$request_uri` (a literal host, not `$host`). Checked live against a local nginx: 308 for `/`, `/x?y=1`, `/dashboard`; 426 for the five API paths. Template (behind a terminator): a `map` on `X-Forwarded-Proto:$uri` (only an explicit `http` counts) gives the same answers; 308/426 checked, requests with `https` or no header pass.

Caveat: certbot renews with the nginx plugin, which handles the HTTP-01 challenge itself; after deploying run `certbot renew --dry-run`.

## R17-07: no oracle

`Auth::check`: `Cred::None` is `Unauthorized` unless `--dev` (where the 409 on a protected run stays, it is the documented dev behaviour). Tests: `auth::run_and_project_tokens` (unit) and `tests/r17.rs::tokenless_write_is_401_whether_or_not_the_run_exists` (existing run with its own token vs a name that was never made: both 401). The W&B test that expected 409 for a tokenless `PUT .../files` on an owned run now expects 401.

## R17-08: bind and egress

Unit: `SocketBindAllow=tcp:8790`, `SocketBindAllow=tcp:2222`, `SocketBindDeny=any`. nftables output chain: for `meta skuid 61184-65519` (the DynamicUser range) accept `oif lo`, accept `established,related`, one commented JMAP line (mail host address and port), and `ct state new counter drop`. Checked against what the app does: it listens on 8790 and 2222 only, talks to itself over loopback (`/mcp`), answers inbound connections (established), and makes no other calls; `--h3` is not used (UDP would need a `SocketBindAllow=udp:`). The `counter` makes any blocked attempt visible with `nft list ruleset`.

## R17-09: `--mail log`

`Mailer::delivers()` (false for `LogMailer`). `/auth/methods` reports `email: delivers`; `POST /auth/email` answers `501 email_disabled` "email sign-in is not enabled on this server; sign in with a passkey, zafu or an SSH key" before reading the body or minting a link. `LogMailer::send` logs nothing of the message at any level (only the subject at `debug`; it used to log the link at `info`), and its startup description no longer says links are logged. `tests/r17.rs::log_mail_mode_does_not_offer_email_sign_in` covers both modes (a delivering mailer still gets `email: true` and 202). The web UI already hides the form when `email` is false (`accountMock` has the `noemail` flag).

## R17-10: boards

`GET /api/v1/boards/...` returns the stored bytes with `Content-Type: application/json`; the board was parsed under `Limits::BOARD` and re-serialised when it was written.

## R17-11: dependencies

`cargo update -p ...` within semver. Moved: quinn-proto 0.11.14 -> 0.11.19, rustls 0.23.37 -> 0.23.46, rustls-webpki 0.103.10 -> 0.103.16, time 0.3.41 -> 0.3.55 (with time-core, deranged, num-conv), webpki-roots 1.0.7 -> 1.0.11, crypto-bigint 0.7.5 -> 0.7.10, ctutils 0.4.3 -> 0.4.7; and, for the three "unsound" warnings: anyhow 1.0.102 -> 1.0.104, rand 0.9.2 -> 0.9.5, tokio 1.51.0 -> 1.54.1. `cargo audit` before: 18 vulnerabilities and 4 warnings; after: **1 vulnerability** (RUSTSEC-2023-0071, `rsa` 0.10.0-rc.18 via russh, "no fixed upgrade is available"; the Marvin timing attack is on RSA private-key operations, which the app should not perform: it holds an ed25519 host key and checks users' keys. Not verified beyond that reading of the code). `libc` was added as a direct dependency (it was already in the tree) for `statvfs`.

## Numbers (R17-01, R17-02 replays)

Release build, fresh server per row under `systemd-run --user --scope -p MemoryMax=700M -p MemorySwapMax=0`, run directly, each request from a distinct `X-Real-IP`, one anonymous project token. Peak = the cgroup's `memory.current`. before = befbd6d (the r16 build), after = this branch. Harness: `rp17.py`, `one17.sh`, `matrix17.sh` in the job's `r17fix` directory.

| probe | N | before | after |
|---|---|---|---|
| `file_stream`, one gzip line: ~8 MiB text (20 KB on the wire; 1M `{"b":0}` objects) | 1 / 4 | **killed** (698 / 664 MB) | 200, peak 5 / 25 MB (line over 4 MiB: skipped) |
| `file_stream`, one gzip line of 3 MiB | 1 / 4 | 273 / 674 MB (alive) | 200, peak 15 / 34 MB |
| `filters` string of 3 MiB (3.8 MB body) | 1 / 8 | 284 MB / **killed** (668 MB) | 400, peak 6 / 47 MB |
| `specs`, one spec of 3 MiB of numbers | 1 / 8 | 44 / 119 MB | 200 (spec dropped), 7 / 43 MB |
| `specs`, one spec of 300k nested objects | 1 / 8 | 228 MB / **killed** (692 MB) | 200, 8 / 39 MB |
| `/mcp`, 255 KB body of 32k objects | 16 | 353 MB | 413 x16, peak 6 MB |
| `/mcp`, same | 64 | **killed** (627 MB; 17 answered) | 413 x64, peak 8 MB |

The 47 and 43 MB peaks are the 8 copies of the 3-4 MB request body and the outer GraphQL parse, not the embedded string.

Regression set `r16fix` (9 endpoints x N = 8 / 32 / 64, 1 MiB bodies) under the same cap, after: the same outcomes as the r16 table (413 / 401 / 503 as there; peaks 5-8 MB tokenless, 25 / 43 / 83 MB log-tok, 50 / 113 / 139 MB board-tok, 115 / 273 / 310 MB text-tok at the top, 141 / 172 / 210 MB graphql; every server alive).

## Verification

- `cargo test -j2 -p modgrad-obs-server -p modgrad-obs -p modgrad-obs-format -p modgrad-obs-analysis -p modgrad-obs-store`: all pass (new: `bounded::embedded_strings_are_bounded`, `tests/r17.rs` x4, the changed `auth` unit test).
- W&B conformance `tests/wandb_compat/run.py --modes wandb-online,online,local`: 25/25 in each mode (the SDK sends NaN/Infinity in history).
- Python client tests: 39 passed.

## Behaviour changes

- file_stream history/summary lines over 4 MiB or 65,536 values are skipped (200); `filters`/specs/`runState` over 64 KiB are refused or dropped.
- `/mcp`: a body over the MCP limits is 413 (was parsed whatever its size up to 256 KiB); a bad body is refused after the per-client check, not before.
- 507 + `Retry-After: 300` under 4 GiB free (new flag `--min-free-gb`, `0` = off).
- Tokenless writes are 401 outside `--dev` even when the run exists (was 409).
- `--mail log`: `/auth/methods` `email: false`, `POST /auth/email` 501, no link in any log.
- Retention deletes (the dry-run flag is gone from the unit).
- Port 80: 308 for pages, 426 for API paths.
- nginx: files/raw routes unspooled; other spool 8 MiB, not 128 MiB.

## Deploy steps

Files under `deploy/app/lxc` that changed: `modgrad-app.service`, `app.modgrad.com.nginx`, `nftables.conf` (and `README.md`, documentation only). On the CT (`pct enter 7470`), in this order:

1. **Binary.** Cross-build as before (zig glibc-2.36, `--features jmap`) from this branch, `pct push` it, check sha256, then `install -m 755 modgrad-server /opt/modgrad/bin/modgrad-server.new && mv /opt/modgrad/bin/modgrad-server.new /opt/modgrad/bin/modgrad-server`. Do not restart yet: the new unit and binary go together (the old binary does not know `--min-free-gb`; the new unit would fail to start it).
2. **Unit.** Copy `modgrad-app.service` to `/etc/systemd/system/modgrad-app.service`; `systemctl daemon-reload`; `systemctl restart modgrad-app`; `systemctl status modgrad-app`, `journalctl -u modgrad-app -n 20` (expect `sign-in mail: log (nothing is sent...)`). Retention now deletes: look at `ls /var/lib/modgrad/runs | head` first if unclaimed anonymous projects older than 30 days matter. `systemd-analyze security modgrad-app` for the new score.
3. **nginx.** Copy `app.modgrad.com.nginx` to `/etc/nginx/sites-available/app.modgrad.com` (wherever certbot's current file is; diff it first: only the certbot lines must stay as they are on the CT, in case certbot has rewritten them since), `nginx -t && systemctl reload nginx`. Then `certbot renew --dry-run`. Checks: `curl -sI http://app.modgrad.com/` is 308; `curl -si http://app.modgrad.com/api/v1/projects` is 426 with no `Location`.
4. **nftables.** Copy `nftables.conf` to `/etc/nftables.conf`; `nft -c -f /etc/nftables.conf` (in the CT, where the kernel has the modules), then `nft -f /etc/nftables.conf`. Keep your console open: a mistake in the input chain locks out SSH on 22 (the `pct enter` route from the host is unaffected). Checks: `curl -s https://app.modgrad.com/api/index` works; `ssh ssh.modgrad.com` works; `nft list chain inet filter output` shows the counter on the drop rule at 0 and staying there.
5. Optional: mount small tmpfs for nginx's temp directories (README, "Limits and the data volume").
6. When JMAP is configured: uncomment and fill in the one `meta skuid ... tcp dport 443 ct state new accept` line, `nft -f`, then switch `--mail jmap`.
