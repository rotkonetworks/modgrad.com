# Security review round 27: the r26 fixes (2026-11-01)

Target `obs-merge` at c31456d (a6da91a server, ecd3bd3 web + `scripts/obs_ext_browser.py`, c31456d docs). Diff
reviewed: 42f3343..c31456d (`extid.rs` ACT_TTL, `extroutes.rs` stale/renew_ticket/continued/pending_of,
`portal.rs` finish, `auth.rs` PortalConfig; `account.ts` endExtOnLeavingPortal/extStale, `PortalBits.tsx` ExtUsed,
LoginView/AccountView). Nothing deployed; no live server, no real provider.

## Method

* Scratch worktree `tmp/r27` (detached at c31456d, own target dir; gitignored `obs/pkg` copied in so the web build
  type-checks), removed at the end. `obs-merge` not modified.
* Server probes Q1-Q3 appended to `tests/external_id.rs` in the scratch tree only, after both regression runs;
  kept as `tmp/r27-probe.rs`, output `tmp/r27-probe.log`.
* Real browser: `modgrad-server` 19401, `fake_idp` 19402, headless Chromium 156.0.8078.47
  (`--headless=new --disable-extensions --remote-debugging-port=19400`), launcher `tmp/r27-run/up.sh`. Regression
  script on one fresh root/profile, probes C1-C3 (`tmp/r27-cdp.py`, log `tmp/r27-cdp.log`) on another fresh pair.
  The first probe pass had C2/C3 invalid (C1 left the GitHub login linked); the second pass, fresh root/profile, with
  C1 undoing its link, is the one cited. All processes stopped by PID.

## Findings

Fixes: 94ddc49 (server and tests), 8529dbe (web, browser script), 578202a (design doc §4.4, deploy README
checklist item 5, this file), and a follow-up commit after the self-check (below). Each finding ends with a **Fix** line naming what was done and its tests.

| ID | Severity | Status | Title |
|---|---|---|---|
| R27-01 | Low | confirmed (server test + Chromium), fixed | A provider continuation needs no tab nonce: another tab of the same browser takes a waiting login (also after its tab was closed) and restarts its act window |
| R27-02 | Info | by reading, fixed | The act window runs on the wall clock |
| R27-03 | Info | confirmed, not changed | `ext_stale` leaves the dead pending cookie set (harmless) |
| R27-04 | Info | confirmed / by reading, fixed | endExtOnLeavingPortal: no missed transition found; in-app reload race; pre-claim gap as documented |
| R27-05 | Info | confirmed, documented | The age line counts from the callback, not from the last continuation |

### R27-01 (Low, confirmed): the provider continuation is bound to the browser, not to the tab

**Where**: `extroutes.rs` `start` (`continues` = `pending=1` + `Sec-Fetch-Site: same-origin` + a live pending
cookie; no nonce; it is a navigation and cannot carry one), callback known-identity arm → `renew_ticket`
(blanks `p.tab`, new ticket, `p.fresh = now`, checks only `!stale`). Compare `continued()` for passkey/zafu/email,
which requires `nonce_matches`.

**What**: §4.4 says the provider continuation counts "only when that flow was started from the tab", and the
residual is "in the tab still showing that screen". The server cannot tell the tab: any page of the origin in the
same browser that makes one same-origin navigation to `/auth/ext/<p>/start?next=account&pending=1` (devtools
console: confirmed, C1; a bookmarklet or a `javascript:` URL typed in the omnibox: suspected, not probed; the app itself renders that link only with a
nonce, and r23 found no attacker-controlled same-origin link) gets a fresh ticket, a new nonce in its own tab, and
the victim's tab nonce dies. Closing the victim's tab sends nothing (by design: no `pagehide` DELETE), so the
login survives the close until its act window.

**Repro**:
* Server (`r27_q2_a_provider_continuation_needs_no_nonce`, cookie only, no nonce):
  ```
  Q2 round 0 (t=2s after callback): cookie-only pending=1 continuation -> https://app.example.test/#view=account&ext=pending ticket: true
  Q2   victim tab's old nonce: 404 Not Found ; new tab's nonce: 200 OK "victim-gh (GitHub #9001)"
  Q2   link from the new tab into Mallory's account: 200 OK ; Mallory's creds: 2
  ```
