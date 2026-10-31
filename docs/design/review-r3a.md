# Security review round 3A: authentication and sessions (2026-10-31)

Fixes: 192222a (ssh links only prove pasted keys; run tokens read their run only), b65f42e (login-CSRF prompt, session-bound zafu/passkey challenges, Secure cookie by scheme, challenge table, --trust-proxy).


# 01 — SSH `confirm_link` is the one remaining account-takeover path, gated only by a human reading a fingerprint

Severity: MEDIUM (confirmed by design; exploitable with user error)
File: portal.rs:490-503 (ssh_consume), account.rs:178-241 (sign_in links the proven key)

## Threat model
Round 2 closed the silent email-link takeover. The ssh branch was closed only
partway: instead of refusing to link someone else's key to a signed-in account,
it asks the signed-in user to confirm. The confirmation shows a bare
`SHA256:…` fingerprint the victim has no way to recognise as foreign.

## Attack (request X with Y gives Z)
1. Attacker runs `ssh <server> login` from their own key, server prints
   `<public>/login#ssh=<token>`.
2. Attacker sends that URL to a victim ("sign in to see my board").
3. Victim, already signed in, opens it. The SPA POSTs
   `/api/v1/auth/ssh/consume {token}`; server returns
   `409 {code:"confirm_link", fingerprint:"SHA256:…"}` and the web shows
   "add the SSH key SHA256:… to this account?".
4. If the victim clicks yes, the SPA re-POSTs with `confirm_link:true`;
   `consume_ssh_login` + `sign_in(Some(victim), Ssh{verified:true})` adds the
   attacker's key to the victim's account (account.rs:228-231). The attacker
   can now `ssh <server>` / mint tokens as the victim → full takeover.

## Confirmed
- Code path read end to end; `finish(current=Some(victim), Ssh{...})` with
  holder==None, current==Some hits account.rs:228 (push cred to victim).
- The confirm dialog text (stores/account.ts:47, logic/account.ts:98) surfaces
  only the fingerprint, no "this is not one of your keys" signal.

## Minimal fix
This is as far as a confirm dialog can go, but reduce blast radius: on an
`ssh login` link consumed while signed in, require the key to be one *already
added to this account as unconfirmed* (via `POST /me/creds/ssh`) before
`confirm_link` can attach it — i.e. the login link only *confirms* a key the
account itself pasted, never introduces a brand-new key. An unknown key
consumed signed-in should refuse (sign out to make a new account), matching the
email rule "a link only links back to the account that requested it".

# 02 — Login CSRF / silent account substitution via an attacker's magic link

Severity: MEDIUM-LOW (confirmed mechanism; needs victim to click + not notice)
File: portal.rs:367-376 (finish starts a session when signed out),
      email_consume 474-488, ssh_consume 490-503

## Threat model
The round-2 fix stops an attacker's credential being added to the *victim's*
account. The reverse — the victim's *browser* being placed into the
*attacker's* account — is not addressed. Consuming any sign-in secret while
signed out mints a session cookie for whatever account that secret belongs to.

