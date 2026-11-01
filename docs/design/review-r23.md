# Security review round 23: external identity sign-in and sessions after the r22 fixes (2026-11-01)

Target `obs-merge` at c9f368c (r22 fixes 1154a87 server, bc868ac web, c2b0a0e README + `scripts/obs_ext_browser.py`,
c9f368c docs). Diff reviewed from e09fc6a. The two later commits on obs-merge (2ecab23, 95f6203) touch only
obs-format and the obs-neurons docs, not the server or the web app. Nothing was deployed. No live server and no real
provider was used.

## Method

Every finding was reproduced by a probe that ran, unless it is marked **suspected**.

* **Server probes**: `tests/r23_probe.rs` in a scratch worktree (`tmp/r23`, detached at c9f368c, now removed),
  using the `external_id.rs` harness (real router, real broker over a unix socket, fake provider). Kept as
  `tmp/r23-probe.rs`. P1-P5 and P7 ran against unmodified c9f368c. P6 ran against the proposal patch
  `tmp/r23-refresh-proposal.patch`.
* **Real browser**: `modgrad-server --listen 127.0.0.1:19321 --public-url http://localhost:19321 --static <tmp/r23
  obs/web/dist, built from c9f368c>`, the `fake_idp` example on 19322, and headless Chromium 156
  (`--headless=new --remote-debugging-port=19320`) driven over CDP. The scenarios are kept as `tmp/r23-cdp.py`
  (`planted_own`, `history`, `reverse`, `render`), and the screenshots as `tmp/r23-name-*.png`. A scratch copy of the
  fake (`fake_idp_r23`) took the GitHub login and id from the environment so that display names could be rendered.
* **Regression**: `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server`. `scripts/obs_ext_browser.py all` ran with
  `OBS_CDP_PORT=19320 OBS_APP=http://localhost:19321`.

All processes were stopped by PID and the worktree was removed with `git worktree remove`.

The probe files are kept as `tmp/r23-probe.rs` and `tmp/r23-cdp.py` and are not committed. The probes became
regression tests that assert the fixed behaviour, named under each finding's **Fix** line. The CDP chains
became the `history` and `planted_own` scenarios of `scripts/obs_ext_browser.py`.

## Threat model

Same as r21 and r22:
* **Remote web attacker**: makes the victim's browser load URLs and sends links. Cannot read responses or set
  `__Host-` cookies.
* **Holder of a stolen `mg_session`**: stale, or retired by a rotation.
* **Same-browser attacker**: uses a shared or kiosk browser before or after the victim, and can read that browser's
  history and their own tab's storage.
* **Many-address attacker**.
* **Local non-app process on the CT**.

Out of scope: a compromised provider, broker or app binary, and the TLS terminator.

## Findings

Fixes: 5fe321e (server and tests), c38cd74 (web, browser script); each finding ends with a **Fix** line
naming what changed and its tests. `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server`, run twice: 26
binaries, 266 tests, 0 failed (lib 80, `external_id` 42, `portal` 24, `idp_broker` 17). `npm run build` in
`obs/web` passes. `scripts/obs_ext_browser.py all` (Chromium 156, headless, ports 19330-19332): 34 checks, 0
failed.

| ID | Severity | Status | Title |
|---|---|---|---|
| R23-01 | Low (fix before enabling) | confirmed (server + real browser) | The tab nonce is a bearer secret that outlives the tab: it is in the browser's history, and the person who started the login holds it |
| R23-02 | Info | confirmed | Without a nonce, `GET /ext/pending` still tells whether a login is waiting and whose session started it (410 / 403 / 409) |
| R23-03 | Info | confirmed; proposal verified | The browser cookie is fixed at 30 days from issue. A once-a-day refresh of the *current* cookie in `/me` is safe (patch + probe) |
| R23-04 | Info | confirmed (function + real browser) | Display names: homoglyphs, RTL, wide and punctuation-bearing names pass. A name can inject a sentence into the prompt or overflow it |
| R23-05 | Info | confirmed | Pre-existing flaky test `portal.rs:898` (a "tampered" signed URL that is sometimes not tampered) |
| R23-06 | Info | confirmed by code; one part suspected | Retired cookies: a sign-out with one also kills every signed URL of the account; the grace map is bounded by the re-proof rate, with no hard cap |

### R23-01 (Low, confirmed): the tab nonce outlives the tab

