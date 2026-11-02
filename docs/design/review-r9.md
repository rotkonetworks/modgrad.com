# Security review round 9: small bodies, big allocations; file serving; crash durability (2026-10-31)

Two High (a free anonymous token could abort or exhaust the shared process; one was a crash loop across restarts), one Medium. No cross-tenant read, no stored XSS, nothing corrupted by kill -9. Fixed in aa2f2e4; the tensor crash replayed against the release build is now a 400 and the server stays up; W&B conformance 25/25 in all three modes.

## Status

| finding | status |
|---|---|
| R9-01 High: a tensor's declared shape was multiplied with wrapping arithmetic; a 33 KB log declared a 2 TB array that `downsample` then allocated, aborting the process (and again at every start, from `/api/index`) | fixed: `modgrad_obs::shape_len` (checked) in `array_line` and `array_record` (stored bad records are dropped on read), `downsample` pools a mismatched shape as one flat axis, frames and the wasm side checked too |
| R9-02 High: a 31 KB gzip `file_stream` body parsed into a JSON tree peaked at 545 MB (4 parallel: 2.1 GB); GraphQL and table uploads alike | fixed: `file_stream` deserialises into a typed struct (only `files.*.content` lines, `complete`, `exitcode`; the rest skipped without a tree), 16 MiB after gzip; bodies over 1 MiB (file_stream, GraphQL, table uploads) are parsed two at a time process-wide |
| R9-03 Medium: one stalled SSE reader kept the shared broadcast ring (1024 messages of up to 4 MiB) alive: 26 MB -> 1.1 GB on the same writes | fixed: deltas over 64 KiB are sent as `resync` (the client fetches), ring of 256 |
| R9-04 Info: kill -9 during an upload left `.name.tmp<pid>-<seq>` files counted against quota and the file cap | fixed: swept at startup (this process's own temp files are left alone) |

## Checked and sound (from the report)

PNG variants (palette, 16-bit interlaced, APNG, zTXt/iCCP bombs, 2M IDAT chunks) bounded. Only the W&B door inflates gzip, capped after inflation. r8 key/leaf caps hold. Histogram bins bounded. Limiters per /64 with per-minute sweeps. Handle holds and `proven_cred` hold. File downloads (and signed URLs) are `application/octet-stream`, `nosniff`, `attachment`, `CSP: sandbox`; static fallback refuses run files, dot segments, dotfiles and does not percent-decode; uploaded HTML/SVG/JS is never served inline. HTTP/3: 0-RTT off, peer address real. `#new` makes anonymous projects only. Crash durability: 8 kill -9 cycles under concurrent writes; every JSON and JSONL line parsed after restart, nothing readable by the wrong viewer (temp+rename writes, trimmed JSONL tails, SQLite `synchronous=FULL`; no fsync, so power loss is not covered).

## Residuals carried

As r8, plus: HTTP/3 body cap 2 MiB (uploads above that need HTTP/1.1 or 2); no fsync on run files (power loss).
