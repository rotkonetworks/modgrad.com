# Security review round 2 (2026-10-31)

The round-2 reviewer's written report was lost (its output was cut off while writing). Its probe
scripts survived and were re-read and re-checked against the code; findings and fixes:

| severity | finding | fix |
|---|---|---|
| critical | Account takeover by link: an email sign-in link (or an `ssh … login` link) opened in another user's signed-in browser linked the sender's credential to that account; the sender then signed in to it | a57ed32: email links remember the requesting account and link only for it (else 409 `link_other_session`, not used up); ssh links consumed while signed in need `confirm_link` after the fingerprint is shown; regression test `foreign_email_link_does_not_link` |
| high | Without `--public-url`, sign-in links took their host from the request's Host header | a57ed32: real mail delivery refuses to start without `--public-url` |
| high | Sign-in challenge table (bounded) could be filled by one client: everyone's passkey/zafu sign-in fails | caf9550: 30 challenges per address per 10 min |
| high | Accounts from throwaway keys (SSH, zafu, passkey) each got the full free tier | caf9550: auto accounts and accounts without an email get the anonymous allowance per project (`--quota-any-account` to turn off); /me reports it |
| medium | New SSH keys unbounded per client; idle pre-auth SSH sockets could hold every connection slot | caf9550: 5 new keys per address per hour; 16 connections per address |
| checked, sound | nginx overwrites X-Real-IP from haproxy's X-Forwarded-For (trusted private hops only), so per-address limits are not spoofable in production | — |
