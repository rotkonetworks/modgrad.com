# Security review round 15 (2026-10-31)

A fresh review of the server after round 14. Findings are added below as they are confirmed; this file starts with R15-01 and its fix, then R15-02 to R15-04.

## Findings, fixes and status

| finding | fix | status |
|---|---|---|
| R15-01 High, no token: a client that reads the response headers and then stalls holds the read-budget permit (review r14 moved it onto the body, `Hold::bytes`, so it lived until hyper had *sent* the body). nginx proxied `/app/` with `proxy_buffering off`, so nothing drained the body. 8 stalled connections to a public anonymous project's `/api/v1/manifests` (32 MiB each) exhausted `LOAD_BUDGET_BYTES` (256 MiB); every other tenant's read then waited `LOAD_WAIT` (20 s) and got 503, for as long as the attacker liked | the permit bounds building a response, not delivering it; unsent bytes get their own budget; every bounded body has a send deadline; nginx buffers | **Fixed.** See below. |
| R15-02 High, no token: `get_file` read the whole file (up to 64 MiB) into memory with no budget; even `Range: bytes=0-0` loaded all of it. 12 parallel downloads of one public 64 MiB file were an OOM kill under the 700 MB limit | stream the file from disk in 128 KiB `pread`s (as `raw`), one `Range`, `Content-Length` set | **Fixed.** See below. |
| R15-03 High, free token: `put_file` had axum buffer the whole 64 MiB body before any check, with no concurrency bound; 12 parallel PUTs from one free token were an OOM kill | authorise and check quota from the headers, stream the body to a temp file enforcing length and quota, gate bodies over 1 MiB (2 per client, 4 in the process) | **Fixed.** See below. |
| R15-04 Low: `deadline_layer` exempted a body of unknown size hint even when it carried a `Content-Length` (raw pages, now files): no send deadline, and the connection clock was disarmed | arm the deadline from `Content-Length`; only bodies with no length at all (SSE) stay exempt | **Fixed.** See below. |

### R15-01

What r13 and r14 got right and what they overshot: r12 found reads that held the budget while they waited (fixed by charging as a read grows), r13 found the permit dropped before the JSON was built ("hold it until the response bytes exist"), r14 moved it onto the body ("until sent") so that 48 parallel pages could not outrun the budget. "Until sent" is the part that is wrong: it hands the length of the hold to the client. The permit is a bound on the *work* of building an answer; the bytes of a built answer are a different resource and need a different bound.