## Attack
1. Attacker obtains their own sign-in link (email link to attacker@…, or
   `ssh login` link for the attacker's key).
2. Attacker gets a signed-out victim to open it (the SPA auto-POSTs the
   fragment token to `/api/v1/auth/email/consume` same-origin → passes CSRF).
3. `finish` sees `current=None`, calls `new_session(attacker_account)` and
   Set-Cookie. The victim is now silently browsing as attacker@….
4. Any run/project/token the victim then creates lands in the attacker's
   account; the attacker later signs in and reads it.

## Confirmed
- Reproduced the signing-in half: consuming a freshly-issued email token
  signed-out returns 200 and `Set-Cookie: mg_session=…`. The account the cookie
  names is the link's account, not the browser's prior state.
- CSRF layer does not help: the SPA's own same-origin POST is exactly what
  carries the token, so the request is "legitimate" from the server's view.

## Notes / minimal fix
Inherent to magic links, but mitigable: the SPA already knows the prior account
(/auth/methods). After a signed-out consume that *switches* identity, require
an explicit "you are now signing in as <label>" confirmation rather than
auto-navigating to the account view with only a toast (logic/account.ts:73-78).
Server-side, nothing can distinguish it; this is a client-UX hardening.

# 03 — A single run token grants READ of the entire private project

Severity: LOW-MEDIUM (confirmed; authorization over-grant, borders part B)
File: account.rs:461-473 (readable), portal.rs:267-277 (access)

## Threat model
A run token (`obsr_…`) is documented as "writes to that run only" (auth.rs:7-8).
For reads, `readable` treats `Cred::Run(r)` as covering the whole project when
`project_of(r) == project`.

## Attack
Holder of one run's token for private project `p` (e.g. a token handed to a CI
job for `p/run-42`) can read every other run in `p`:
`GET /api/v1/runs/p/secret-run/history` with
`Authorization: Bearer <run token for p/run-42>` → `readable("p", Run("p/run-42"))`
returns `Allowed`, so the guard passes and sibling private runs are served.

## Confirmed
- Static: account.rs:461-465 `Cred::Run(r) => project_of(r) == project`, then
  line 466 returns `Access::Allowed`. No narrowing to the token's own run on the
  read path.

## Minimal fix
On the read side, a run token should authorise only its own run, not the
project: in `readable`, for `Cred::Run(r)` require `r == run being read`
(thread the run id through) or simply return `Denied`/`SignedOut` for run
tokens at project granularity, matching the documented write scope.

# 04 — zafu verify links to a signed-in account with no confirmation (defense-in-depth gap)

Severity: LOW (not currently exploitable; inconsistent with the ssh/email rule)
File: portal.rs:528-551 (zafu_verify), account.rs:432-449 (challenge not bound)

## Observation
Email links are bound to the requesting account; ssh links need `confirm_link`.
zafu has neither: the challenge is stored unbound to any session
(`put_challenge(text, Challenge::Zafu)`), and `zafu_verify` calls
`finish(session(...))`, so a valid (challenge, signature, pubkey) tuple POSTed
from a signed-in session links that zafu key to the current account with no
confirmation.

## Why it is not exploitable today
The signature must be produced live by the holder's wallet for *this* origin's
challenge, and the POST must be same-origin (CSRF layer + SameSite=Lax cookie).
An attacker cannot make the victim's wallet sign, and cannot POST their own
signed tuple from the victim's cookie cross-site. So the only key that can be
linked is one whose wallet the submitter controls — their own.