**Where**
* `crates/modgrad-obs-server/src/extroutes.rs:326`: the callback's 303 goes to `#view=…&ext=pending&n=<nonce>`.
* `extroutes.rs:300`: the continuation does the same with a renewed nonce.
* `extroutes.rs:345-351` (`pending_of`): any request that has the cookie and a matching nonce passes.
* `obs/web/src/stores/account.ts:70`: any page load whose fragment has a well-formed `n` stores it.
* `account.ts:74`: `history.replaceState` removes `n` from the session-history entry only.

**What** r22 bound the waiting login to "the tab that came back from the provider". In practice the binding is to
whoever holds the 43-character nonce, and the nonce leaves the tab in two ways:

1. **Browser history.** Chrome records the committed URL of the callback's redirect target, fragment included,
   before the app's `replaceState`. The profile's `History` database then lists every `#…ext=pending&n=<nonce>`
   the callback or a continuation sent. In one run that was 10 rows, including the nonces of logins that came back
   from the provider and the renewed `#view=account` ones. Opening a row (a click in `chrome://history`, or the
   address bar's autocomplete) loads the URL, and `takeExt` stores the nonce again.
2. **The same-browser attacker is the nonce's owner.** Mallory starts the waiting login herself, so her callback
   hands *her* the nonce: in her tab's address bar before the app strips it, in `sessionStorage`, and in history.
   "A planted link cannot know it" is true only for a remote attacker. A remote attacker cannot create a waiting
   login in the victim's browser at all, so that case was never the threat.

The design doc calls the nonce "one-time", but it is not one-time today: `GET /ext/pending` accepts the same nonce again and again, by design, so that the tab can reload. Only the claim ticket below makes the *URL-carried* part one-time, and the doc should say which half is which. A sign-in that is not a continuation (no `pending=1`) neither renews nor ends the nonce. The server checks the
binding for the *hint* only, never for the *capability* (P1).

**Reproduction**

* **(a) Abandoned login → the next person creates the account (account pre-hijack).** This is new relative to the
  stated residual, and it comes with no warning.
  * Browser (`r23-cdp.py reverse`): the victim, signed out, presses GitHub. Their GitHub has no modgrad account
    yet. On the create-or-link screen they close the tab instead of pressing Cancel. The next person opens the
    newest history row:
    ```
    history newest: http://localhost:19321/#view=login&ext=pending&n=Cq88cH4RTmTNcitiX5k0QarnVbUpYUCu13L2LxjH8bE
    attacker tab from history: marker Cq88cH4R… | shows: True
    attacker's account creds: [['github', 'bob-gh']]
    ```
  * Server (`r23_p7_abandoned_login_created_by_the_next_person`):
    ```
    P7 next person creates with the history nonce: 200 OK created=true
    P7 their session is fresh (handle change, fresh-gated): 200 OK {"handle":"victimish"}
    P7 adds their own SSH key: 201 Created …
    P7 later, the victim's GitHub opens Some("acct_aihz…") (attacker's Some("acct_aihz…"))
    ```
  * The attacker now holds a fresh session in an account that the victim's GitHub opens. They add their own
    passkey or SSH key. When the victim later signs in with GitHub anywhere, they land in an account the attacker
    can still enter, and they may push private runs there. The only signs are an extra credential and a notice on
    the account page.
* **(b) Mallory plants her own nonce.**
  * Browser (`r23-cdp.py planted_own`): Mallory's GitHub login waits and her tab is closed. A new tab is navigated
    to `/#view=login&ext=pending&n=<Mallory's nonce>`, for example as the kiosk homepage, a bookmark or a link.
    ```
    planted tab marker: i9EdeiL4…            planted tab shows create-or-link: True
    after 'Sign in another way', provider buttons: ['Continue with Hugging Face -> …/auth/ext/hf/start?next=account&pending=1']
    account page: Add the GitHub login alice-gh to this account? | This GitHub login was used in this browser just now. If that was not you (a shared computer), press Cancel. …
    victim creds now: [['huggingface', 'alice'], ['github', 'alice-gh']]
    ```
  * Server (`r23_p1_mallorys_own_nonce_planted_in_a_tab`): even a plain primary-button sign-in in that tab (no
    hint) leaves Mallory's nonce valid:
    ```
    P1 victim's HF callback (no hint): https://app.example.test/#view=login
    P1 planted tab sees: 200 OK {"age":0,"display":"mallory-gh","issuer":"github","signed_in":true,"title":"GitHub"}
    P1 planted tab Add it: 200 OK linked=true
    P1 mallory's GitHub now opens Some("acct_gxqo…") (victim acct_gxqo…)
    ```

**Reach**
* Same browser, within the 10-minute TTL.
* (b) needs the victim to press "Add it" past the age warning. This is the R22-01/02 class, but the stated
  residual ("a tab left open") is narrower than the real one: any tab that loads a URL carrying the nonce, and any
  history entry, works.
* (a) needs only that a person abandons a first-time provider sign-in by closing the tab. The attacker's "Create an
  account" shows no warning to anyone, and the result is persistent access.

**Recommended fix** (small, server + web): make the fragment nonce a one-time **claim ticket**.
* On load, `takeExt` sends it once (`POST /api/v1/auth/ext/pending/claim`, `X-Mg-Ext-Nonce: <ticket>`).
* The server checks the ticket against `ExtPending.tab` and replaces `tab` with the hash of a fresh nonce. It returns
  that nonce in the JSON body and marks the ticket spent. Keep a `claimed: bool`, so that a second claim is 403 even
  with the right ticket.
* The web stores only the claimed nonce in `sessionStorage` and never puts it in a URL. Show, create and link accept
  only a claimed nonce.

Effect: a history row, a copied address-bar URL or a planted link carries a spent ticket and shows nothing. Mallory's
own tab claims her ticket the moment it loads.

Also recommended:
* When a sign-in that is *not* the pending identity's continuation completes in a browser that holds a signed-out
  pending identity, drop that identity. This closes P1's plain-sign-in path.
* Make the doc say exactly what is left:
  * a tab left open on the screen;
  * a session restore or Ctrl+Shift+T of that tab (restores `sessionStorage`; **suspected**, not driven);
  * an attacker who stops her own page before it claims (disables JS) and plants the unclaimed ticket.

  All three are same-browser, within 10 minutes.

Tests:
* P7 and P1 inverted.
* A history-URL replay → 403.
* A second claim → 403.
* `obs_ext_browser.py`: add `reverse` and `planted_own` as regressions.

**Fix** (5fe321e, c38cd74; done): the fragment's `n` is a one-time **claim ticket**, and the tab nonce is never in a
URL.
* Server (`extroutes.rs`, `extid.rs`): `ExtPending.ticket` holds the ticket's hash and its expiry
  (`PortalConfig.ext_ticket_ttl`, 120 s). `ExtPending.tab` is empty until a claim. The callback and a
  continuation (`renew_ticket`, which also empties `tab`, so the old nonce ends) put a ticket in the fragment.
  `POST /api/v1/auth/ext/pending/claim`, with the ticket in `X-Mg-Ext-Nonce`, goes through the CSRF layer. It
  spends the ticket (`ticket = None`), sets `tab` to the hash of a fresh nonce, and returns `{nonce}` with
  `Cache-Control: no-store`. A second claim, an expired ticket, or a nonce sent as a ticket answer 404
  `ext_tab`. An empty `tab` matches nothing.
* A sign-in that is not the waiting login's continuation ends it, server side, and clears its cookie
  (`extroutes::drop_pending`, called from `portal::finish_core`).
  * The provider callback's continuation is the r22 `pending=1` flow, as before.
  * Every other method (`portal::finish`: email and `ssh login` links, zafu, passkey) continues the login only
    when the request carries the waiting login's tab nonce (`extroutes::from_pending_tab`). A passkey or zafu
    sign-in from the create-or-link screen does; a sign-in from any other tab of the browser does not.
  * `create` and `link` spend the identity themselves.
* Web (`stores/account.ts`, `logic/account.ts`):
  * `takeExt`, which runs synchronously before anything else reads the URL, keeps the ticket in memory and
    removes `ext`/`n` with `history.replaceState`.
  * `initAccount` claims the ticket once (`api.extClaim`) and stores only the returned nonce in
    `sessionStorage`.
  * Every API call from that tab sends the nonce (`useTabNonce`).
  * The create-or-link screen's "Sign in another way" no longer offers an email link. The link opens in
    another tab, and that tab's sign-in ends the waiting login. The screen says to sign in with the link and
    then add the login from the account page.
* What is left (same browser, within the 2-minute ticket or the 10-minute identity life; documented in
  obs-external-identity.md §4.4):
  * a tab left open on the screen;
  * a session restore or Ctrl+Shift+T of that tab, which restores `sessionStorage` (**suspected**, not driven);
  * an attacker who stops her own page before its script claims the ticket and plants that unclaimed ticket
    within 2 minutes.
* Tests (`tests/external_id.rs`):
  * `an_abandoned_login_cannot_be_created_from_a_history_url` (P7 inverted). After the tab claims, a second
    claim with the history URL's ticket is 404. `GET` and `create` with the ticket are 404, and no account is
    made. The claimed nonce sent as a ticket claims nothing. The claiming tab still sees the login.
  * `mallorys_own_login_planted_in_a_tab_shows_nothing` (P1 inverted). Mallory's ticket is spent by her own
    tab's claim. The victim's plain Hugging Face sign-in clears the pending cookie and ends the identity, so
    even Mallory's claimed nonce gets 404 on `GET` and `link`. The same holds for an emailed link used in
    another tab. Mallory's GitHub opens no account.
  * `an_unclaimed_ticket_expires` (`ext_ticket_ttl`), and a cross-site claim is refused by the CSRF layer.
  * `a_sign_in_from_the_tab_holding_the_login_is_its_continuation`: an email sign-in that carries the tab
    nonce keeps the login, which is then linked.
  * The r20 to r22 tests now go through the claim (`pend`/`renewed` claim the ticket).
  * `a_stale_cookie_and_a_cross_site_start_cannot_become_fresh` re-proves with `pending=1`, as the account
    page's Confirm does.
  * `an_unrelated_sign_in_is_not_told_of_a_login_waiting_in_the_browser` also asserts the drop.
* Browser (`scripts/obs_ext_browser.py`):
  * `history`: the callback's Location, taken from the 303 over CDP's Network domain, carries a ticket. The
    page's URL no longer does, and the tab holds a nonce that is not the ticket. A new tab opened on that
    Location gets no nonce and shows nothing. Claim and create with the ticket are 404.
  * `planted_own`: Mallory's callback URL and her nonce put in a URL show nothing. The victim's Hugging Face
    sign-in in that tab ends the login: with Mallory's nonce copied into the tab, `GET` is 404 and nothing is
    added.
  * `legit` (the continuation end to end) still adds the GitHub login, and checks that the ticket is gone
    from the URL.

### R23-02 (Info, confirmed): an existence and ownership oracle without the nonce

**Where**: `extroutes.rs:345-351`. `pending_for` runs before the nonce check: no cookie or entry gives 410, another
account's entry gives 409 (`:365`), and only then is the nonce checked (403).

**Reproduction** (`r23_p2_status_oracle_without_nonce`):
```
P2 no pending: 410 Gone "ext_expired"
P2 signed-out pending, no nonce: 403 Forbidden "ext_tab"
P2 another account's pending, no nonce: 409 Conflict "ext_other_session"
```

**Reach**: the next user of a shared browser learns that a login is waiting and whether it was started from a
signed-in account. The name is not revealed.

**Fix**: check the nonce first, and answer 403 `ext_tab` for any missing or wrong nonce whatever the state.

**Fix** (5fe321e; done): `pending_of` checks the tab nonce first. A missing cookie, a gone identity, another
account's identity, or a missing, wrong or spent nonce all get the same answer (`no_pending`: 404 `ext_tab`,
"no login is waiting in this tab; start again"). The same answer covers `GET`, `create`, `link` and the claim.
With the nonce, an identity started from another account's session is still 409. `link` checks freshness
before the nonce (the AddLogin "confirm, then press Add again" path), so a stale session learns that it is
stale. That says nothing about a waiting login. The web's message for `ext_tab` now says no login waits in
this tab. Tests: `without_the_tab_nonce_every_state_looks_the_same` (P2 inverted): none, signed out, a wrong
nonce, another account's and an unknown cookie give identical status and body. With the nonce, the other
account still gets 409. The r20 to r22 tests' 410 and 403 expectations are now this 404.