* Chromium (C1): victim's first-time GitHub sign-in waits, victim closes the tab; Mallory opens a new tab of the
  app (no nonce, no Create shown), `location.assign('/auth/ext/hf/start?next=account&pending=1')`, signs in with
  her own Hugging Face account. (The log's `Sec-Fetch-Site: [None]` is a CDP artefact: `Network.requestWillBeSent`
  does not carry the browser-added `Sec-Fetch-*` headers. The server records `continues` only for `same-origin`; a
  `none` start is ignored, `an_unrelated_sign_in_is_not_told_of_a_login_waiting_in_the_browser`.)
  ```
  C1 Mallory's new tab: nonce: None | text has Create: False
  C1 landed: http://localhost:19401/#view=account | new nonce: True | prompt: True
  C1 victim's old nonce now: 404
  C1 Mallory's creds after Add: [['huggingface', 'alice (Hugging Face #hf-sub-1)'], ['github', 'alice-gh (GitHub #4242)']]
  ```
* Window restart without the nonce (`r27_q2b_…`, act 1 s, entry 4 s): renewals at 0.7 s intervals keep it live to
  3.5 s; at 4.2 s the entry has expired (no ticket). So the 10-minute entry life caps it.

**Reach**: same browser, within 3 minutes of the victim's last action (`renew_ticket` refuses a stale entry), a
deliberate script-initiated navigation, and a modgrad account with a provider login. Impact as the accepted
residual: the victim's provider login is added to Mallory's account (the victim's later "Sign in with GitHub"
opens Mallory's account). What is new against the residual as worded: the victim's tab need not be open (closed
tab), and the act window restarts without the nonce (bounded by the 10-minute entry). It stays inside the class
bound §4.4 states ("the act window bounds whatever path is still unfound to 3 minutes after the person last acted
on it"), which is why it is Low and not more.

Variant (by reading): a login started signed in from account X, then Mallory's nonce-less `pending=1`
continuation into her own account: `finish_core(continues=true)` does not drop it, `pending_for` gives 409, no
hint. The entry survives her sign-in, unrenewed (harmless; the window ends it). Same root cause.

**Fix** (either):
1. Bind the start to the tab: the page first calls an API with the nonce header (e.g. `POST
   /api/v1/auth/ext/pending/continue`) that returns a short-lived one-use continuation token kept on the entry;
   `start` records `continues` only for `pending=<that token>`. Also covers the variant. Test: Q2 inverted
   (cookie-only `pending=1` gives no hint and ends nothing extra; the token route needs the nonce); `legit`,
   `leave board` stay green.
2. Or record it: §4.4's residual becomes "someone using the same browser within the act window after the original
   user's last action, in the tab showing that screen, or (with a script-initiated same-origin navigation) from
   any tab of the app, even after that tab was closed"; and the invariant text drops "from the tab" for the
   provider continuation ("from this site's own page in this browser").

**Fix** (94ddc49 server, 8529dbe web; done, option 1): the provider continuation is bound to the tab.
* Server: `POST /api/v1/auth/ext/pending/continue` (`extroutes::continue_token`; behind the portal's CSRF
  layer) takes the tab nonce in `X-Mg-Ext-Nonce` through `pending_of` (no nonce or a wrong one: the one 404
  `ext_tab`; past the act window: 410 `ext_stale`; started from another account's session: 409) and answers
  `{token}` (`no-store`): 32 random bytes, kept on the pending identity as `ExtPending.cont` = (hash, until),
  one use, `extid::CONT_TTL` = 60 s (`PortalConfig::ext_cont_ttl`), a newer one replacing an unspent one. It is
  stored with `update_challenge`, the nonce and the window checked again under that lock (`pending_of` only
  peeks). The tab's nonce is untouched. No `need_fresh`: the account page's "Confirm it's you" from a stale
  session is exactly this path. `start` counts a flow as a continuation only for `pending=<token>` with
  `Sec-Fetch-Site: same-origin` and the pending cookie: `spend_cont` checks and spends the token in place (two
  starts with one token: one wins) and sets `ExtPending.bound` to its hash; the flow records `continues =
  (pending id, hash)`. The callback treats the sign-in as the continuation only if the cookie's entry is still
  bound to that hash (peek, before `finish_core`); `renew_ticket` checks the binding again under the lock and
  clears it (once), together with any token the old nonce was given that no start spent (follow-up), and if it no longer holds (a race with a newer continuation) the sign-in ends the login
  like any other (`drop_pending`, cookie cleared). `pending=1`, a made-up, spent, expired or another login's
  token: a plain start, whose sign-in ends the waiting login (R23-01). This also closes the variant (a
  nonce-less continuation into another account no longer keeps the entry).
* Web: `extStartURL` no longer appends anything. `ExternalButton`, in the tab holding a waiting login
  (`extContinues()`), handles a plain left click: `extContinueTo` asks for the token (`api.extContinue`, the
  nonce in the header), then `location.assign(start?next=…&pending=<token>)`; a second click while it is on its
  way does nothing (it would replace the token under the first navigation). Past the window the server's
  `ext_stale` message is shown and nothing starts; if the nonce no longer finds the login, a plain start. A
  modified or middle click (new tab or window) follows the plain link, i.e. another tab.
* Docs: §4.4 states the token, its route, its life and binding, that `pending=1` is a plain start, adds the
  r27 case to the history paragraph, and drops "closed tab" from the residual (another tab, open or opened
  later, cannot continue it). README checklist item 5 checks the token request and a typed `pending=1`.

Tests:
* `tests/external_id.rs` `another_tab_without_the_nonce_cannot_continue_or_renew_the_waiting_login` (Q2
  inverted): the victim's GitHub login waits, the tab is closed; the other tab's `continue` with no nonce, a
  wrong one or the spent ticket answers 404 `ext_tab` and no token; the victim's nonce still reads the login;
  the other tab's `start?next=account&pending=1` with Mallory's own Hugging Face lands on `#view=account` with
  no hint and no ticket, clears the pending cookie, the victim's nonce is 404, link 404, Mallory's account
  unchanged, no account holds the GitHub login. A made-up token whose flow comes back first ends the login,
  and the victim's token minted meanwhile then continues nothing. Undisturbed, the victim's token continuation
  renews it (old nonce 404) and Add succeeds.
* `a_continuation_token_is_one_use_short_lived_and_bound_to_its_login` (`ext_cont_ttl` 1 s, `ext_act_ttl`
  2 s): a second start with one token is plain (pending cookie cleared); a token used after 1.2 s is plain; a
  token of an older login does not continue the newer one; past the window `continue` answers 410 `ext_stale`
  to the tab (404 without the nonce) and the login ends; a cross-site `continue` is 403 `csrf`.
* The provider-continuation tests of r20-r26 (`a_stale_cookie_and_a_cross_site_start_cannot_become_fresh`,
  `confirming_with_the_accounts_own_login_keeps_the_pending_identity`,
  `proving_a_credential_again_rotates_the_session_and_ends_the_old_cookie`,
  `sign_in_another_way_with_a_provider_still_adds_the_waiting_login`,
  `a_continuation_from_its_tab_restarts_the_window_only_while_it_is_live`) now start with the token (helper
  `cont`); the last one takes the token at once and lets the window run out during the provider round trip
  (still `ext_error=ext_stale`, no ticket).
* `scripts/obs_ext_browser.py othertab` (the r27 C1 chain, Chromium 156): `legit_signin_hf`; the victim's
  first-time GitHub login waits, the tab is closed; a new tab of the app holds no nonce and no Create, its
  `continue` is 404, the victim's nonce still 200; `location.assign('/auth/ext/hf/start?next=account&pending=1')`
  and the same with a made-up 43-character token, signed in with the account's Hugging Face: lands on
  `#view=account`, no nonce, no "Add the GitHub login", the victim's nonce 404, credentials Hugging Face only.
  It runs its tabs under another `X-Real-IP` (believed from loopback): `all` makes more than the 30 sign-in
  starts per address per 10 minutes, and the first `all` run failed `othertab` on that limit (429 on `start`).
  `legit` now asserts that "Sign in another way" starts with `pending=<43 chars>`; `legit` and `leave` (board
  landing included) pass.

### R27-02 (Info, by reading): wall clock

`stale()` uses `modgrad_obs::now_unix()` = `SystemTime` (as do every challenge expiry and `started`). A backward
step of the host clock longer than the elapsed time reopens a stale login (and every other TTL); a forward step
fails safe. Host-level (NTP slews; a large step is an operator event). No change needed; `Instant` would not
survive the serde-able struct anyway.

**Fix** (94ddc49; done): everything that is memory only now runs on the monotonic clock: the challenge table's
expiry (`Db.challenges: (Challenge, Instant)`, so flows, pending identities, zafu and passkey challenges), and
the pending identity's `started`, `fresh`, ticket and continuation-token deadlines (`std::time::Instant`). The
pending identity was never persisted (the `Challenge` enum is not serde), so the clamp for persisted times is not
needed; sessions, email and ssh tokens, which are persisted, keep the wall clock. Lifetimes from `PortalConfig`
stay `f64` seconds and go through `account::span`/`deadline`, which saturate (negative or NaN: already over; too
long for a `Duration`: the longest) instead of panicking. `put_challenge` still returns a wall-clock expiry for
display. Test: `account::tests::in_memory_deadlines_are_monotonic_and_never_panic` (the odd lifetimes; a
challenge with a negative lifetime is over at once; the table's expiry is an `Instant`). A wall-clock step
itself is not simulated (no clock seam in the process); the type is the guarantee.

### R27-03 (Info, confirmed): the 410 `ext_stale` leaves `__Host-mg_ext_pending` set

The 410 sends no clearing Set-Cookie and `extStale()` sends no DELETE. The entry itself is taken (`end_stale`).
With the dead cookie (`r27_q3_…`): GET pending, create, claim → 404 `ext_tab`; `start?pending=1` is a plain
start (no entry, no `continues`); a new GitHub login replaces the cookie; DELETE clears it (204); any sign-in
clears it via `drop_pending`. Max-Age is the 10-minute flow TTL. No consequence; clearing it on the 410 would be
tidier only.

**Fix**: not changed. The entry is taken, every route answers the dead cookie as no login, and the next sign-in,
DELETE or new login replaces or clears it.

### R27-04 (Info): `endExtOnLeavingPortal()`

* Missed transitions: none found. Header tabs, hash links, Back/Forward over pushed hashes, `#view=profile`
  (fires, safe direction) all go through `portalView()`. Error paths go portal→portal (`onSignedOut` →
  `goLogin`; `signedIn` → `goAccount`), which keep it as intended; `signOut` ends it server side. The
  `next=board:anon-…` continuation cannot be spoofed: it needs a `pending=1` start (R27-01's precondition), not a
  link. `on()`'s first run has `prev` undefined, so a board landing does not fire.
* False fires on legit flows: none found. The passkey/zafu continuation on create-or-link goes login→account; the
  board-landing continuation keeps the nonce until the person leaves the account page (confirmed in `leave`).
* In-app reload race (C2): with data started (board landing), account page, then a hash to another board: the
  effect sends the DELETE and the `targetKey` handler reloads the page at the same moment. Observed: DELETE sent,
  one aborted request (`net::ERR_ABORTED`, not identified), old nonce 404 afterwards, so the DELETE landed. If an abort ever beat it, the
  mark is already cleared, so the reloaded page would not re-send it: the entry would live nonce-less until its
  act window (reachable only via R27-01). `fetch(..., {keepalive: true})` for the interrupt DELETE closes it.
* Pre-claim gap (§4.4): confirmed by reading. `claimExt` awaits `maybeMock()` then the claim; the effect is
  installed in the same `onMount` before either resolves. A move off the sign-in before the claim answers leaves
  the nonce on the new view. Bounded by the act window and a sub-second human race. Optional fix: remember the
  view at load; if the claim resolves on a different non-portal view, `interruptExt()`.

**Fix** (8529dbe; done, both parts):
* `keepalive`: the transport takes `{keepalive}` (`logic/account.ts` `CallOpts`; the dev mock ignores it) and
  `api.extCancel` sends the DELETE with `keepalive: true`, so every `interruptExt` (leave, reload, `pageshow`)
  survives a page reload that starts at the same moment.
* Pre-claim gap: `takeEntry` records where the document loaded (`view|project|board|user`) synchronously, after
  the ticket is out of the URL; when `claimExt`'s claim answers with a nonce while the page is on a view other
  than the sign-in, the account page or that place, it runs `interruptExt()` (the same views the leave rule
  keeps, `holdsExt`; the first version used `portalView()`, which also kept a public profile; follow-up). The board-landing continuation loads on its board and
  claims there, so it keeps; login → account keeps.
* Test: `scripts/obs_ext_browser.py leave`, new part "pre-claim": the page's claim response is held over CDP
  (`Fetch`, response stage), the tab moves to `#view=runs`, the claim is released: the claimed nonce is 404,
  and the sign-in then says interrupted with no Create. The rest of `leave` (header tab, pushed hash, board
  landing) unchanged and passing. The reload race (C2) itself is not reproduced as a failure (it did not fail
  before either); `keepalive` is checked by reading.
* §4.4: the in-app-leave bullet states the claim-time check and `keepalive`; the residual drops the "one gap"
  paragraph.

### R27-05 (Info, confirmed): age line vs window

`GET /pending` `age` = now − `started` (C3: `age: 12` after a continuation). After continuations the screen can say
"used 8 minutes ago … for a few minutes only" while Add still works. Honest about when the provider login was
used; not a gap. Leave as is.

**Fix**: not changed; §4.4 now says the age counts from the callback, not the last continuation, so it may
say more minutes than the window.

## Focus 1: the act window

* Enforced: `pending_of` (GET pending, create, link) checks it after the nonce, so only the tab learns 410;
  `renew_ticket` (provider continuation) and `from_pending_tab`/`continued` (passkey/zafu/email/ssh via `finish`)
  refuse a stale entry. `claim` is not checked but needs a live ticket (2 min), always issued with `fresh = now`.
  DELETE needs none. Create/link check staleness in `pending_of`, then hold under a separate lock: a
  microsecond TOCTOU, irrelevant.
* Restart with the nonce (Q1, act 1 s, entry 3 s): email continuations every 0.6 s keep it alive to 2.4 s; at
  3.0 s the entry is gone (`ext_tab` 404), and the later sign-ins clear the cookie. `renew_ticket`/`continued` move
  `fresh`, never the store expiry, so the cap is `ext_ttl` (10 min), not indefinite.
* Is restart-with-nonce worse than the residual? No. Holding the nonce means being at the tab, and each restart is a
  sign-in with the attacker's own credential after which she can Create/Add at once; extending buys nothing.
  **Recommend keep.** The only restart that does not need the nonce is R27-01's, and that is fixed by R27-01, not
  by dropping the rule.

## Regressions since 42f3343

* `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast` twice (`tmp/r27-test1.log`,
  `tmp/r27-test2.log`): 26 binaries, 273 passed (r26's 271 + the 2 new), 0 failed, both runs.
* `npm run build` (obs/web) passes (with `obs/pkg` present).
* `scripts/obs_ext_browser.py all` (`--disable-extensions`, fresh root/profile): 107 checks, 0 failed
  (`tmp/r27-browser1.log`); bfcache as served = new document load, stripped = bfcache restore handled.
* By reading: `ERR_CODES` gained `ext_stale` (closed set; web maps it); `interruptExt` no longer appends the
  "ended too" sentence to an `ext_stale` message; `ExtUsed` renders text only (no HTML injection, `title` from
  the server's closed set). No other paths changed.

## Verdict

One Low (R27-01), the rest Info. R27-01 is the same class r25 and r26 held enablement on (same browser, Create/Add
offered to the next person), but it stays inside the act-window bound the design now accepts for any unfound
path, and it needs a deliberate script-initiated navigation. **Ready to enable once R27-01 is fixed (fix 1, a small
token route) or recorded in §4.4 (fix 2, two sentences).** Recording is reasonable. With fix 2 (doc only) end the review loop: the act window did what it was added for (every
path found this round is bounded by it). With fix 1 (a new route that changes the pending entry, the path where
r24/r25 each found races) enable after its tests pass (Q2 inverted, `legit`, `leave board`) and a read of that diff;
no full round. Keep the restart-on-continuation rule.

## After the fix: self-check (2026-11-01)

Done on `obs-merge` with the fix (94ddc49, 8529dbe), as a reviewer would; not a new round.

* Server probes: `tmp/r27-probe.rs` appended to `tests/external_id.rs` (working tree only, removed after), output
  `tmp/r27fix-probe.log`. Q2: the cookie-only `pending=1` continuation now lands on `#view=account` with **no
  ticket** (was: a ticket, the victim's nonce 404, the new tab's 200, link into Mallory's account 200). Q2b: no
  renewal at all (was: renewals every 0.7 s up to the entry's end). Q1 (email continuations with the nonce) and
  Q3 (the dead cookie after `ext_stale`) unchanged, as expected.
* Chromium: `tmp/r27-cdp.py` C1 with its helper path pointed at `scripts/` (`tmp/r27fix-cdp.py`, log
  `tmp/r27fix-cdp.log`), fresh root and profile, ports 19410-19412: Mallory's new tab lands on `#view=account`
  with no nonce and no prompt, the victim's nonce is 404 (her sign-in ended it), and her credentials are
  Hugging Face only (was: a new nonce, the prompt, and the victim's GitHub added). A first run on the server the
  regression script had just used hit the start limit (30 per address per 10 minutes), so it was repeated on a
  fresh one.
* Races, by reading the new code: the token is stored (`continue_token`), spent (`spend_cont`) and the binding
  checked and cleared (`renew_ticket`) each inside one `update_challenge`, never take-and-put-back; the entry is
  never out of the store, so a sign-in that ends it meanwhile cannot miss it (R24-02). `continue_token` checks the
  nonce and the window again under the lock after `pending_of`'s peek. Two starts with one token: one spends it.
  The callback's peek of the binding before `finish_core` can be overtaken only by a newer continuation of the
  same tab rebinding it; `renew_ticket` then refuses and the callback ends the login (`drop_pending`), the safe
  direction. create/link's put-back of the nonce is unchanged (it puts back only if no continuation renewed it).
* Regression: `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast` twice (`tmp/r27fix-test1.log`, `tmp/r27fix-test2.log`): 26 binaries, 276 passed (273 + the 3 new), 0 failed, both runs;
  `npm run build` (with `tsc --noEmit`) passes; `scripts/obs_ext_browser.py all` (`--disable-extensions`, fresh
  root and profile, ports 19410-19413): 129 checks, 0 failed (`tmp/r27fix-browser2.log`; the first run,
  `tmp/r27fix-browser1.log`, failed only `othertab` on the start limit, which led to its own address).

Follow-up (after this self-check): the claim-time check used `portalView()`, so a move to a public profile
before the claim answered was kept, while the leave rule (and §4.4) end it there; it now uses `holdsExt`. And a
renewal clears an unspent continuation token along with the old nonce. Rerun after it: the server suite twice
(`tmp/r27fix-test3.log`, `tmp/r27fix-test4.log`: 26 binaries, 276 passed, 0 failed, both runs), `npm run build`, `obs_ext_browser.py all` on a fresh root and profile (`tmp/r27fix-browser3.log`: 129 checks, 0 failed).

Not done: the in-app reload race (C2) is not reproduced as a failure (it did not fail before); `keepalive` is
checked by reading. A wall-clock step is not simulated (no clock seam). R27-03 and R27-05 are left as they were.

