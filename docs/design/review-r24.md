# Security review round 24: external identity sign-in and sessions after the r23 fixes (2026-11-01)

Target `obs-merge` at 565c4c5 (r23 fixes 5fe321e server, c38cd74 web + `scripts/obs_ext_browser.py`, f941a3e and
565c4c5 docs). Diff reviewed from c9f368c (`git diff -w -U4`; the repo sets `diff.context 99999`). The diff also
carries 2ecab23 and 95f6203 (obs-format neuron sketch reader, obs-neurons docs). Nothing was deployed. No live
server and no real provider was used.

## Method

Every finding was reproduced by a probe that ran, unless it is marked **suspected**.

* **Server probes**: `tests/r24_probe.rs` in a scratch worktree (`tmp/r24`, detached at 565c4c5, now removed), on
  the `external_id.rs` harness (real router, real broker over a unix socket, fake provider). Kept as
  `tmp/r24-probe.rs` (Q1-Q5).
* **Real browser**: `modgrad-server --listen 127.0.0.1:19341 --public-url http://localhost:19341 --static <tmp/r24
  obs/web/dist, built from 565c4c5>`, `fake_idp` on 19342, headless Chromium 156.0.8078.47 (`--headless=new
  --remote-debugging-port=19340`). The r24 scenarios are kept as `tmp/r24-cdp.py` (stage 1: a claimed
  create-or-link tab, `window.open` copies; stage 2: after a Chromium restart with `--restore-last-session` on the
  same profile).
* **Regression**: `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast`, twice (logs
  `tmp/r24-test1.log`, `tmp/r24-test2.log`); `scripts/obs_ext_browser.py all` with `OBS_CDP_PORT=19340
  OBS_APP=http://localhost:19341` (log `tmp/r24-browser1.log`); `cargo test -p modgrad-obs-format`.

All processes were stopped by PID and the worktree was removed with `git worktree remove`.

The probe files are kept as `tmp/r24-probe.rs` and `tmp/r24-cdp.py` and are not committed. The probes became
regression tests that assert the fixed behaviour, named under each finding's **Fix** line: Q3 became
`a_sign_in_racing_claims_always_ends_the_waiting_login`, and the CDP stages became the `restore` scenario of
`scripts/obs_ext_browser.py`.

Environment note: this machine's Chromium loads policy-installed extensions even into a fresh `--user-data-dir`
(one opened a claude.ai OAuth page in the probe browser). Nothing of the app's reached it. Stage 2 ran with
`--disable-extensions`. Use `--disable-extensions` in the script's run recipe (done in 6e2db6d: the recipe's
Chromium and the `restore` scenario's own both pass it).

## Threat model

Same as r21-r23:
* **Remote web attacker**: makes the victim's browser load URLs and sends links. Cannot read responses, send
  custom headers cross-origin (there is no CORS layer), or set `__Host-` cookies.
* **Holder of a stolen `mg_session`**: stale, or retired by a rotation.
* **Same-browser attacker**: uses a shared or kiosk browser before or after the victim. Can read that browser's
  history and their own tab's storage.
* **Many-address attacker**.
* **Local non-app process on the CT**.

Out of scope: a compromised provider, broker or app binary, the TLS terminator, and browser extensions (an
extension with host access reads the fragment and `sessionStorage` directly).

**What frames the whole round.** Every ticket and nonce route needs the browser's `__Host-mg_ext_pending` cookie
first: `claim`, `pending_of`, `from_pending_tab` and `drop_pending` all start with `pending_id(h)`. That cookie is
HttpOnly, `__Host-`, and `SameSite=Lax`. A ticket or nonce that leaks out of the browser through Referer, a proxy
log, an extension's network log, prerender or a copied URL does nothing anywhere else. Q2 shows this: the right
ticket with an unknown or another browser's pending cookie gets 404. So the leakage questions in focus 1 reduce
to "same browser", and the question for this round is which same-browser paths fall outside the residuals that
§4.4 accepts.

## Findings

Fixes: cdc0653 (server and tests), 6e2db6d (web, browser script); each finding ends with a **Fix** line naming
what changed and its tests. `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast`, run twice: 26
binaries, 268 tests, 0 failed both times (lib 80, `external_id` 44, `portal` 24, `idp_broker` 17). `npm run build`
in `obs/web` passes. `scripts/obs_ext_browser.py all` (Chromium 156, headless, `--disable-extensions`, ports
19350-19353): 48 checks, 0 failed. The three new scenarios (`reload`, `methods_down`, `restore`) were also run
against a build of the web app from before 6e2db6d: 8 checks failed there, among them `restore: Create is not
offered`.

