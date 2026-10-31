# Security review round 7: bypassing round 6, render paths, retention (2026-10-31)

Nothing above Medium; no cross-tenant read or write. Two round-6 fixes were bypassable (the global account-creation window, the credential notice). All fixed in 35d7d51; W&B conformance 25/25 in all three modes after.

## Status

| finding | status |
|---|---|
| R7-01 Medium, confirmed: 300 accounts from 60 /64s filled the global window and closed sign-up for everyone | fixed: no global window; 5 per address (/64) and 20 per IPv6 /48 or IPv4 /24 per hour |
| R7-02 Low, confirmed: the SSH door made accounts outside the limit (and counted IPv6 per address) | fixed: the door counts new keys per /64; an SSH-made (auto) account pays the account limit at its first web session |
| R7-03 Low-Medium, confirmed: remove the email first and the notice is silent; a spend token minted with a stolen cookie survives recovery | fixed: adding/removing a sign-in method, pasting an SSH key, minting a spending token and deleting the account need a credential proven in the session in the last 10 minutes; notices on add and remove, the removed address included, no user labels; spending tokens record the minting session's credential and are revoked with it |
| R7-04 Low, confirmed: one account held 400 handles by cycling | fixed: one held handle per account; 5 handle changes a day |
| R7-05 Low, confirmed: board-only anonymous projects never expired; idleness not re-checked | fixed: retention lists runs/, boards/ and sweeps; idleness re-checked under the store lock before tokens go |
| R7-06a Low, suspected: pasted-key race in the SSH door | fixed: unconfirmed holder re-checked under the write lock |
| R7-06b Low, suspected: SSH door accepted weak Ed25519 keys | fixed: `ed25519_key_ok` before accepting |
| R7-06c Low, suspected: sessions from before r6 (no credential) survived credential removal | fixed: removing any credential ends the account's sessions with none recorded |

## Checked and sound (from the report)

All signed-out web sign-ins go through the creation gate; forwarded headers trusted only from loopback or `--trust-proxy`; the only production session is opened with its credential; weak-key check on both COSE paths and zafu; every non-web token defaults to `spend: false`, `whoami` refuses expired tokens; notices reach only proven addresses. Web app: no `innerHTML`/`srcdoc`/`javascript:`, palette-only colours, `validBoard` constrains panel fields, ResearchView same-origin and sanitised, handle and board names checked on both sides, no shared board/ledger/profile can make a viewer's browser issue an authenticated write (`#new` is an anonymous, cookie-less POST). meta.rs: one transaction per save with `synchronous=FULL` (a failed persist leaves the in-memory change until restart). Retention vs claim: closed by the ownership check under the lock.

## Residuals carried

Full-run reads; metadata document rebuilt on each write; directory walks on async workers; HTTP/3 bodies read before the rate limit (HTTP/3 off); `npm install` and floating base images in the site build; a failed persist is not rolled back in memory.
