# Security review round 20: external identity sign-in (2026-11-01)

Target 51b6251 (slice 1 of `obs-external-identity.md`: 24e8d54, cc0ebf6, 7f6df01, 51b6251; not deployed).
Eight findings; all addressed in code, tests and the files under `deploy/app/lxc/`. Nothing was applied to a
remote host: section "Deploy steps" lists what to run on the CT.

| finding | status |
|---|---|
| R20-01 Medium: `GET /auth/ext/<p>/start` outside the CSRF rule; a cross-site start that comes back with the account's own identity makes a stolen stale cookie fresh | **Fixed.** |
| R20-02 Medium: challenges limited per /64 only; one /48 filled the shared 100k table in 11 s (503 for everyone, 600 s) | **Fixed**: per-network limit. |
| R20-03 Low: broker serves the whole DynamicUser range and gives a worker to a connection before it has sent anything | **Fixed**: read first, then a worker; static app uid 989 in the units and nftables. |
| R20-04 Low: callback spends the flow before comparing the state | **Fixed.** |
| R20-05 Low: GitHub `iss` optional | Logged present/absent; requiring it waits for real callbacks (TODO in code). |
| R20-06 Low: JWKS cached 1 h with no re-read on an unknown `kid`; discovery held its lock across two network calls and did not remember failures | **Fixed.** |
| R20-07 Low: "Confirm it's you" offers no external login; re-proving through "Add with <provider>" threw the pending identity away | **Fixed**: own cookie for the pending identity, own providers listed. |
| Info: `aud` array without an `azp` check | **Fixed.** |

Tests: `cargo test -p modgrad-obs-server` (every suite, including `external_id` 21 and `idp_broker` 14) and
`npm run build` in `obs/web` pass.

## R20-01: cross-site start refreshes a stale session

`start` is a GET, and the CSRF layer skips GETs. A flow whose callback finds the session's own identity goes
through `finish_core`, which marks the session proven (fresh for 10 minutes). Someone with a copy of a stale
cookie sends its owner (signed in at the provider, app already approved) to `/auth/ext/github/start`; the
provider bounces straight back, and the copy is fresh: enough to link the attacker's own GitHub.

`start` now calls `portal::csrf` before anything else (before the limit and the broker round trip): with
`Sec-Fetch-Site`, only `same-origin` and `none` (typed address, bookmark) pass; without it, `Origin` must be
ours, and with neither the request may not carry the session cookie (the existing policy for a POST: curl and
old browsers signed out still work, signed in they are refused). The refusal is the layer's 403 `{code: csrf}`.
The callback is not gated (it arrives `cross-site` from the provider by nature); it is bound to the flow by
the `__Host-` cookie and the state, and an external login started from the app's own page still makes the
session fresh.

Tests (`tests/external_id.rs`): `start_is_refused_cross_site` (cross-site, same-site and header-less-with-cookie
refused with no flow cookie and no redirect; same-origin, none and header-less signed out pass);
`a_stale_cookie_and_a_cross_site_start_cannot_become_fresh` (end to end: backdated session, cross- and same-site
start refused, session still stale, linking a pending GitHub identity answers `reauth`; then a same-origin
Hugging Face start makes it fresh and the link succeeds). The test helper `flow()` now sends
`Sec-Fetch-Site: same-origin` unless told otherwise, as the app's pages do.

## R20-02: one network fills the challenge table

`portal::challenge_limit` (used by passkey register/login options and the zafu challenge) and `start` (which had
its own copy) now check, after `CHALLENGES_PER_IP` (30 per /64 or IPv4 address per 10 minutes), a new
`CHALLENGES_PER_NET` keyed by `client_net` (/48 for IPv6, /24 for IPv4, as `ACCOUNTS_PER_NET`): **300 per 10
minutes**. A challenge lives 5 minutes (10 for an external flow), so one network holds at most 300 entries,
0.3% of the 100,000-entry table; filling it takes 334 networks. A refused address does not use up its network's
budget (the per-address check runs first). The pending identity a callback stores needs a start first, so it
is under the same limit.

Test: `challenges_are_limited_per_network` (10 /64s of one /48 use its 300; an 11th /64 is refused on passkey
options, the zafu challenge and external start alike; another /48 still gets a challenge and a flow; the same
for a /24 on IPv4; and `CHALLENGES_PER_NET * 100 <= max_challenges`).

## R20-03: idle connections disable the broker

`broker::serve` acquired one of 16 workers in the accept loop, before the request was read, and the worker was
held for up to the 25 s call deadline: 20 connections that sent nothing stopped sign-in, and the accept loop
itself waited.

Code: a connection from an allowed uid now first reads its request line under `READ_DEADLINE` (2 s), counted
among at most `READERS` (256) such connections (past that it is closed unread); only a connection that sent its
line waits for one of the `WORKERS` (16). One that sends nothing is closed without a reply after 2 s.
`handle` takes the line already read.

Deploy: the app becomes a static system user, **`modgrad-app`, uid 989** (the broker is 990), instead of a
DynamicUser. `modgrad-app.service`: `User=`/`Group=modgrad-app` in place of `DynamicUser=yes`, `StateDirectory=`
unchanged; `modgrad-idp-broker.service`: `--app-uids 989`; `nftables.conf`: the three active `meta skuid
61184-65519` lines and the commented JMAP line name `989`, comments updated (the r17 egress rule is the same
rule for one uid: loopback, established/related, and `ct state new` dropped). README: "The app's user", with
the `getent` precheck and `useradd`, and the one-time move of the live CT (below).

Test (`tests/idp_broker.rs`): `idle_connections_do_not_block_a_real_request` (20 idle connections, then a real
call is answered within a second; an idle one is closed unanswered after the read deadline).

