# Security review round 6: accounts and sign-in (2026-10-31)

No cross-tenant read or write found. The findings are about account lifecycle: making many accounts, recovering from a compromise, weak keys, and what a project token stands for.

## Status

| finding | status |
|---|---|
| 01 account creation not metered (each account gets a free tier) | fixed 4fd35eb: 5 new accounts per address per hour, 300 overall, web sign-in only (the SSH door has its own per-address key limit) |
| 03 removing a credential left the sessions it opened; adding one was silent | fixed 4fd35eb: sessions record the credential that opened them and end with it; the account's email addresses get a notice when a sign-in method is added |
| 05 small-order and non-canonical Ed25519 keys accepted (zafu, EdDSA passkeys) | fixed d2ae01b: libsodium's small-order blocklist (sign bit ignored) and y < p, before every Ed25519 verify; test |
| 06 an unproven pasted SSH key counted as "not the last credential" | fixed d2ae01b: only proven credentials count |
| 02 every project token could stand for its owner's wallet (`whoami`, the model proxy) | fixed 5defa93: a `spend` scope, set only when minting on the web ("may spend credits"); other project tokens get 401 `no_spend`, including once-anonymous tokens after a claim |
| 04 the round-5 passkey fix was a check outside the store lock | fixed 4fd35eb: `sign_in` refuses a passkey whose proven key is not the stored one, under the write lock |
| 07 a deleted account's handle was free at once | fixed 4fd35eb: a released handle (changed or deleted) is held 30 days for its last holder |

Accepted design choices (not findings): sign count 0 always passes (clone detection nominal); user verification not required; every attestation format treated as "none"; zafu relay-phishing resistance rests on the wallet deriving per-site keys (in the zafu spec, not checked in the wallet).

W&B conformance after the fixes: 25/25 in wandb-online, online and local.

## Findings as reported

1. **01, Medium: account creation is not metered.** Every sign-in with a new credential makes an account, and each gets the account free tier; email links are limited per address but zafu keys and passkeys cost nothing to make. Fix: limit new accounts per address and in total, no looser than anonymous projects.
2. **03, Low-Medium, confirmed live: recovering from a compromise doesn't evict the intruder.** Removing a credential leaves the sessions it created working (they slide for 30 days on use). Any session can add a passkey with no recent-sign-in check and no notice; a forged "none" attestation suffices. Fix: record the credential on each session and end those sessions when it is removed; email the account when a credential is added.
3. **05, Low, confirmed live: weak Ed25519 keys accepted** for zafu and EdDSA passkeys. With the identity point as the public key one fixed signature verifies on every challenge: an account anyone can sign in to. Does not reach other people's accounts. Fix: reject small-order and non-canonical keys.
4. **06, Low, confirmed live: an account can end up with no credentials.** `remove_cred` counted an unproven pasted SSH key; the key's real holder later drops the paste (purged after an hour, or at once by `ssh … login`), leaving no way in. Fix: count only proven credentials.
5. **02, Low today, Medium once `server/proxy.mjs` is deployed: every project token can spend money.** `whoami` answered the owner's account for any project token (CI, SSH-door, tokens shared while a project was anonymous); checked live after a claim. Fix: a separate spending scope.
6. **04, Low, code only: the round-5 fix was check-then-act in the handler.** `cred_registered` ran outside the lock and `sign_in` still signed a signed-out caller in to whoever held the presented passkey id without comparing keys. Fix: compare inside `sign_in` under the write lock.
7. **07, Low, code only:** a deleted account's public handle was free immediately, so anyone could take it and impersonate the profile. Fix: a cooling-off period.

## Residuals carried

Full-run reads; metadata document rebuilt on each write; directory walks on async workers; HTTP/3 bodies read before the rate limit (HTTP/3 off on modgrad.com); `npm install` and floating base images in the site build.