## Risk
The entire protection is the CSRF layer. If `csrf`/SameSite ever regressed,
zafu becomes a one-request linking vector (attacker signs their own challenge,
rides the victim's cookie). The ssh branch was given an explicit confirm for
exactly this reason; zafu relies on CSRF alone.

## Minimal fix
Bind the zafu challenge to the requesting session (store the account in
`Challenge::Zafu { requested_by }`) and, when consumed while signed in by a
different/absent requester, require the same confirm step as ssh.

# 05 — Passkey register: a signed-out (account=None) challenge is consumable by any signed-in session; user handle is ignored

Severity: LOW (consistency; not a cross-account takeover)
File: portal.rs:572-617 (register options/verify)

## Observation
`passkey_register_options` stores `Challenge::PasskeyRegister{account, user}`
where `account = session()` (None if signed out) and `user` is either the
account id or a fresh id. `passkey_register_verify` accepts the challenge when
`account.is_none() || account == me`. So a challenge minted while signed out
can be redeemed by *any* later signed-in session, and the credential is linked
to `me` (the current session), not to the `user` handle baked into the options.

## Why it is not a takeover
Registration mints a fresh key on whoever's authenticator runs
`navigator.credentials.create()`; the resulting credential belongs to the
submitter's own device and links to the submitter's own session. There is no
way to bind an attacker-chosen passkey to a victim's account this way.

## Residual issues
- The WebAuthn `user.id` shown at ceremony time (a throwaway acct id when signed
  out) does not match the account the key ends up on, so the authenticator
  stores a user handle that never identifies the real account — confusing for
  credential managers.
- `account.is_none()` acceptance means a pre-fetched options blob is not pinned
  to the session that fetched it.

## Minimal fix
When a session exists at verify time, require the stored `account` to equal it
(drop the `is_none()` escape unless the verify is also signed out). Set the
WebAuthn `user.id` to the account the key will actually attach to.

# 06 — Session cookie `Secure` depends on an https `--public-url`, not on the actual scheme

Severity: LOW (deployment-dependent)
File: portal.rs:225-227 (secure), 239-243 (set_cookie)

## Observation
`secure()` returns true only when `--public-url` starts with `https://`. Behind
a TLS-terminating proxy where the operator did not set `--public-url` (origin
then derived from Host/X-Forwarded-*), the `mg_session` cookie is issued without
`Secure` even though the browser reached the site over https. Confirmed live:
with no `--public-url` the Set-Cookie is `HttpOnly; SameSite=Lax; Path=/;
Max-Age=…` with no `Secure`.

## Risk
A session cookie without `Secure` can leak over an accidental http request to
the same host (e.g. a mixed-content asset or a user typing http://). HttpOnly +
SameSite=Lax limit this, but Secure is the intended control.

## Minimal fix
Also treat `X-Forwarded-Proto: https` (from a trusted local proxy, as
`client_ip` already does) as grounds to set `Secure`, or document that
`--public-url https://…` is mandatory in any TLS deployment (it is already
required for mail, so this is close to enforced).

# 07 — Challenge table exhaustion returns 503 and blocks all sign-ins (DoS)

Severity: LOW (availability; needs distributed source)
File: account.rs:432-444 (put_challenge, max_challenges), portal.rs:60-62,510-516

## Observation
zafu/passkey challenges share one bounded in-memory map
(`max_challenges = 10_000`, `challenge_ttl = 300s`). When full, `put_challenge`
returns `AccountError::Busy` → `503` for every new zafu/passkey ceremony. The
per-IP limit (`CHALLENGES_PER_IP = 30 / 600s`) caps a single address but not the
aggregate: ~2000 IPs issuing 30 challenges each within a 5-minute TTL window
fill the table and lock out passkey/zafu sign-in for everyone until entries age
out.

## Confirmed
Static: `put_challenge` prunes expired then returns `Busy` if still ≥ max;
challenge_limit uses only the per-IP window, no global admission beyond the map
cap.

## Minimal fix
Raise the cap and/or evict oldest instead of refusing, and keep a small
per-account/global reserve so a flood of anonymous ceremonies cannot starve
signed-in linking. Email sign-in (separate path) is unaffected, so this is a
partial outage, not total.

# 08 — X-Forwarded-For/X-Real-IP trusted from any private-range peer → rate-limit evasion

Severity: LOW (deployment-dependent)
File: portal.rs:310-328 (local_proxy, client_ip)

## Observation
`client_ip` trusts `X-Real-IP`/`X-Forwarded-For` whenever the TCP peer is
loopback, RFC1918/ULA private, or link-local. In a deployment where the server
is reachable by other hosts on the same private/container network (not only the
intended reverse proxy), any such host can set `X-Forwarded-For: <random>` and
rotate the value to defeat every per-IP limit: email sends
(`email_per_ip`), anonymous project creation (`ANON_PER_IP_HOUR`), passkey/zafu
challenge limits, and SSH new-key limits all key off `client_ip`.

## Confirmed
Static + existing test (portal.rs:937-947): a peer of `10.89.0.7` or `[fd00::7]`
causes the forwarded value to be used verbatim.

## Minimal fix
Trust forwarded headers only from an explicitly configured proxy address/CIDR
(or only loopback), not from the whole private-range space; or have the proxy
strip client-supplied XFF and append the real peer.