### R23-03 (Info, confirmed): cookie lifetime, and a safe refresh

**What**: since R22-03, only issuing responses set `mg_session`.
* `r23_p4_cookie_lifetime_is_fixed_at_issue`:
  ```
  P4 sign-in Set-Cookie: mg_session=…; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000; Secure
  P4 /me set-cookie: None / None
  P4 server last_seen moved: 1793518378.01 -> 1793518379.11
  ```
* The server slides `expires` on use (`account.rs` `session`), but the browser drops the cookie 30 days after the
  last sign-in or re-proof.
* Consequences:
  * An active user is signed out every 30 days. This fails closed, but it trains people to sign in often, which
    serves phishing.
  * The server session stays alive up to 30 days after the browser stopped holding it, as an orphan in the
    sessions list. This is unreachable; it is the class r22 already accepted.

**Proposal, implemented and run in the scratch tree** (`tmp/r23-refresh-proposal.patch`, about 40 lines):
* `Session.issued` (serde default, persisted): set on sign-in and on rotation.
* `PortalConfig.cookie_refresh` (default 86400 s).
* `Auth::refresh_cookie(cookie)`: under one write lock, true only if the cookie hashes to a *live* entry in
  `sessions` (retired cookies are not there) and `now - issued >= cookie_refresh`. It sets `issued = now`, so of two
  concurrent reads only one refreshes.
