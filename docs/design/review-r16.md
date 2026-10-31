# Security review round 16 (2026-11-01)

Target c6e7fb6 (end of round 15). Reviewer verdict on that commit: **NO-SHIP until R16-01 is fixed.**

| finding | fix | status |
|---|---|---|
| R16-01 High, no token: native API bodies went through `parse_body` into a `serde_json::Value` before authorisation and with no parse budget. A body just under 1 MiB (below `upload::gate_layer`'s 1 MiB) of `{"a":1},` rows is ~131k objects, ~150 MB parsed; 8 at once were an OOM kill under the 700 MB limit, via `POST /api/v1/projects`, `/api/v1/runs/x/log` or `/api/v1/auth/email` | authorise before reading or parsing; parse under limits that abort the parse (`bounded.rs`); reserve the rest from a process-wide parse budget | **Fixed.** |
| R16-02 Low: nginx `limit_conn_zone` keyed `$binary_remote_addr` (a /128 for IPv6) while the app keys by /64 (`portal::ip_key`) | key by a `map` over `$binary_remote_addr`: IPv4 whole, IPv6 /64, IPv4-mapped as IPv4 | **Fixed.** |

## R16-01

### Design

1. **Authorise first** (`v1::preauth`, `v1::read_body`). The handlers that took `Bytes` now take the `Body` and read it only after the decision that needs just headers and path:
   - `POST /api/v1/runs/*path` (log, text, samples, finish): `Auth::cred` + `resolve` + `check` + `valid_run_name`, the same calls `Authed` makes later. No valid token for that run: 401/403 and the body is never read or parsed.
   - `POST /api/v1/runs` (create): a live token is required (unless `--dev`); the run name is in the body, so `Authed` still checks the name.
   - `POST /api/v1/projects`: the anonymous-project rate limit (`Portal::anon_open`, a non-counting check of the same windows as `allow_anon`) is asked before the body is read; a caller over it gets 429. The count itself is taken after the body proved good, so a malformed body is not charged, as before.
   - `PUT /api/v1/boards/*name`: the credential was already checked first; the body is now read with the 1 MiB cap and parsed under limits.
   - Portal `/me/*` routes already checked the session (and `csrf_layer` ran as a `route_layer`) before they touched the body.
2. **Bounded parse** (`bounded::parse_limited`). A serde visitor builds the `Value` itself, counting as it goes, and stops at the first limit passed: rows (top-level array, NDJSON lines, or an array one level in such as an envelope's `rows`), values, nesting depth, string length, and an estimated tree size in bytes (an object is ~700 bytes of tree for 8 of text, which the node count alone missed; see numbers). Peak memory is a few MB per parse, independent of the body.

   | `Limits` | rows | values | depth | string | tree | used for |
   |---|---|---|---|---|---|---|
   | `LOG` | 4,096 | 65,536 | 32 | 2 MiB | 12 MiB | log, text-free native bodies, samples, finish, create |
   | `BOARD` | 65,536 | 131,072 | 32 | 1 MiB | 16 MiB | boards |
   | `PORTAL` | 16 | 1,024 | 8 | 32 KiB | 1 MiB | sign-in, account bodies, `POST /projects` |
   | `GRAPHQL` | 65,536 | 262,144 | 64 | 4 MiB | 32 MiB | W&B `/graphql` |
   | `DEV` | 65,536 | 262,144 | 32 | 1 MiB | 16 MiB | the `--dev` `/api/runs/*` routes |

3. **A reservation for what remains** (`bounded::reserve`). A parse takes `min(64 x body, 2 x tree limit)` from a 128 MiB process-wide budget and holds it while the value lives; when it cannot within 2 s the answer is 503. Parses at once wait their turn instead of adding up.
4. **Text bodies** (`POST .../text`) were not JSON but had the same amplification (a 1 MiB body of `a=1` lines is 262k records, ~80 MB). They are now parsed line by line and stored in batches of at most 4,096 records / 65,536 values (`TEXT_BATCH_*`); a line over 8 KiB is not tokenised (counted as unparsed); `unparsed` is a count plus the first 3 lines. The reservation is a flat 8 MiB. Nothing is lost: a 10,000-line body stores 10,000 rows (test).
5. Portal: `body()` parses under `Limits::PORTAL`, and `DefaultBodyLimit` of 64 KiB on the portal router (413 before buffering).

### Route table

| route | before | now |
|---|---|---|
| `POST /api/v1/projects` | `Bytes` (2 MiB) + `Value` parse, then `allow_anon` | rate limit asked first (429 before body), body <= 4 KiB, `PORTAL` limits |
| `POST /api/v1/runs` | `Bytes` + `Value`, token checked later | token required before the body; read <= 2 MiB; `LOG` limits + reservation |
| `POST /api/v1/runs/*path` log / samples / finish | `Bytes` + `Value`, token checked after the parse | `preauth` (401/403) before the read; `LOG` limits + reservation |
| `POST /api/v1/runs/*path` text | `Bytes`, whole body to records | `preauth`; line-by-line, batches, 8 MiB reservation |
| `PUT /api/v1/boards/*name` | cred first, then 1 MiB `Value` | cred first; `BOARD` limits + reservation (depth enforced while parsing) |
| portal `/auth/*` tokenless (email, consume, zafu, passkey, link/peek) | `Bytes` 2 MiB + `Value` before any limit | 64 KiB body cap, `PORTAL` limits (bounded by the limits alone; the rate limits need the body's address/email) |
| portal `/me/*`, `PATCH`/`DELETE /me` | session first, then `Value` | session first (unchanged), then `PORTAL` limits, 64 KiB cap |
| `POST /graphql` (W&B) | key checked first, then an unbudgeted `Value` below 1 MiB | key first; `GRAPHQL` limits + reservation (also above 1 MiB, with `BIG_PARSE`) |
| `POST /files/.../file_stream` (W&B) | typed, `BIG_PARSE` above 1 MiB | reservation added below 1 MiB too |
| `--dev` `POST /api/runs*` | `Json<Value>` | `Lim` extractor: read, reserve, `DEV` limits |
| `PUT .../files`, reads, `/mcp`, SSE, SSH | bounded in r13-r15 | unchanged |

### Replay

Release build, each server under `systemd-run --user --scope -p MemoryMax=700M -p MemorySwapMax=0`, run directly (no nginx), fresh server per row. N concurrent bodies of 1,048,569 bytes of `[{"a":1},...]` (131k rows; text: 1 MiB of `a=1` lines; board: wrapped in an object; graphql: in `variables`), each from a distinct `X-Real-IP`; "tok" = one free anonymous token. Peak = the cgroup's `memory.current`. before = c6e7fb6 (the reviewer's build), after = this commit. Harness: `rp.py`, `one.sh`, `matrix.sh` in the job's `r16fix` directory.

| endpoint | N | before | after |
|---|---|---|---|
| `POST /api/v1/projects` (no token) | 8 / 32 / 64 | **killed** (610 / 700 / 613 MB) | 413 x8; 413; 413; peak 7 / 7 / 5 MB, alive |
| `POST /api/v1/runs/x/log` (no token) | 8 / 32 / 64 | **killed** (633 / 572 / 643) | 401 (no read, no parse); peak 4 / 7 / 6 MB |
| `POST /api/v1/runs/x/log` (token) | 8 / 32 / 64 | **killed** (623 / 700 / 562) | 413 x all; peak 30 / 62 / 110 MB |
| `POST /api/v1/auth/email` | 8 / 32 / 64 | **killed** (597 / 638 / 673) | 413 x all; peak 7 / 9 / 8 MB |
| `PUT /api/v1/boards/b` (no token) | 8 / 32 / 64 | 401, peak 10 / 18 / 15 MB | 401, peak 5 / 7 / 8 MB |
| `PUT /api/v1/boards/b` (token) | 8 / 32 / 64 | **killed** (678 / 700 / 695) | 413 x all; peak 88 / 150 / 184 MB |
| `POST .../text` (token) | 8 / 32 / 64 | alive at 8 (666 MB, 8 x 200), **killed** at 32 / 64 | 8 x 200, peak 118 MB; 30 x 200 + 2 x 503, 418 MB; 16 x 200 + 48 x 503, 318 MB |
| `POST /graphql` (token) | 8 / 32 / 64 | 541 MB alive; **killed** at 32 (700) and 64 (643) | 413 x all; peak 91 / 116 / 195 MB |

Notes. (a) The "after" peaks of the 413 rows are mostly the request bodies themselves (up to 64 x 1 MiB, buffered by the `Bytes` extractor of the portal/graphql routes or read by `read_body`); parse memory is capped by the 128 MiB budget. (b) Text bodies are accepted data: the peak at N=32 is ~14 MB of stored rows per 1 MiB body (262k rows each in one run; N=1 is 18 MB total), not parse overhead; before it was ~80 MB per body. The 503s at N=64 are the parse budget doing its job (a 2 s wait for an 8 MiB share). (c) The unauthenticated rows show some `URLError`s in the harness: the server answers 401/413 and closes the connection without reading the body, so a client still writing sees the reset. Behind nginx (request buffering on) the client gets the status. (d) A first version counted values only (65,536 / 131,072); boards and graphql then peaked at 345-489 MB at N=8-64 because an object costs ~700 bytes of tree; the size estimate (`Limits::bytes`) fixed that.

### Regression

Reviewer's harness (`r16/reg`, copied with ports moved to 19172-19179), same cap, release build of this commit. The harness's own setups posted 35,000-120,000 rows in one body to seed state, which the row limit now refuses; their seeding was changed to batches within the limits (`replay13.py` a/d/e/r07, `replay.py` history), the attacks are unchanged.

| scenario | before (c6e7fb6) | after |
|---|---|---|
| r13 a b d e f g h mcp tbl r04 r07 | 63 / 80 / 314 / 205 / 101 / 143 / 88 / 16 / 15 / 16 / 100 MB, all survived | 23 / 18 / 248 / 159 / 17 / 136 / 90 / 16 / 14 / 15 / 71 MB, all survived, same codes (a 413, d 503 x4, e 200 + 503 x2, h 200 x210, r07 200 x2); b, f post 413 (were 400) |
| r14 manifests x48 x3 / 130-run LRU / + 8 listings / hosted MCP | 112 / 118 / 191 / 272 MB | 148 / 145 / 145 / 291 MB, alive, all 200 |
| r15 file downloads x12 / 24 / 64 fast, stalled; uploads x12 / 24 / 64 | per r15c | 114 / 131 / 163 fast, 85 / 95 / 134 stalled, uploads 140 / 145 / 143 MB; victim 200 throughout; alive |
| r15 stalled manifests N=8 / 64; history N=8 / 64 | 113 / 126; 281 (history 8) | 114 / 127; 236 / 341; victim 200 x38, 0 stalled connections left |

(r14 and r15 peaks vary by ~+-30 MB between runs of the same build with other jobs on the host.)

### Tests

New: `bounded::tests` (7: row, NDJSON, node, depth, string, size-estimate limits; envelope rows; parity with `serde_json` on valid input; a 131k-row body is refused in well under 200 ms; reservations are proportional, capped, 503 when full), `tests/bounded_bodies.rs` (credential checked before the body is read for log / text / samples / finish / create / boards with the stream counting what was pulled, 0 each; a rate-limited `POST /projects` is refused before its body and a malformed one is not charged; the 131k-row body is 413 and the reservation is back at 0; 256 and 4,096 rows accepted, 4,097 refused; NDJSON, envelope, wide row, deep nesting; text in batches stores all 10,000 rows; portal bodies: 64 KiB cap and the row limit on five tokenless routes; boards), `tests/wandb.rs::graphql_bodies_are_parsed_under_limits_after_the_credential`. `cargo test -p modgrad-obs-server -p modgrad-obs -p modgrad-obs-format -p modgrad-obs-analysis -p modgrad-obs-store`: all pass (35 test binaries); the Python client's own tests: 39 passed. W&B conformance (wandb-online, online, local): 25/25 in each mode.

### Behaviour changes

- A native body passing a limit is `413` with the limit named (4,096 rows, 65,536 values, 32 levels, about 12 MiB of tree). The SDK sends 256 rows or fewer; larger one-shot loads must be batched.
- No valid token: `401`/`403` before the body is read (previously after the parse); `POST /api/v1/runs` needs a token even when the body is malformed.
- Over the anonymous-project limit: `429` before the body is read; a malformed body is still not charged.
- Parses that cannot get their reservation within 2 s: `503`.
- Account and sign-in bodies are capped at 64 KiB (`413`), `POST /projects` bodies at 4 KiB.
- Text bodies: a line over 8 KiB counts as unparsed; `unparsed_sample` lines are cut at 2,000 characters; records are stored in batches, and unparsed-event records now interleave with rows in line order.
- Boards keep 1 MiB and depth 32, and are also refused above 131,072 values or ~16 MiB of tree.
- `--dev` routes accept any content type.
- `deploy/app/run.sh`: the `MEM` comment now states the real bounds (parse budget 128 MiB, tree limits); 700m is unchanged.

## R16-02

`deploy/nginx/modgrad.conf` and `deploy/app/nginx/app.modgrad.com.conf`:

```
map $binary_remote_addr $modgrad_client {
    "~(?s)^\x00{10}\xff\xff(?<v4>.{4})$" $v4;     # IPv4-mapped IPv6: the IPv4 address
    "~(?s)^(?<v6net>.{8}).{8}$"           $v6net;  # IPv6: the /64
    default                               $binary_remote_addr;  # IPv4, whole
}
limit_conn_zone $modgrad_client zone=modgrad_app_conn:10m;
```

The text form of `$remote_addr` cannot be cut at the fourth hextet (nginx prints it compressed), so the key comes from the 4- or 16-byte binary address. The mapped case matters: on a dual-stack listener every IPv4 client is `::ffff:a.b.c.d`, whose first 8 bytes are zero, and a plain /64 key would put all of them in one bucket.

Both files pass `nginx -t` (`nginx:alpine`, add-hosts for `modgrad-app` and `modgrad-api`). Behaviour, with nginx in front of a slow scratch backend, `limit_conn` lowered to 3 and the client taken from `X-Forwarded-For` through the config's own real_ip rules:

| case | result (3 per client) |
|---|---|
| IPv4, one address x6 | 3 x 200, 3 x 503 |
| two IPv4 addresses x6 each | 6 x 200, 6 x 503 |
| IPv6, 5 addresses of one /64, 2 connections each | **3 x 200**, 7 x 503 (old key: 10 x 200) |
| two IPv6 /64s x6 each | 6 x 200 (3 each) |
| IPv6 /64 and an IPv4, x6 each | 6 x 200 |
| `::ffff:192.0.2.9` and `192.0.2.9` x4 each | share one key: 3 x 200 |
| `::ffff:192.0.2.10` and `.11` x6 each | separate: 6 x 200 |
| `::5` and `2001::5` x6 each | separate: 6 x 200 |

## Reviewer's ship verdict

c6e7fb6: NO-SHIP until R16-01 is fixed. Resolved by this change: R16-01 (all routes in the table above, replayed at N = 8 / 32 / 64 under the 700 MB cap: the server survives every case) and R16-02. Remaining, by design: request bodies below the gate are still buffered whole before parsing on the portal and W&B routes (up to 64 x 2 MiB from one address behind nginx's 64-connection cap), and accepted text and log data grows the in-memory store until the account quotas apply.