| ID | Severity | Status | Title |
|---|---|---|---|
| R24-01 | Low | confirmed (real browser) | The tab nonce survives a browser restart (session restore). The next person creates the account for someone else's first-time login, with no warning |
| R24-02 | Info | confirmed (probe) | `claim` takes the entry and puts it back. A non-continuation sign-in that lands in that window does not end the waiting login server side |
| R24-03 | Info | confirmed (1 of 2 full runs) | Flaky test `portal.rs` `linking_rule_and_last_cred`: a notice mail races `nth_mail` |
| R24-04 | Info | confirmed (probe + code) | Retired-cookie map: `ssh … login` is not a rotation path (refutes r23's suspicion). A flush needs at least 34 networks in 5 minutes, and its effect is an orphaned session |
| R24-05 | Info | confirmed (code) | The web claims the ticket only after `/auth/methods` succeeds. If that call fails, the tab loses the login and the ticket stays unspent for 2 minutes |
| R24-06 | Info | confirmed (code) | R23-04 landed as "the name, or else the id". The stable id is not shown beside the name, so an ASCII look-alike username still reads as someone else's |

### R24-01 (Low, confirmed): the tab nonce survives a browser restart

**Where**
* `obs/web/src/stores/account.ts:57-71`: the claimed nonce goes to `sessionStorage` (`EXT_TAB_KEY`, `ssSet` in
  `claimExt`).
* `:64`: `useTabNonce(extNonce)` sends it on every API call from that tab.
* The pending cookie is persistent (`Max-Age=600`, `extroutes.rs` `pending_cookie`).

**What** r23 accepted "that tab brought back by a session restore or Ctrl+Shift+T, which restores its
`sessionStorage`" as a residual, marked **suspected**. It is real, and it is the one remaining path that needs no
"left open" tab and shows no warning to the person it harms:
1. The victim's first-time GitHub sign-in reaches the create-or-link screen.
2. The victim closes the browser instead of pressing Cancel. A kiosk is typically restarted, not signed out.
3. The next person starts the browser. "Continue where you left off", or Ctrl+Shift+T after a tab close, restores
   the tab together with its `sessionStorage` and the persistent pending cookie.
4. The next person presses "Create an account".

They now hold a fresh session in an account that the victim's GitHub opens (the R23-01(a) pre-hijack).

**Reproduction** (`tmp/r24-cdp.py`; Chromium 156 headless, same profile, SIGTERM by PID, relaunch with
`--restore-last-session --disable-extensions`):
```
S1 tab A create-or-link: True nonce: Buyy1UUq
S1 leave tab A open; now restart Chromium
  (kill -TERM <chrome pid>; chromium ... --user-data-dir=<same> --restore-last-session)
S2 restored tab nonce: Buyy1UUq | shows create-or-link: True
S2 next person pressed Create; account creds: [['github', 'alice-gh']]
```
Also from stage 1: a same-origin `window.open` *with* an opener copies the nonce into the new tab (`S1
window.open (opener) copy of the nonce: Buyy1UUq same as A: True`). With `noopener` it does not (`None`). The app
opens no same-origin window with an opener; the one `target=_blank` link is `zafu.pro` with `rel="noopener"`. So
this copy needs script running in the tab, which is the "tab left open" case. Ctrl+Shift+T was not driven (CDP has
no "reopen closed tab"). It uses the same `sessionStorage` restore, so it stays **suspected** but very likely.

**Reach**: same browser, within the identity's 10 minutes, after a browser restart or a tab reopen. No warning is
shown: the age line warns the person who adds a login, not the person who creates an account. Low, the same rating
as R23-01. It is inside the documented residual, but it is the warning-free direction, and it is cheap to close.

**Fix** (web only, a few lines): keep the claimed nonce in JS memory only (a module `let`), not `sessionStorage`.
* Session restore, Ctrl+Shift+T, "Duplicate tab" and `window.open` copies then carry nothing.
* What still works:
  * A provider continuation: a full navigation that comes back with a renewed ticket (`renew_ticket`), which the
    returning page claims into memory.
  * A passkey or zafu continuation: in-page, with no reload.
* The cost: reloading the create-or-link screen loses the login, and the person starts again. r22 kept the nonce
  "across its reloads" by choice, so this is the owner's trade.
* If reloads must survive: on `pagehide` with `event.persisted === false`, `navigator.sendBeacon` to a POST form
  of `/api/v1/auth/ext/pending` cancel (DELETE cannot be beaconed). This covers a tab close and most browser
  closes, but a crash or a killed browser still restores.
* Either way, §4.4's residual list should say "confirmed in Chromium 156" instead of "suspected".
* Regression test: `scripts/obs_ext_browser.py` gets a `restore` scenario built on stage 1 and 2 of
  `tmp/r24-cdp.py`. With the fix, the restored tab holds no nonce and shows nothing.

**Fix** (6e2db6d; done, the memory-only option): reloading the create-or-link screen loses the login, and the page
says so.
* Web (`stores/account.ts`): the claimed nonce is a module variable (`tabNonce`), never in `sessionStorage`.
  `sessionStorage['obs-ext-pending']` keeps only `1`, "a login waited in this tab", with no secret. A page that
  loads with that mark and no ticket in its fragment (reloaded, restored, reopened) says "This sign-in was
  interrupted (the page was reloaded or reopened), so nothing was changed. Start it again." It also ends the
  waiting login with `DELETE /api/v1/auth/ext/pending`, which needs only the pending cookie. The message shows on
  the login page and, signed in, on the account page. If the same load carries an `ext_error`, only that is shown.
* Still works: a provider continuation (it comes back with a renewed ticket, which the page claims into memory);
  a passkey or zafu continuation (in-page).
* obs-external-identity.md §4.4: the nonce is in memory only; the session-restore residual is recorded as
  confirmed in Chromium 156 and closed.
* Tests (`scripts/obs_ext_browser.py`; the nonce is now read off the `X-Mg-Ext-Nonce` header of the app's own
  `/api/v1/auth/methods` call, which every page load makes after its claim):
  * `restore`: its own Chromium (own profile, CDP port `OBS_RESTORE_CDP_PORT`, 19313 by default,
    `--disable-extensions`). A first-time GitHub login reaches create-or-link. Chromium is stopped with SIGTERM by
    its PID and started again on the same profile with `--restore-last-session`. The tab comes back and says the
    sign-in was interrupted. It offers no Create. The pre-restart nonce gets 404 from
    `GET /api/v1/auth/ext/pending`, and `create` is 404.
  * `reload`: `location.reload()` on create-or-link. The page holds no nonce, says the sign-in was interrupted,
    and offers no Create. The old nonce gets 404. A later reload is a plain sign-in page.
  * `planted_own` no longer copies Mallory's nonce into `sessionStorage` (there is nothing to copy into). It sends
    the nonce directly, which gets 404.

### R24-02 (Info, confirmed): `claim` takes the entry and puts it back, so a drop can miss

**Where**
* `crates/modgrad-obs-server/src/extroutes.rs:419-434` (`claim`), `:119-128` (`renew_ticket`), `:470-483`
  (`create` on its refusal path): each one `take_challenge_until`, changes the entry, then `restore_challenge`.
* `:150` (`drop_pending`): `peek_challenge` then `take_challenge`.

If the peek or the take runs while another request holds the entry out, it finds nothing, and the restore then
puts the identity back.

**Reproduction** (`r24_q3_a_sign_in_racing_a_claim_may_miss_the_drop`, multi-thread runtime). Each of 200 rounds
runs a claimed pending identity, six same-browser tasks spamming wrong-ticket claims (each a take and a restore),
and an `ssh … login` sign-in carrying only the pending cookie, which is a non-continuation:
```
Q3 200 non-continuation sign-ins racing wrong-ticket claims: pending survived server side 5, response cleared the pending cookie 200
```

**Reach**: none in practice.
* Every non-continuation sign-in's response clears `__Host-mg_ext_pending` in the jar, whether or not the drop
  found the entry. The surviving entry is therefore unreachable from that browser.
* Getting it back means writing an HttpOnly `__Host-` cookie into the jar (devtools). Whoever can do that can
  already plant her own cookie and nonce directly, with no race.
* So the invariant "a non-continuation sign-in ends it" holds for what the browser can reach, but not for the
  server's table.

**Fix** (suggested; optional, small): change the entry in place under one write lock, for example
`Auth::update_challenge(id, |c| …)`. Use it in `claim`, `renew_ticket`, and `create`'s refusal path, so that no
reader ever sees the entry missing. Changing `drop_pending` alone to an unconditional `take` does not help, because
the restore re-inserts the entry.

**Fix** (cdc0653; done): `Auth::update_challenge(id, |c| …)` changes a live challenge in place under one write lock.
`take_challenge_until` and `restore_challenge` are removed.
* `claim` checks and spends the ticket inside it. Two claims still cannot both win.
* `renew_ticket` sets the new ticket inside it.
* `create` no longer takes the entry. It sets the tab nonce aside in place, so a second `create` or `link` finds no
  match. It removes the entry when `finish_core` succeeds. On a refusal (a limit) it puts the nonce back, unless a
  sign-in ended the entry or a continuation renewed it meanwhile.
* The entry is never out of the store, so `drop_pending`'s check always sees it.
* Test (`tests/external_id.rs`): `a_sign_in_racing_claims_always_ends_the_waiting_login` (probe Q3 as an
  assertion). 200 rounds on a multi-thread runtime, each with six tasks spamming wrong-ticket claims while an
  `ssh … login` sign-in carrying only the pending cookie completes. Every response clears the cookie, and in every
  round `GET` with the tab's nonce is 404 afterwards. Against the pre-fix server it fails with 5 of 200 surviving.
  `account_creation_counts_against_the_existing_limits` still covers the refusal path (the identity waits).

### R24-03 (Info, confirmed): flaky regression test

**Where**: `crates/modgrad-obs-server/tests/portal.rs:259-271` (`linking_rule_and_last_cred`) and `:120-123`
(`email_sign_in`).

The zafu link at `:265` sends a "sign-in method added" notice to `me@x.org` off the request
(`portal.rs` `cred_notice`, `spawn_blocking`). The next `signed_in(&t, "you@x.org")` reads `before` from the
mailbox count before that notice lands, so `nth_mail(before)` can return the notice.

**Reproduction**: full run 2 failed it with `left: "me@x.org" right: "you@x.org"` at `portal.rs:123`. Run 1, and 40
isolated reruns, passed. This is pre-existing (it is not in the r23 diff), and it is a harness race, not a product
bug.

**Fix**: make `nth_mail` take the recipient and return the first new mail to it, or wait until the notice has
arrived before reading `before`.

**Fix** (cdc0653; done): `tests/portal.rs` gets `sign_in_mail(t, from, to)`, which waits for the first mail at or
after index `from` that goes to `to` and carries an `#email=` link. A notice never matches it. `email_sign_in`,
`signed_in_raw`, the cookie-attributes test and the account-takeover test use it. `nth_mail` stays only where no
notice can be sent (the rate-limit and expired-link tests). Test: two full `--no-fail-fast` runs, 0 failures.

### R24-04 (Info, confirmed): the retired-cookie map and how fast it can be flushed

* **Not a rotation path** (`r24_q4_ssh_login_cannot_rotate_a_signed_in_session`): an `ssh … login` link for the
  account's own *confirmed* key, consumed while signed in, gives 409 `paste_key_first` and no new cookie
  (`portal.rs:795`). r23 suspected `ssh login` was the unlimited fast path. It is not: a signed-in `ssh login`
  works only once per pasted key.
* **Every rotation path is limited**:
  * zafu, passkey (`passkey_login_options` and `passkey_register_options` both call it) and external re-proofs
    are under `challenge_limit`: 30 per IP and 300 per network (/24, or /48
    for IPv6) per 10 minutes;
  * email has per-address and per-IP limits.
* **Cost of a flush**: `MAX_RETIRED` = 10,000 live entries (300 s each, expired ones dropped first) needs at least
  10,000 rotations within 300 s, which is at least 34 networks at the full rate. The cap and the eviction work
  (unit test `review_r23_retired_cookies_sign_out_and_are_bounded`, which passed).
* **Consequence of a flush**: the only thing lost is the in-flight-sign-out case. A sign-out sent with a cookie that
  rotated in the last 5 minutes answers 204 and clears the jar, but the family stays alive server side, with no
  holder, until its 30-day expiry. That matters only if someone also holds a copy of the *new* cookie, and such a
  thief already has full access.
* **Accept.** No change is needed. The r23 text "suspected to be the fastest path" can be corrected.

**Fix**: none (accepted). This entry corrects review-r23.md R23-06: `ssh … login` is not a rotation path. The cap
stays covered by `account::tests::review_r23_retired_cookies_sign_out_and_are_bounded`.

### R24-05 (Info, confirmed by code): an unclaimed ticket when `/auth/methods` fails

**Where**: `obs/web/src/stores/account.ts:274-276`: `await refreshMethods(); if (!available()) return; await
claimExt();`

`takeExt` has already removed the ticket from the URL. If `/auth/methods` fails (network, 5xx, 429), the ticket is
never claimed.
* The person sees no create-or-link screen and must start again.
* The ticket stays valid for 2 minutes in the history row. That is the "unclaimed ticket" residual's window,
  reached without the attacker having to stop her own page.

Same browser, 2 minutes: Info.

**Fix**: call `claimExt()` before `refreshMethods()` and independently of it, since the claim needs nothing from
`methods`.

**Fix** (6e2db6d; done): `initAccount` claims the ticket right after the dev mock is set up and before
`/auth/methods`, whatever that answers. Test (`scripts/obs_ext_browser.py`): `methods_down` blocks
`*/api/v1/auth/methods*` (CDP `Network.setBlockedURLs`) and runs a first-time GitHub sign-in. The callback's ticket
then claims nothing (404): the page spent it.

### R24-06 (Info, confirmed by code): only the name, or only the id

**Where**: `crates/modgrad-obs-server/src/auth.rs:267, :274` (`username_like`), `:369` (`label`).

r23 recommended showing the stable id (GitHub numeric id, HF `sub`) *beside* the name. What landed shows the name
if it is username-shaped, else the id.
* A username-shaped ASCII look-alike (`aIice-gh`) is still shown as a bare name. The provider's title comes from
  the issuer and cannot be spoofed.
* r23 accepted ASCII homoglyphs. This finding only records that the recommendation was partly taken. Optional:
  render `alice-gh (GitHub id 1234567)` on the add and create screens.

**Fix** (cdc0653, 6e2db6d; done): `CredKind::label` for a provider login is the name beside the stable id,
`alice-gh (GitHub #4242)`. If the name is not username-shaped, or is the subject itself, the label is the id
alone, `GitHub #4242` (`Hugging Face #<sub>`). It is what `GET /ext/pending` returns as `display` and what the
credential list shows. The create-or-link screen reads "No modgrad account uses this GitHub login:
alice-gh (GitHub #4242)." and the account page "Add the GitHub login alice-gh (GitHub #4242) to this account?",
both in `<bdi class="extname">`.
* Tests: `a_look_alike_username_shows_beside_its_own_id` (`aIice-gh` with id 9001: the prompt and, after create,
  the credential list read `aIice-gh (GitHub #9001)`). The r21-r23 name tests now expect the id beside the name or
  alone. In the browser, `legit` checks the `<bdi>` text, the add prompt and the credential labels.

## Checked and sound

Claim-ticket exchange (focus 1):
* **Race**: 4 concurrent claims of one ticket, 60 rounds: exactly one 200 every round (Q1). The take is atomic
  under the store's write lock.
* **CSRF** (Q2):
  * `Sec-Fetch-Site` cross-site → 403 `csrf`; same-site → 403;
  * no fetch metadata and a foreign `Origin` → 403;
  * `GET` → 405.
  * There is no CORS layer, so a cross-origin page cannot send `X-Mg-Ext-Nonce` at all.
* **Binding**: the right ticket with an unknown pending cookie, or with another browser's pending cookie → 404
  `ext_tab`. Neither refusal spends it, and the right pair then claims (Q2).
* **Entropy and brute force**: 32 random bytes (b64url, 43 chars), stored as SHA-256 and compared hash to hash. 200
  wrong tickets neither lock out nor spend the real one (Q2). The general limit of 3000 requests per minute per IP
  applies (Q3 hit it). Guessing is 2^-256 per try. Timing of the hash comparison reveals nothing usable, because
  the attacker would need a preimage.
* **Expiry**: 120 s, `t_until > now` checked in the claim (r23 test `an_unclaimed_ticket_expires`, passed).
* **Leakage before removal**:
  * Referer: the callback sends `no-referrer`, and fragments are never sent.
  * Server and proxy logs: no access log in the app. None of the nginx configs in `deploy/app` (`lxc/app.modgrad.com.nginx`,
    `nginx/app.modgrad.com.conf`, `nginx/modgrad.com-cutover.conf`) sets `log_format`, `access_log` or
    `$sent_http_location`, and the default `combined` format logs the request line only. The callback's
    `code` is in that line, but it is single-use and bound to PKCE plus the `__Host-mg_ext` cookie.
  * Prerender and prefetch: the site has no speculation rules. A prerender of a history URL would only spend a
    ticket in the same browser.
  * bfcache and Back: `replaceState` rewrote the entry. The callback is a 303, so it is not a history entry.
  * In every case the cookie framing above applies.
* **Duplicate tab and `window.open`**: the nonce is copied only with an opener (R24-01 stage 1). It is the same
  browser and the same person, and the R24-01 fix covers it.

"Any non-continuation sign-in ends the waiting login" (focus 2):
* All sign-in routes go through `finish_core`: email and `ssh login` consume, zafu, passkey login and register, the
  callback's known-identity arm, `create` and `link`. A session is issued only there and in the tests.
* `continues` is true only for:
  * `create` and `link`, which spend the identity themselves;
  * `finish` with `from_pending_tab`, which needs the cookie and the tab nonce in a custom header (no CORS, so not
    cross-origin);
  * the callback with `flow.continues == pending_id`, recorded at `start` only for `pending=1` with
    `Sec-Fetch-Site: same-origin`.
* A remote attacker can satisfy none of these, so continuation detection cannot be spoofed off-browser.
* **Nuisance**: a remote attacker *can* end the victim's waiting login by getting the victim to open the attacker's
  own email sign-in link (a login CSRF that also signs the victim into the attacker's account). This is the
  existing email-link class. It ends the waiting login, which is the safe direction, and r23's
  `mallorys_own_login_planted_in_a_tab_shows_nothing` covers it. Cross-site provider starts and cross-site
  sign-outs are refused, so nothing silent remains.
* **Callback continuation whose `pending_for` fails** (`extroutes.rs` known-identity arm):
  * Reachable only if the identity was started from account X, X's cookie then expired without a sign-out, and a
    provider continuation in the same tab signs in as Y.
  * The identity is then neither dropped nor renewed. With the nonce it answers 409 to Y, and Y cannot add it.
  * Only X, signing in again from that tab, can add it, and it is X's own. Sound.
* Failed sign-ins (`ext_taken`, 410 links) do not drop it. That is correct: they are not sign-ins.

Sessions (focus 3):
* **Refresh**: the cookie re-sent by `/me` has exactly the attributes of the issued one (`HttpOnly; SameSite=Lax;
  Path=/; Secure`, the same `set_cookie` helper with the public URL's path) (Q5).
  * It refreshes the live cookie only, once per window, with `Max-Age` capped at the family's end (unit tests,
    passed).
  * `Max-Age` uses `expires`, which `session()` rewrites every 600 s, so it may be up to 10 minutes short. That is
    harmless.
* **Absolute lifetime**: `live()` gates `session`, `session_state`, `rotate_session`, `refresh_cookie` and
  `fresh_for`, and rotation keeps `created`. Nothing re-creates a family's start except a new sign-in.
* **`fresh_for`**: returned only to the session's own `/me`. It tells that session how long it stays fresh, which
  it already knows. No exposure.
* **Retired-cookie sign-out**: it no longer moves the signed-URL epoch (unit test passed). For the cap, see R24-04.

Display names (focus 4):
* `pending` returns `kind.label()`, and the `creds` list uses `c.kind.label()`. Both are username-gated, including
  for stored names.
* Notices and notice mails name only the provider ("a GitHub login"), never the display name (`portal.rs`
  `cred_notice`).
* The web renders `<bdi class="extname">` (browser check passed).
* The feature has never been enabled, so no pre-r23 display names exist in a live store.

Regressions (focus 5):
* Diff c9f368c..565c4c5: server `account.rs`, `auth.rs`, `extid.rs`, `extroutes.rs`, `portal.rs`; web `account.ts`
  (logic and store), `AccountView.tsx`, `LoginView.tsx`, `app.css`.
* Apart from R24-02 and R24-05, no behaviour change found beyond what r23 describes.
* The obs-format neuron sketch reader (2ecab23) is not reached by the server or the web app (no caller outside
  obs-format and its tests). `cargo test -p modgrad-obs-format`: 11 passed.

## Test run

* `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast` at 565c4c5:
  * Run 1: 25 test binaries, 266 passed, 0 failed (lib 80, `external_id` 42, `portal` 24, `idp_broker` 17, …).
  * Run 2: 265 passed, 1 failed (R24-03, the notice-mail race).
  * `linking_rule_and_last_cred` alone, 40 reruns: 0 failures.
* `npm run build` in `obs/web` passes (with `obs/pkg` copied in, as r23 noted).
* `scripts/obs_ext_browser.py all` (Chromium 156, headless, ports 19340-19342): 34 checks, 0 failed. This run had
  the policy-installed extensions loaded. Only the R24-01 stage 2 run used `--disable-extensions`.
* r24 probes: Q1, Q2, Q4 and Q5 pass as asserted. Q3 is the measurement above.

## Verdict

**Ready to enable on the live server once the HF and GitHub apps are registered. Land R24-01 first if possible:
it is web-only, a few lines, and it closes the only path left that harms someone without showing a warning.** No
finding this round reaches beyond the same browser.
* The claim ticket does its job: history rows, copied URLs and planted links carry a spent ticket. Concurrent
  claims cannot both win. A ticket or nonce is useless without the browser's `__Host-` pending cookie.
* "A non-continuation sign-in ends it" holds for everything a browser can reach. R24-02 is a server-table
  imprecision only.
* Sessions have a bounded life, a safe refresh, and a retired map that is bounded and practically unflushable.
* If R24-01 is not fixed, the §4.4 residual stands as written, now confirmed: an abandoned first-time login on a
  shared browser can be created by the next person after a restart or tab reopen within 10 minutes.
  R24-02..06 can follow.

**Check during the first live sign-ins** (one test account per provider, from a normal browser, with
`journalctl -u modgrad-idp-broker -u modgrad-app` open):
1. **Redirect URI**: the authorize URL's `redirect_uri` equals, byte for byte, the one registered at each provider:
   `https://app.modgrad.com/auth/ext/hf/callback` and `…/github/callback`, with no trailing slash and the scheme
   and host from `--public-url`. A mismatch shows up as the provider's error page, not ours.
2. **Hugging Face**:
   * The ID token verifies (`iss`, `aud`, `nonce`, `exp`, and the signature against the live JWKS).
   * `preferred_username` is present, so the create-or-link screen shows the username beside the `sub`, not the
     `sub` alone.
   * The authorization response's `iss`, if HF sends one, matches the configured issuer (RFC 9207 check).
   * The broker's clock is in sync (`timedatectl`), so `exp` and `iat` do not fail.
3. **GitHub**: the stored subject is the numeric `id` from `GET /user`, not the login. In the store's `accounts`
   row, `External.subject` must be digits. No email scope is requested, and no token or email is in the store.
4. **Cookies over the real hops**:
   * `__Host-mg_ext` is set on `start` and sent back on the provider's top-level redirect to the callback
     (`SameSite=Lax` allows a top-level GET).
   * `__Host-mg_ext_pending` is set on the unknown-identity path and cleared after create or link.
   * In devtools, `Path=/` and `Secure`, with no `Domain`.
5. **Fetch metadata**:
   * "Sign in another way" and Confirm from the real SPA send `Sec-Fetch-Site: same-origin` on
     `start?pending=1`, and the return asks to add the login.
   * The same `start` URL pasted into the address bar while signed in is refused (r21).
6. **Ticket hygiene**:
   * After the callback, the address bar shows no `n=`.
   * `POST /api/v1/auth/ext/pending/claim` answers 200 once. A reload of the create-or-link screen says the
     sign-in was interrupted and offers no Create (R24-01 landed).
   * nginx's access log for the callback holds only the request line, with no `Location` and no fragment.
7. **Egress**: the broker reaches only `huggingface.co` and `api.github.com` / `github.com` on 443. The app's UID
   still has no egress (nft counters). Socket peer check: the app logs nothing about a wrong peer uid.
8. **Negative checks on live**:
   * A callback URL replayed in a new tab shows nothing.
   * Cancel ends the waiting login.
   * Signing out ends it.
   * A second account's sign-in in another tab ends it (the waiting login is gone after a reload of the first tab,
     404).
9. **Refresh**: a day later, `/me` sends `Set-Cookie: mg_session=<same value>` once, and the next `/me` sends none.