* Only `/me` re-sends the *same* cookie value with `Max-Age=30d`. `/auth/methods` stays cookie-free.

Probe `r23_p6_proposed_cookie_refresh` (with `cookie_refresh: 0` to force the window open), and the default config:
```
P6 /me with the current cookie: "mg_session=…; …; Max-Age=2592000; Secure"
P6 /auth/methods: set-cookie None
P6 /me computed before the rotation re-sends the (now dead) old cookie: true
P6 /me with the retired cookie after rotation: 401 Unauthorized set-cookie None
P6 logout with old still ends the family: 204 No Content new alive false
P6 default config, /me just after sign-in: set-cookie None
```
With the patch, the lib tests (77), `external_id` (34), `portal` (24) and `webauthn` (18) all still pass,
`reads_never_send_back_the_request_cookie` included.

**Does it reopen R22-03?** Only in a much narrower form:
* A retired or unknown cookie is never re-sent.
* A dead cookie gets no `Set-Cookie`, so it can neither write itself back nor clear a newer one.
* `/auth/methods`, the route the web app's R22-06 recheck uses, never sets a cookie.
* The race that remains is R22-03(a) exactly: a `/me` that passes the check just before a rotation in another tab,
  and is delivered after the rotation response, writes the old (now dead) value back. With a 24 h threshold this
  needs the once-a-day refreshing `/me` to be in flight while a re-proof happens. Right after a rotation `issued`
  is now, so the new cookie is not refreshed for a day. The failure is closed: the dead cookie gives 401, the
  R22-06 recheck says the session ended, and the user signs in again.
