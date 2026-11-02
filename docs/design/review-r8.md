# Security review round 8: bypassing round 7, the data plane, name-only strangers (2026-10-31)

Three High findings, all availability: a free anonymous token (or no credential) could abort or exhaust the one shared process. No private data read without a credential, no path traversal. All fixed in d4441d2; checked against a release build with the reviewer's own payloads (the 69-byte PNG, 200 duplicate keys plus 50 unknown, a 5,000-byte key over 2,000 leaves); W&B conformance 25/25 in all three modes.

## Status

| finding | status |
|---|---|
| W8-01 High: a 69-byte PNG claiming 10^6 x 2x10^9 pixels aborted the process (allocation before any size check) | fixed: width x height x samples checked (overflow-safe) before the buffer; replayed: server stays up |
| D8-01 High, no credential: `?keys=loss,loss,…` built a full column per entry (17 MB -> 1.83 GB) | fixed: keys de-duplicated, at most 256 (400 beyond), unknown keys get no column; replayed: +35 MB peak on a 50k-row run |
| W8-02 High: nested history rows copy a long prefix into every leaf (300 KB body -> 212 MB; 5 KB gzip -> 1.5 GB) | fixed: flattened keys at most 256 bytes, rows at most 10,000 leaves, checked before any prefix is copied (v1 answers 400; the W&B door drops the excess, as the SDK cannot be told) |
| A8-01 Medium: a stale cookie minted a 10-year read/write token that survived recovery | fixed: every mint needs a recent sign-in and records the session's proven credential; removing it revokes the token |
| W8-03 Medium-High: a 47 MB manifest re-parsed on every listing (8 reads -> 7.9 GB) | fixed: manifests capped at 8 MiB (~40k files), parsed copies cached by path, size and mtime |
| W8-04 Medium: `fileNames` scanned as a list per file (names x files per request) | fixed: a set, bounded at 10,000 (run files and artifact files) |
| L8-01 Low-Medium: past 100k limiter keys every request scanned the map under one mutex; the scan also reset day-long windows after an hour | fixed: sweeps at most once a minute, each window by its own length (all three limiters) |
| A8-02 Low: two handle changes ended the first hold | fixed: one handle let go per cooling-off period (taking it back is allowed); handle changes need a recent sign-in |
| A8-03 Low: a stale cookie flipped a private project public | fixed: visibility changes need a recent sign-in. Ending sessions, revoking tokens and claiming stay on any session (they only reduce access or add the claimer's own project) |
| A8-04 Low: a session made fresh with credential Z stayed tied to the one that opened it | fixed: the session records the credential last proven; tokens tie to it; removing it ends the session |
| D8-02 Low: 401/403 vs 404 told strangers which run names exist in a private project | fixed: authorisation (or signature check) runs before the run lookup on file GET and PUT |
| D8-03 Low: `?steps=` scanned as a list per array record | fixed: a set, at most 1,000 |
| R8-01 Low: retention's re-check walked directories under the auth write lock | fixed: the walk runs in `spawn_blocking` outside the lock; under it only three directory mtimes are compared |

## Checked and sound (from the report)

No stale cookie becomes fresh without the victim's credentials (live: 403 `reauth` on SSH-key paste, spend mint, zafu link; by reading: email, SSH consume, passkey register, fold). Auto accounts pay the creation limit at their first web session. Client-address chain sound (nginx `real_ip_recursive`, `--trust-proxy`). W&B door scoped to the token's project with no cross-project oracle; `seg`/`clean_path` and symlink refusal hold; signed URLs carry the project epoch, bumped on every visibility, claim, revoke, delete and retention path; signed uploads are quota-checked; sweeps refuse YAML aliases; regex filters bounded. MCP inner calls charged to the caller. SSE re-checks access every 10 s. Index filters private runs before counting. Query stages (roll/diff/rate) run only in the browser on series cut to 4,000 points.

## Residuals carried

Full-run reads; metadata document rebuilt on each write; HTTP/3 bodies read before the rate limit (HTTP/3 off); MCP batch length bounded only by the per-client limit; `npm install` and floating base images in the site build; a failed persist is not rolled back in memory; a private project's existence is visible (401 vs 404, and project creation's 409).
