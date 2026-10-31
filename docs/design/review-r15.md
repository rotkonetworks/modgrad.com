# Security review round 15 (2026-10-31)

A fresh review of the server after round 14. Findings are added below as they are confirmed; this file starts with R15-01 and its fix.

## Findings, fixes and status

| finding | fix | status |
|---|---|---|
| R15-01 High, no token: a client that reads the response headers and then stalls holds the read-budget permit (review r14 moved it onto the body, `Hold::bytes`, so it lived until hyper had *sent* the body). nginx proxied `/app/` with `proxy_buffering off`, so nothing drained the body. 8 stalled connections to a public anonymous project's `/api/v1/manifests` (32 MiB each) exhausted `LOAD_BUDGET_BYTES` (256 MiB); every other tenant's read then waited `LOAD_WAIT` (20 s) and got 503, for as long as the attacker liked | the permit bounds building a response, not delivering it; unsent bytes get their own budget; every bounded body has a send deadline; nginx buffers | **Fixed.** See below. |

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

R15-01 fixed. Round 15 continues; further findings below.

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