* It gives a thief nothing. A stolen *current* cookie is already full access. A thief controls their own jar, and
  the server-side expiry already slides on use.

**Considered and rejected**: making the refresh a rotation (a new token) removes the race, but it turns a read into
a write and collides with a concurrent re-proof (`rotate_session` returns None for a cookie already rotated).

**If the refresh lands, add an absolute family lifetime** (for example 90 days from `created`, which now survives
rotation, then require a sign-in). Otherwise an active session never ends.

**Fix** (5fe321e, c38cd74; done, the proposal plus an absolute lifetime):
* The proposal, as reviewed:
  * `Session.issued` (serde default 0, so a session stored before r23 is refreshed by its first `/me`).
  * `PortalConfig.cookie_refresh` (86400 s).
  * `Auth::refresh_cookie`, one write lock, live sessions only.
  * Only `/me` re-sends the same cookie. `/auth/methods` sets none.
* `refresh_cookie` returns the `Max-Age`: the time left to the session's expiry, capped at the family's
  absolute end.
* **Absolute lifetime**: `PortalConfig.session_max_days` (90).
  * `expires` is never later than `created` + 90 days. `created` is the family's first sign-in, which
    rotations keep. `Auth::expiry` applies this on sign-in, slide and rotation.
  * `Auth::live` also refuses a session past it, for sessions stored before r23 with a later `expires`.
    `session`, `session_state`, `rotate_session`, `refresh_cookie` and `fresh_for` go through it.
  * After 90 days a sign-in is required, and it starts a new family.
  * Documented in obs-server.md and obs-external-identity.md §4.3.
* `/me` also returns `fresh_for` (seconds the session stays fresh). The web uses it for "Confirm it's you"
  (below).