1. **Release the permit once the bytes exist.** `Hold::bytes` is gone. `get_manifest` / `list_manifests` drop their permit when the closure ends; the history, metric, frames and samples handlers hold theirs (on `HistoryBlock.hold`) until they have charged the bytes (below) and return.
2. **Bound unsent bytes separately.** `read::IN_FLIGHT_BYTES` = 96 MiB, process-wide. A built body is charged to it (`read::seal`, `seal_within`) and the charge rides on the `Bytes` (`Bytes::from_owner`), so it goes back when hyper drops the body, which covers completion, the deadline, a client that went away, and a panic (Drop). Two shares: bodies of at most 1 MiB (`SMALL_BODY`; they fit a socket's send buffer, so a stalled reader hardly pins one) have 16 MiB, the rest 80 MiB, so a tenant's small answer never waits behind a pile of stalled large ones. What cannot be charged in time gets the existing 503 (`ReadError::Busy`). Order matters, or the wait becomes the new pin: manifests and pages `read::reserve` their bytes (a page 12 MiB, cut to what it used by `Reserved::seal`) *before* they take the read budget, waiting `LOAD_WAIT` while holding nothing; reads that learn their size only once built (history, metric, frames, samples) wait `SEAL_WAIT` (2 s) with the read permit held, because the waiter holds it.
3. **A send deadline on every bounded body** (`serve.rs`). A body-level timer cannot work: hyper polls a body only while the socket takes writes, so on a stalled client the timer never runs (checked: a `Sleep` inside the body did nothing). The deadline therefore sits on the socket. `serve::serve` replaces `axum::serve` in `modgrad-server` (same `ConnectInfo<SocketAddr>`, graceful shutdown on ctrl-c, 5 s drain): each connection's stream is a `Guarded` whose pending writes fail with `TimedOut` once the deadline of the response being sent has passed, and hyper then closes the connection and drops the body. `deadline_layer` (outermost) sets the deadline per response: 30 s plus 1 MiB/s of the body (`SendPolicy::DEFAULT`; an 8 MiB page gets 38 s, a 64 MiB history 94 s), and wraps the body in `Deadlined`, which errors past the deadline, for transports that do poll the body (HTTP/3, `axum::serve` in tests).
4. **SSE and other live streams are exempt**: a response of `content-type: text/event-stream` or of unknown length gets no deadline (and disarms the connection's, for a keep-alive connection that served a bounded one before). They hold no read permit: the stream builds from the live broadcast, takes a `StreamSlot` (a count of streams) and nothing from `LOADS` or the in-flight budget.
5. **nginx** (`deploy/nginx/modgrad.conf`, `deploy/app/nginx/app.modgrad.com.conf`): `proxy_buffering on` with `proxy_buffer_size 16k`, `proxy_buffers 16 256k`, `proxy_busy_buffers_size 512k`, `proxy_max_temp_file_size 128m` for the app routes, so nginx takes a response at upstream speed and absorbs the slow client (memory, then a temp file); `proxy_buffering off` only in the SSE locations. Both files pass `nginx -t`.

Residual, by design: a client that reads at just over 1 MiB/s keeps its response in flight for the whole allowance, so enough of them can still fill the large share (80 MiB) for ~40 s at a time and give other *large* answers 503 after `SEAL_WAIT` / `LOAD_WAIT`. Small answers, the read budget and the server's memory are not touched, and behind nginx the app's body is gone in the time nginx takes to read it. HTTP/3 has its own idle timeout (60 s) and flow control; the deadline there is the `Deadlined` body only.

Files: `read.rs` (in-flight budget, `reserve`/`seal`, `Permit::shrink`, `Hold::bytes` removed), `raw.rs`, `http.rs`, `v1.rs` (callers), `serve.rs` (new), `bin/modgrad-server.rs`, `Cargo.toml` (hyper, hyper-util, http-body: already in the tree), the two nginx files. Test: `tests/send_deadline.rs` (the in-flight budget, its shares and `Reserved::seal`; stalled readers dropped at the deadline with the budget back; a reader that keeps up gets the whole body; an idle event stream stays open).

## Status

R15-01 to R15-04 fixed. Round 15 continues; further findings below.

Regression (same cap, release build; before = the findings build, in r15's own runs): the r13 replay (`replay.py`, 11 scenarios) gives the same outcomes and codes with peaks equal or lower (a 54 MB, b 80, d 332 vs 391, e 215 vs 246, f 100, g 128, h 84, mcp 16, tbl 21, r04 15, r07 108 MB; all survived). The r14 probes: manifests x48 x3 109 MB (113), 130-run LRU 127 MB (122), with 8 listings 254 MB (200), hosted MCP 284 MB (267): all alive, all 200. Tests: `cargo test -p modgrad-obs-server -p modgrad-obs -p modgrad-obs-format -p modgrad-obs-analysis -p modgrad-obs-store` all pass (incl. `send_deadline`). W&B conformance 25/25 in all three modes.

### Replay of R15-01

Release builds, each server under `systemd-run --user --scope -p MemoryMax=700M -p MemorySwapMax=0`, run directly (no nginx). The target is a public anonymous project (8 runs of 4,096 long keys, `/api/v1/manifests?limit=200`, a 7.9 MB page; or one run of 120k rows x 20 keys, a 24 MB history). N tokenless connections send the request, read nothing (`SO_RCVBUF` 2 KiB) and stay; a victim in another project reads `/api/v1/runs/<p>/v/history?keys=loss` every 2 s for 75 s. before = the build of the findings commit, after = the fixed build.

| scenario | before | after |
|---|---|---|
| manifests, 8 stalled | victim 503 on every read (20.0 s each), 8 stalled connections still open at 86 s, peak 135 MB | victim 200 x 38 (0.0 s), stalled connections closed between 30 s and 40 s, peak 111 MB |
| manifests, 64 stalled | victim 503 on every read (20.0 s), 8 still open at the end, peak 128 MB | victim 200 x 38 (worst 0.0 s), all closed by 40 s, peak 140 MB |
| history (24 MB), 8 stalled | victim 200 (this page does not exhaust the budget: 2 of the 8 stayed pinned, the rest were turned away), 2 stalled still open at the end, peak 240 MB | victim 200 x 38, 0 open at the end, peak 239 MB |
| history (24 MB), 64 stalled | victim 200, peak 305 MB | victim 200 x 38, 0 open, peak 303 MB |

(A first version of the fix charged the in-flight bytes while still holding the read permit for the full `LOAD_WAIT`: 64 stalled manifests pages made the victim wait up to 17.1 s, close to the 503. That is the reason for `reserve` before the read budget and for the two shares.)

### R15-02 and R15-03

Replayed against the build of the findings commit (0a17d72) and the fixed build, each server under `systemd-run --user --scope -p MemoryMax=700M -p MemorySwapMax=0`, run directly (no nginx). A public anonymous project holds one 64 MiB file (`big.bin`); N tokenless clients download it (fast = read to the end; stalled = send the request, read nothing, `SO_RCVBUF` 2 KiB, stay for 12 s). Uploads: N threads PUT a 64 MiB body each, all with one free anonymous token. A victim in another project reads `/api/v1/runs/<p>/v/history?keys=loss` every 0.5 s throughout. Peak = the cgroup's `memory.current`, which also counts the page cache of the file being read (reclaimable); 700 MB is the limit.

| scenario | before (0a17d72) | after |
|---|---|---|
| download x12, fast | cgroup killed in 2.9 s (peak 700), victim: connection refused | 12 x 200, peak 108 MB, victim 200 x 5 |
| download x12, stalled | killed (peak 700), victim refused | peak 83 MB, victim 200 x 24 (worst 0.0 s) |
| download x24, fast | killed (700) | 24 x 200, peak 135 MB, victim 200 x 6 (worst 0.05 s) |
| download x24, stalled | killed (700) | peak 96 MB, victim 200 x 24 |
| download x64, fast | killed (700) | 64 x 200, peak 160 MB, victim 200 x 9 (worst 0.19 s) |
| download x64, stalled | killed (700) | peak 134 MB, victim 200 x 24 |
| upload x12 | killed (peak 698), all 12 reset | alive, 2 x 200, 10 refused, peak 141 MB, victim 200 x 5 |
| upload x24 | killed (604) | alive, 2 x 200, 22 refused, peak 141 MB, victim 200 x 5 |
| upload x64 | killed (598) | alive, 2 x 200, 62 refused, peak 146 MB, victim 200 x 5 |

(The refused uploads come from one address, so the per-client limit of 2 applies: they get 429 with `Connection: close`, and a client that is still writing its 64 MiB sees the reset (`BrokenPipe`) before it reads the 429. Behind nginx, which buffers the request, the client gets the 429.)

**R15-02.** `get_file` opens the file (the symlink and canonicalize refusals, the signature and guard logic, and the rule that a missing run answers like an unreadable one are as before; the length is read from the open file, not the path) and returns `raw::pages` over it: one `spawn_blocking` `pread` of 128 KiB per poll, so a response holds a chunk whatever the file's size or the number of downloads. One `Range` is honoured with the raw route's parser (`raw::parse_range`; `raw::resolve_within`, which is `resolve` with the cap as a parameter, here none): 206 with `Content-Range`, 416 with `Content-Range: bytes */<len>`, 400 for a malformed or multiple range. `If-Range` is answered with the whole file (the route has no validator). `Content-Length` is always set, `Accept-Ranges: bytes` added; octet-stream, nosniff, attachment and the CSP sandbox stay (also on the 416).

**R15-03.** `put_file` now takes the body as a `Body`. Order: credential and path (as before, a missing run still answers like an unreadable one), then the declared `Content-Length` (over 64 MiB: 413, a non-number: 400; a chunked body with no length is accepted and bounded as it streams), the project quota at the declared growth, and the run's size and file-count caps at the declared length: all before the first body byte is read. The body then goes to the temp file in 128 KiB pieces, stopping at once on more bytes than declared (400), more than 64 MiB (413) or, for a chunked body, a quota that no longer fits (re-asked every 4 MiB). The size, count and quota checks run again under the project lock with the real length, then the rename: the lock is held for that moment, not for the stream, so a slow upload does not block the project's other writes. A failed upload removes its temp file (`Temp` guard, also on a dropped connection). The media path (`media_record`: PNG at most 1 MiB, table at most 512 KiB, decoded under the existing caps and `BIG_PARSE`) reads the small file back after the write.

**The gate** (`upload.rs`, `gate_layer`, in front of every route): a request that may carry more than 1 MiB (a longer `Content-Length`, or `Transfer-Encoding`) needs a slot before its body is read: 2 per client (`client_ip`, so the /64 for IPv6, and the forwarded address behind a trusted proxy), 4 in the process. A client over its 2 gets 429 at once; a full process makes the request wait 2 s, then 503; both carry `Retry-After: 2` and `Connection: close`, and the body is never read. The slot lives until the handler has answered. The body has a read deadline of 30 s plus the length at 256 KiB/s (a 64 MiB upload gets 286 s), so a trickling client frees its slot.

Routes with a body limit above 1 MiB, and what was done:

| route | limit | now |
|---|---|---|
| `PUT /api/v1/runs/*path` (run files; also what W&B signed upload URLs hit, so W&B file and artifact uploads) | 64 MiB | streamed to disk, nothing buffered; gated |
| `POST /files/:entity/:project/:run/file_stream` | 16 MiB | gated before buffering (the body is `Bytes`, so up to 4 x 16 MiB at once); the gzip case is below |
| `POST /graphql` | 4 MiB | gated above 1 MiB |
| `POST /api/v1/runs/*path` (`/log`, samples, ...), `/api/v1/runs`, `/api/v1/projects`, boards, portal and `/api/runs/*` | axum default 2 MiB | gated above 1 MiB (declared or chunked); at most 2 MiB each below that, the usual log call |
| `POST /mcp` | 256 KiB | below the gate, not touched |
| W&B artifact uploads | go through the signed `PUT` above | as the first row |

A related hole found on the way: the gunzip of a W&B body ran before the parse permit. A gzip body of 16 KB on the wire inflates to the 16 MiB limit, and 64 of them at once were 1 GiB (before: 64 concurrent file_stream bodies killed the capped server, peak 514 MB at the kill; after: 64 x 200, peak 192 MB, alive). `body_of` now takes the `BIG_PARSE` permit (wait at most 10 s, then 503) as soon as the inflated text passes 1 MiB, before inflating the rest.

`deploy/app/run.sh`: the `MEM` comment said "64 MiB x concurrent large uploads, sized for three at once", which assumed a bound the code did not have. It now states the real ones: files stream, at most 4 large bodies are buffered, 2 parsed, reads under 256 MiB and unsent bytes under 96 MiB. 700m stays.

**Residual**, by design: a client that sends a body over 1 MiB slowly holds one of the 4 slots for up to its read deadline (286 s at 64 MiB; 30 s for a 1 MiB body), so a few addresses can keep other tenants' large uploads waiting (they get 503/429 and retry); small bodies, reads and downloads are not touched. The gate sits before authentication on the routes that buffer a body (`Bytes` extractors); the run-file `PUT` is authorised from the headers before its body is read.

### R15-04

`deadline_layer` took `size_hint().exact()` as the only length, so `get_raw` (a `Body::from_stream` with `Content-Length`) and now `get_file` fell into the exempt branch, got no deadline and disarmed the connection clock. The length is now the size hint, or else the `Content-Length` header; only a body with neither (and `text/event-stream`) stays exempt. A raw page of 8 MiB gets 38 s, a 64 MiB file 94 s. Test `tests/send_deadline_raw.rs`: with the deadline at 1 s, readers that stall on a raw page, a ranged raw page and a file download are closed (it fails without the change).

### Tests and regression (R15-02 to R15-04)

New tests: `tests/streamed_files.rs` (download frames never over one chunk, headers, ranges 206/416/400, If-Range, empty file, symlink; upload length shorter and longer than declared, declared over the cap and over the quota refused with no byte read, chunked body stopped at 64 MiB and at the quota, no temp file left, credentials before the read, the media path; the gate: 2 per client, 429 at once, 4 per process, 503 after 2 s, chunked counts as large, slots go back), `tests/file_memory.rs` (16 parallel downloads of 48 MiB raise the process peak by under 32 MiB; 2 parallel 48 MiB uploads likewise), `tests/send_deadline_raw.rs`, and a unit test for the gzip permit in `wandb.rs`. `cargo test -p modgrad-obs-server -p modgrad-obs -p modgrad-obs-format -p modgrad-obs-analysis -p modgrad-obs-store`: all pass.

Regression, same cap, release build: r13 replay (11 scenarios) same outcomes and codes as the findings build (a 65 MB, b 80, d 319, e 198, f 104, g 116, h 93, mcp 17, tbl 16, r04 17, r07 105; all survived). r14 probes: manifests x48 x3 115 MB, 130-run LRU 135 MB (207 with 8 listings), hosted MCP 279 MB: all alive, all 200. R15-01 stalled manifests: N=8 victim 200 x 38, peak 118 MB, 0 stalled connections open at the end; N=64 victim 200 x 38, peak 126 MB, 0 open. W&B conformance (wandb-online, online, local): 25/25 PASS in each mode.

Behaviour changes: a large upload can be answered 429 (more than 2 at once from one client) or 503 (the process is taking 4), both with `Retry-After`, and the connection is closed; a file `PUT` without `Content-Length` is accepted and bounded as it streams; a `GET` of a file answers `Accept-Ranges: bytes` and honours `Range`; the file's `Content-Length` is now sent; a stalled reader of a raw page or a file is closed after 30 s plus 1 MiB/s of the body.