## R20-04: a stray callback ends a sign-in in progress

`callback` took the flow out of the table, then compared provider and state: a cross-site link to
`/auth/ext/<p>/callback?state=junk` spent the victim's flow, and the failure cleared its cookie. A pending
identity's id (then in the same cookie) was taken too.

Now the flow is **peeked**; a request without a flow, with something other than a flow under the id, or with
another state gets the error redirect **without touching the flow or any cookie** (`not_ours`). With the right
state, the flow is taken (single use; of two racing callbacks one gets it); a right state for the wrong provider
is a mix-up and still spends it.

Two existing assertions changed meaning: in `state_is_checked_and_a_flow_is_single_use`, a bad state used to
spend the flow ("the flow is spent even by a bad state"); it now leaves the flow and its cookie, and the right
state then completes it (the replay after that is still `ext_expired`). `a_callback_for_another_provider_does_not_complete_the_flow`
is unchanged (it uses the flow's real state). New test: `a_stray_callback_does_not_end_a_sign_in_in_progress`
(four junk callbacks, both providers, leave the flow; then it completes; a junk callback leaves a pending
identity too).

## R20-05: GitHub `iss` optional

No behaviour change. On every GitHub callback the broker logs, at info, `github callback: iss present|absent`
(nothing else: no value, no code). The TODO (R20-05) in `idp.rs` says to require it once real callbacks show it
always comes. No test (a log line).

## R20-06: JWKS and discovery caching

* **Unknown `kid`**: before verifying a Hugging Face ID token the broker reads its header's `kid`; if the cached
  JWKS lacks it, it re-reads the JWKS once (from the `jwks_uri` discovery gave) and verifies against that. The
  re-read is rate limited to one per 60 s across all callers (`JWKS_REFETCH_EVERY`), counted from the re-read,
  not from the last discovery: the cache is normally fresh when the first rotated token arrives. A `kid` still
  missing fails as before ("not in the JWKS").
* **Lock**: the cache mutex is held only to read or store. One fetch at a time (`fetching` mutex, single flight):
  a caller that finds the cache stale takes it, checks the cache again (another may have just filled it), fetches
  without the cache lock, stores. Callers with a fresh cache never wait.
* **Failures**: a failed discovery is the answer for `FAILURE_TTL` (5 s) instead of one 20 s fetch per caller.

Tests (fake provider: `rotated_kid`, `header_kid`, `discovery_down`, `discovery_delay_ms` knobs, `jwks_calls`
counter): `a_rotated_key_is_fetched_once_and_unknown_keys_are_rate_limited`;
`discovery_is_fetched_once_for_concurrent_callers_and_failures_are_cached_briefly` (6 concurrent begins against
a slow discovery cause one fetch; 4 begins against a failing one cause one fetch; GitHub unaffected; retried
after 5 s).

## R20-07: re-proving throws the pending identity away

The page told a stale session to "use a method below" to confirm, but "Confirm it's you" listed passkey and
zafu only. An account whose way in is Hugging Face had to use "Add with Hugging Face", a new flow whose start
replaced the cookie holding the pending identity.

Server: the pending identity has its own cookie, `__Host-mg_ext_pending` (same attributes as the flow cookie).
`start` replaces only an old *flow*; the callback clears the flow cookie and, for an unknown identity, sets the
pending cookie (an older pending identity in it is dropped); `pending`/`create`/`link`/`cancel` use it. When a
known identity signs in (or re-proves) while a pending identity waits, the redirect carries `&ext=pending`, so
the page shows "Add the … login" again.

Web (`AccountView.tsx`): "Confirm it's you" lists the account's own Hugging Face / GitHub logins that the server
offers ("Confirm with <provider>"), and the add box points there. `obs/web` has no test runner; `npm run build`
(tsc + vite) is the check, and the server test covers the behaviour.

Test: `confirming_with_the_accounts_own_login_keeps_the_pending_identity` (Hugging Face-only account, stale,
GitHub pending, `reauth`; confirm with Hugging Face: back to `#view=account&ext=pending`, pending cookie
untouched; link succeeds; cancel clears only the pending cookie).

Rolling out: a pending identity created before this build was in the flow cookie; after it, that browser sees
"expired" and starts again (no data is involved; pending identities are in memory and an app restart drops them
anyway).

## Info: `azp`

`verify_id_token`: when `aud` is an array of more than one audience, `azp` must be present and equal the client
id (OIDC Core 3.1.3.7 items 4-5 say "multiple audiences"); a one-element array is one audience and needs no
`azp` (refusing it would break sign-in if a provider sends `aud` as `["<client-id>"]`). An `azp` that is present
must equal the client id whatever `aud` is. Test: `several_audiences_need_azp_to_be_us` (eight `aud`/`azp`
combinations through the fake).

## Deploy steps (not performed)

Build and push the binaries and the web dist as usual (README "Deploy a new build"; the broker binary too). The
static uid needs a one-time move on CT 7470, because the state is a ZFS mount at `/var/lib/private/modgrad`
(DynamicUser's place) with `/var/lib/modgrad` a symlink to it; with a static `User=`, systemd would try to rename
that directory back to `/var/lib/modgrad`, which fails for a mount point. The steps are in
`deploy/app/lxc/README.md`, "Moving the live CT off DynamicUser": `getent` precheck and `useradd` uid 989,
stop and disable the app, `chown -R` the volume, replace the symlink with an empty directory, move the CT mount
point to `/var/lib/modgrad` on the host (`pct set 7470 -mpN …,mp=/var/lib/modgrad`), push the units and
`nftables.conf`, `pct reboot 7470`, then check the mount, the `skuid 989` rules and the process uid before
enabling the app.