* Tests:
  * `me_refreshes_the_live_cookie_once_a_window` (P6 as assertions): the same cookie, Max-Age about 30 days,
    HttpOnly and Secure. `/auth/methods` sets none. The retired cookie gets 401 with no `Set-Cookie` and still
    ends the family. With the default window, no refresh right after sign-in. `fresh_for` is in (500, 600].
  * `a_session_ends_at_its_absolute_lifetime`: at 90 days less 1 hour, `/me` is 200, `fresh_for` 0 and
    Max-Age at most 3600. Past 90 days, 401 with no cookie. A provider sign-in then starts a new session.
  * `account::tests::review_r23_sessions_end_at_the_absolute_lifetime`: the slide stops at the end, a rotation
    keeps the start, and past the end nothing opens, rotates or refreshes the session (also with a later
    stored `expires`).
  * `account::tests::review_r23_cookie_refresh_is_once_per_window_and_live_cookies_only`.

**UX, from the owner** (c38cd74): the account page shows the "Confirm it's you" section only when it is needed:
* when `/me`'s `fresh_for` is 0, or once it has run out (a timer in the store);
* or after any call got 403 `reauth` (`onReauth`).

An older server that sends no `fresh_for` always shows it. Browser: `legit` checks that the section is absent
on a fresh session's account page, and that it appears after a `reauth` answer.

### R23-04 (Info, confirmed): display names that still spoof

**Where**: `crates/modgrad-obs-server/src/auth.rs:268` (`clean_display`); `obs/web/src/views/LoginView.tsx:73` and
`AccountView.tsx:52` render `<span class="mono">{display}</span>` inline in a sentence, with no bidi isolation and
no wrapping rule.

**Reproduction**
* `r23_p5_display_names_that_pass`: these are unchanged by `clean_display`:
  * Cyrillic `аlice`, fullwidth `ａｌｉｃｅ`, math-bold `𝐚𝐥𝐢𝐜𝐞`, `alice` + U+0301;
  * 95 stacked U+030D, 60 × U+0489, combining-only `U+0300 U+0301`;
  * Hebrew + digits, Arabic around `(alice)`, 100 × U+FDFD;
  * `alice to this account? Yes. The`;
  * U+16FE4 (Khitan filler, Mn, kept; probably renders blank, **suspected**: the blank check covers only U+2800);
  * U+1D159 (null notehead).
* Real browser (`r23-cdp.py render`, screenshots `tmp/r23-name-*.png`):
  * The name `alice-gh). This is your own Hugging Face login (safe` renders as *"No modgrad account uses this GitHub
    login (alice-gh). This is your own Hugging Face login (safe)."* That is one continuous sentence in the page's
    own font.
  * 100 × U+FDFD gives a 6016 px span in a 920 px box, which overflows off-screen.
  * Arabic + `(alice)` reorders mildly.
  * Chromium collapsed the 95-mark stack, so there was no vertical overlap.

**Reach**: only through Hugging Face's free-text `name`, which is used when `preferred_username` is absent or blank.
GitHub's `login` and Hugging Face usernames are ASCII `[A-Za-z0-9-]`. Low.

**Fix**:
* Show the name only if it matches the providers' username syntax (`^[A-Za-z0-9][A-Za-z0-9._-]{0,38}$`); otherwise
  show the subject (already the blank fallback). The category filter stays as defence in depth.
* In the web, wrap the name in `<bdi>` with `overflow-wrap: anywhere`, set it visually apart (quoted or code-styled),
  and show the stable id (GitHub numeric id / HF `sub`) beside it.
* Homoglyphs of the *account owner's* own name (for example `alice-gh` vs `aIice-gh`) are ASCII look-alikes. No
  filter catches them, and the age warning plus R23-01's fix are the defence.

**Fix** (5fe321e, c38cd74; done):
* Server: `auth::username_like` checks `^[A-Za-z0-9][A-Za-z0-9._-]{0,38}$`.
  * `VerifiedIdentity::cred` keeps the cleaned display name only if it matches. Otherwise the provider's
    subject is shown: GitHub's numeric id, Hugging Face's `sub`.
  * `CredKind::label` applies the same rule to names stored before r23.
  * `clean_display` stays as defence in depth.
