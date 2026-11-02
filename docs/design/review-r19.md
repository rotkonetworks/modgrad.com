# Security review round 19: confirmation on the deployed build (2026-11-01)

Against 38d2e79 (live at app.modgrad.com), with the round-18 convention (amplification; live verdict at
`MemoryMax=6G CPUQuota=800%`; reference verdict at 700 MB).

## Verdict

**Nothing above Low at either cap.** The R18-01 fix held against wide lines, the histogram path (26 KB gzip ->
15 MB, ~573x on the wire, bounded at 321 MB live / 318 MB reference, refused 400), the summary file, duplicate and
200k ignored file keys, non-string content and gzip at the 16 MiB inflate cap. The "bounded parse, then unbounded
expansion" pattern is capped on every ingest path (file_stream, v1 log/samples/text/finish, boards, graphql
mutations, `/mcp`, sweeps, artifact manifests, SSH stdin, the read-side history merge). Regression: r13 replay,
r16fix, r17fix and the r18 probe all reproduce their fixed outcomes; no harness broken. Live: TLS valid, HSTS,
nosniff, COEP/CORP, port-80 308 for pages and 426 for the API, a small W&B push reads back. No cross-tenant read
or write.

## Product items raised

1. "No web dashboard live": not a defect. A client that does not ask for HTML (curl) gets the plain-text agent
   guide on `/` by content negotiation (`Vary: Accept`); browsers get the dashboard (checked in Chromium).
2. W&B refusals were opaque ("request refused (400)") when a push hit the 4,096-key or 512-bin caps, a quota or
   the disk floor. **Fixed**: client-actionable refusals now carry the reason to the SDK (state validation, auth,
   bad-request and teaching errors, at most 400 characters); storage and server errors stay generic, so no path or
   internal detail leaks (test `refusals_say_why`).