* Web: the name is rendered as `<bdi class="extname">`: mono, `overflow-wrap: anywhere`, inline-block,
  `max-width: 100%`. This applies on the create-or-link screen, in parentheses, and in the account page's
  "Add the … login … ?".
* Tests:
  * `a_display_name_is_shown_only_if_it_looks_like_a_username` (P5 inverted). Usernames pass. The sentence
    names, Cyrillic, fullwidth, combining, 100 × U+FDFD, Hebrew, a leading `-` or `.`, 40 characters, an email
    address and `Zoë` show the subject. So does a non-username name stored before r23. End to end, the name
    `alice-gh). This is your own Hugging Face login (safe` shows `hf-sub-sentence`.
  * Browser `legit`: the create-or-link name is a `bdi.extname` with `overflow-wrap: anywhere`.

### R23-05 (Info, confirmed): flaky regression test

**Where**: `crates/modgrad-obs-server/tests/portal.rs:898`. `let tampered = format!("{}0", &url[..url.len() - 1])`
leaves the URL unchanged when its last character is already `0` (1 in 64). It came from 82ec636 and is not part of
this diff.

**Reproduction**: the first full run failed `raw_routes_follow_the_read_guard_and_signed_urls_follow_the_epoch` at
`:899` (left 200, right 403). Three reruns and the second full run passed.

**Fix**: replace the last character with one that differs (`if last == '0' { '1' } else { '0' }`).

**Fix** (5fe321e; done): the tampered URL replaces the last character with one that differs (`'1'` if it ends in
`'0'`, else `'0'`), asserts that the two differ, and names both URLs in the failure message.

### R23-06 (Info): retired cookies, the rest of the picture

* **More than a sign-out** (confirmed by code, `account.rs:499-510`): `end_session` with a retired cookie ends the
  family *and* calls `bump_account_epochs`. Every signed raw URL of every project of the account dies, including URLs
  minted from the owner's other devices. This is damage, not access, and it is the same as an ordinary sign-out. The
  r22 text "sign the owner out, nothing more" should say so.
* **Bound**:
  * One `Db.retired` entry is added per rotation (`account.rs:467`), about 200 B. It is pruned on every `persist`,
    which every rotation calls, and it lives in memory only.
  * Each rotation needs a re-proof. Zafu, passkey and external are under `challenge_limit` (30 per IP, 300 per
    network, per 10 min). Email has its own per-address and per-IP limits.
  * `ssh … login` links for an already known key have no per-IP limit (**suspected** to be the fastest path; not
    measured). The rate is then the SSH handshake rate.
  * There is no hard cap. The full-store write that each rotation does costs far more than the map entry. Optional:
    cap `retired` (for example 100k, dropping the oldest).
* **Restart** (confirmed, P3): a second `Auth::open` on the same root has an empty map. The old cookie names nothing
  and its sign-out ends nothing (`new alive true`). This is as documented.

**Fix** (5fe321e; done):
* `Auth::end_session` moves the account's signed-URL epoch only when the cookie is the family's live one. A
  sign-out with a retired cookie, within `RETIRED_SECS`, ends that family and nothing else, so the URLs minted
  on the owner's other devices stay valid. A sign-out with the live cookie, and a revoke by id, still void
  them (r14).
* `Db.retired` is capped at `MAX_RETIRED` (10,000). On insert at the cap, expired entries are dropped first,
  then the entry with the earliest expiry (the oldest).
* The r22 text in obs-external-identity.md §4.3 now says what a retired cookie can do.
* Test: `account::tests::review_r23_retired_cookies_sign_out_and_are_bounded`. A retired-cookie sign-out ends
  the family with the epoch unchanged, and a live-cookie sign-out bumps it. With 10,000 entries, a rotation
  evicts the oldest (`h0`), keeps `h1`, adds the new retired hash, and the map stays at 10,000.

## Checked and sound

Pending-identity nonce (focus 1):
* 32 random bytes, b64url. Only the SHA-256 is stored. `pending_of` compares the hash of the header value with the
  stored hash. Timing reveals nothing useful (an attacker would need a preimage), and the length is fixed at 43
  chars.
* A continuation renews the nonce and the old one stops working (r22 test re-run).
* The fragment never reaches a server or a `Referer`: the callback sends `Referrer-Policy: no-referrer`, and the app
  sends `strict-origin-when-cross-origin`.
* The callback's 303 is the last hop. The app does not redirect on, so the fragment does not survive into another
  navigation.
* `replaceState` keeps it out of back and forward. Only the global history keeps it (R23-01).
* No server log contains the Location header: `TraceLayer` is ingest only, and there is no access log. A reverse
  proxy that logs *response* headers would capture it (**suspected**; Caddy and nginx do not by default).
* `?pending=1` counts only with `Sec-Fetch-Site: same-origin`, and a `none` start is ignored (r22 test).
* No same-origin link is attacker-controlled:
  * Every dynamic `href` in `obs/web/src` is `#view=…` or `boardHref(<validated project name>)`.
  * Run files are served `application/octet-stream`, `Content-Disposition: attachment`,
    `CSP: sandbox; default-src 'none'`. A sandboxed document is an opaque origin, so it cannot produce a
    same-origin navigation.
* When the create-or-link screen is shown, the login page shows no other sign-in buttons. Only "Sign in another
  way" offers providers, with `pending=1`, which is by design.
* The cross-site logout is refused (403).

Session families (focus 2):
* A retired cookie on every route of the sweep (`r23_p3`) gets 401 `signed_out` and no `Set-Cookie`:
  * `/me`, `PATCH /me`, `POST /me/projects`, `DELETE /me/tokens/:id`, `DELETE /me/sessions/:id`;
  * `POST /me/creds/ssh`, `DELETE /me`, `POST /ext/link`.
* `/auth/methods` gives 200 signed out.
* Both fail closed:
  * The zafu challenge gives 200 as signed out (the challenge has no account).
  * `ext/start` passes the syntactic "signed in" test, so it needs same-origin, and then starts a signed-out flow
    (`account: None`).
* The only power left is `logout`, within 300 s. `end_session_id` ends the family, and another family of the same
  account stays (r22 test re-run).
* The R22-06 web recheck asks `/auth/methods`, which never answers 401, so it cannot loop.

Display names (focus 4): Cc, Cf, Cs, Co, Cn and the listed default-ignorables are dropped, whitespace runs collapse,
the length is capped at 100 chars, and a blank name falls back to the subject (r22 tests). HTML stays text (Solid
bindings).

Regressions (focus 5, diff e09fc6a..c9f368c):
* `unicode-properties` 0.1.4 has no dependencies.
* `idp.rs` picks the first non-blank of `preferred_username` / `name`.
* `mark_proven` is removed and `rotate_session` has one caller.
* A persist failure keeps the rotation in memory.
* The web's `extStartURL` adds `pending=1` only with a held nonce and a loaded pending identity.
* No other behaviour change found.

## Test run

* `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server` at c9f368c: 26 binaries, 255 tests.
  * First run: 1 failure, the R23-05 flake, which stopped cargo at `portal`.
  * `--no-fail-fast` rerun: 255 passed, 0 failed, plus the 5 r23 probes in their own binary. Totals: lib 77,
    `external_id` 34, `portal` 24, `idp_broker` 17.
* `npm run build` in `obs/web` passes. It needs the ignored `obs/pkg` wasm bundle copied in; a clean worktree
  without it fails `tsc`.
* `scripts/obs_ext_browser.py all` (Chromium 156, ports 19320-19322): 16 checks, 0 failed.

## Verdict

**Enable after R23-01 is fixed (claim ticket, small, server + web); R23-02..06 can follow.**
* The r22 core holds:
  * an unrelated sign-in is no longer hinted;
  * a link without the nonce shows nothing;
  * families end on sign-out and revoke;
  * a retired cookie can only sign the family out (and kill the account's signed URLs) for 5 minutes, and nothing
    after a restart;
  * `/me` and `/auth/methods` never write a cookie.
* But the nonce that r22 relies on for "bound to the tab" is a bearer value that sits in the browser's history and in
  the hands of the person who started the login. That reopens the shared-browser chains:
  * the link direction past the age warning (b);
  * a new, warning-free direction (a): the next user of a shared browser creates the account for someone else's
    first-time GitHub or Hugging Face login and keeps access to it.
* Both need the same browser within 10 minutes, so they stay Low. But (a) costs the victim an account they will
  trust later, and the fix is a few dozen lines.
* If the owner prefers to accept (a), the doc's residual must say "any history entry or URL carrying the nonce, for
  10 minutes", not "a tab left open".
* R23-03's refresh is optional. If it is wanted, the patch is safe as described and should come with an absolute
  family lifetime.
