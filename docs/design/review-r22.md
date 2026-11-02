# Security review round 22: external identity sign-in after the r21 fixes (2026-11-01)

Target `obs-merge` at e09fc6a (r21 fixes 3df6ffb server, 0614499 web, e5e3c63 deploy, docs 2840e5d, e09fc6a;
diff reviewed from 0bfaf58). Not deployed; nothing touched the live CT or a real provider.

Method: every finding was reproduced by a probe that ran, unless it says **suspected**. Probes:

* `tests/r22_probe.rs` in a scratch worktree (`tmp/r22`): the `external_id.rs` harness (real router, real
  broker over a unix socket, the fake provider on 19300-19304 and 19308). Kept as `tmp/r22-probe.rs`.
* Real binaries: `modgrad-server --listen 127.0.0.1:19306 --public-url http://localhost:19306 --static <copy of
  obs/web/dist, which contains the r21 web code> --idp-broker-socket …` with the `fake_idp` example on 19307.
* Headless Chromium 156 (`--headless=new --remote-debugging-port=19305`) driven over CDP by a python script
  (kept as `tmp/r22-cdp.py`), against that server: real cookie jar, real `sessionStorage`, the real web app.
* nftables: the output chain of `deploy/app/lxc/nftables.conf` loaded in `unshare --map-users=auto
  --map-groups=auto --map-root-user --net` (so uids 989 and 990 exist), a tun device with a default route,
  packets sent with `setpriv --reuid <uid>`, a `counter` on every rule.
* Regression baseline: `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --test external_id --test
  idp_broker --test portal`: 27 + 17 + 24 passed, 0 failed.

The probe file is kept next to this one as `tmp/r22-probe.rs` and is not committed. The probes were turned
into regression tests that assert the fixed behaviour (named under each finding's **Fix** line). The CDP
driver became `scripts/obs_ext_browser.py` (scenarios `legit`, `shared`, `planted`; run recipe at its top,
ports 19310-19312), which asserts the fixed behaviour in a real Chromium against the real server and web app.

## Threat model

As r21: **remote web attacker** (makes the victim's browser load URLs, mails links; cannot read responses
or set `__Host-` cookies); **holder of a stolen stale `mg_session`**; **same-browser attacker** (uses a shared
or kiosk browser before the victim); **many-address attacker**; **local process on the CT** that is not uid
989; **the app (uid 989)**, trusted but driven by remote requests. Out of scope: a compromised provider,
broker or app binary, the TLS terminator.

## Findings

Fixes: 1154a87 (server and tests), bc868ac (web), c2b0a0e (deploy README, browser script); each finding ends
with a **Fix** line naming what changed and its tests. `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server`:
26 binaries, 255 tests, 0 failed (`external_id` 34, `portal` 24, `idp_broker` 17); `npm run build` in
`obs/web` passes; `scripts/obs_ext_browser.py all`: 16 checks, 0 failed (Chromium 156, headless).

| ID | Severity | Status | Title |
|---|---|---|---|
| R22-01 | Low | confirmed (server + real browser) | The callback hints `&ext=pending` after *any* external sign-in, so the "only the tab that came back from the provider" rule does not hold for the primary button |
| R22-02 | Low | confirmed (real browser) | The tab marker is set by any URL whose fragment has `ext=pending`: a plain link plants it |
| R22-03 | Info | confirmed (server); browser race **suspected** | Rotation vs. responses that echo the request's cookie (`/me`, `/auth/methods`) and a `/logout` in flight with the old cookie |
| R22-04 | Info | confirmed | Display name: blank-rendering and some Cf characters pass the filter |
| R22-05 | Info | **suspected** (deploy) | Resolver set can drift from the nftables set when the CT restarts; mDNS would false-alarm the step-5 counter |
| R22-06 | Info | confirmed (code; partly run) | Rotation side effects: other tabs see a sign-out, live streams get `revoked`, `created` resets, a failed persist signs out; `mark_proven` is dead code |

### R22-01 (Low, confirmed): an unrelated external sign-in is told a pending identity is waiting

**Where**: `crates/modgrad-obs-server/src/extroutes.rs:261` (callback, known identity branch:
`pending_for(&st, &h, Some(&f.account)).is_ok()` → `&ext=pending`), `extroutes.rs:311` (a pending identity
with `account: None` passes for every account), `obs/web/src/stores/account.ts:67` (`takeExt` sets the tab
marker from the fragment).

**What**: r21 fixed R21-02 by showing "Add the … login … to this account?" only in "the tab that came back
from the provider with `&ext=pending`". But the server adds `&ext=pending` to **every** successful external
sign-in callback while a signed-out pending identity is waiting in that browser, whichever person and
whichever provider that sign-in was for. On a shared browser: Mallory (signed out) presses "Continue with
GitHub" with her own GitHub and walks away (closes the tab). The victim, within 10 minutes, opens a new tab
and presses **Continue with Hugging Face** (the primary button) with their own account. The callback signs
them in, fresh, and sends them to `#view=login&ext=pending`; the new tab sets the marker and shows Mallory's
GitHub login; the account page asks "Add the GitHub login `<mallory's login>` to this account?", and "Add it"
links it. Mallory then signs in to the victim's account with her GitHub from anywhere. The only thing left
between the two is the r21 text "This GitHub login was used in this browser N minutes ago. If that was not
you (a shared computer), press Cancel."

**Reproduction**:

* Server (`p1_external_sign_in_hints_someone_elses_pending_identity`):
  ```
  P1 mallory callback -> https://app.example.test/#view=login&ext=pending
  P1 victim's HF callback -> 303 See Other https://app.example.test/#view=login&ext=pending
  P1 victim's tab sees: 200 OK {"age":0,"display":"mallory-gh","issuer":"github","signed_in":true,"title":"GitHub"}
  P1 victim presses Add: 200 OK {"account":{…"id":"acct_gbqm…"},"created":false,"linked":true,…}
  P1 mallory's GitHub sign-in -> Some("acct_gbqm…") (victim is acct_gbqm…)
  ```
* Real browser (`r22-cdp.py p1`, `p1c`): victim signs up with HF, signs out, tab closed; Mallory's tab
  navigates to `/auth/ext/github/start` (same-origin) and is closed on the create-or-link screen; a **new** tab
  (`marker before: None`) presses Continue with Hugging Face:
  ```
  victim tab after HF sign-in: http://localhost:19306/#view=login
  victim marker: 1
  victim sees: … No modgrad account uses this GitHub login (alice-gh). … Signed in as acct_d5zt…
  account page: Add the GitHub login alice-gh to this account? | This GitHub login was used in this browser just now. If that was not you (a shared computer), press Cancel. | … Add it | Cancel
  clicked adding…
  victim creds now: [["huggingface","alice"],["github","alice-gh"]]
  ```
  (The fake example has one HF and one GitHub identity: "alice" is the victim's HF, "alice-gh" plays Mallory's
  GitHub, which no account held.)

**Reach**: same-browser attacker, 10-minute window, the victim must press "Add it" past the warning. Same
class and severity as R21-02, but it reopens the control r21 added for it, on the most common sign-in path
(the primary button), not only the stated residual (a tab left open on the create-or-link screen).

**Recommended fix**: bind the hint to the continuation, not to the browser. When the create-or-link screen's
"Sign in another way" starts an external flow, `start` records the pending id from `__Host-mg_ext_pending`
in `ExtFlow` (e.g. `continues: Option<String>`, only if the request asks for it with a separate flag such as
`?pending=1`, not a new `next` value: `Dest::parse` stays the closed redirect allow-list of §4.6); the callback
adds `&ext=pending` only if `flow.continues == pending_id(h)`. Combine with R22-02's nonce so the web shows
the prompt only with proof that this tab came from that screen. Test: P1 inverted (no hint, `GET /ext/pending`
not shown to the victim's tab); "sign in another way with Hugging Face" from the screen still hints.

**Fix** (1154a87, bc868ac; done): `start` records `ExtFlow.continues` (the pending id from
`__Host-mg_ext_pending`) only when the request has `?pending=1` **and** `Sec-Fetch-Site: same-origin` and the
pending identity exists; otherwise the flag is ignored. A start link carrying it opened from a mail app (`none`)
or another site is not a continuation. `Dest::parse` is unchanged (the redirect allow-list stays closed). The
callback's known-identity branch hints `&ext=pending` only when `flow.continues` equals this browser's pending
id and `pending_for` the signed-in account passes, and then hands the tab a new nonce (R22-02). An unrelated
sign-in, the primary button included, says nothing about a login waiting in the browser. Web: `extStartURL`
adds `pending=1` only in a tab that holds the nonce while the login waits, which covers the account page's
"Confirm" and the create-or-link screen's "Sign in another way". That screen now also offers the provider the
waiting login is not from; before, it offered only passkey, email and zafu. Tests (`tests/external_id.rs`):
`an_unrelated_sign_in_is_not_told_of_a_login_waiting_in_the_browser` (P1 inverted: the victim's Hugging Face
callback is `#view=login` with no hint and no nonce; `GET /ext/pending` and `link` with no nonce, a made-up one
or a short one are 403 `ext_tab`; nothing is linked; a planted `start?pending=1` with `none` gives no hint;
Mallory's GitHub opens no account); `sign_in_another_way_with_a_provider_still_adds_the_waiting_login` (the
legitimate path end to end: GitHub waits, Hugging Face with `pending=1` comes back hinted with a new nonce, links,
and GitHub then opens the account); `confirming_with_the_accounts_own_login_keeps_the_pending_identity` and
`proving_a_credential_again_rotates_the_session_and_ends_the_old_cookie` now start the confirmation with
`pending=1`, and the first also checks that the old nonce is refused after the new one is issued. Browser
(`scripts/obs_ext_browser.py`): `shared` (P1 in Chromium: no hint, no nonce, no prompt on the account page,
link 403, nothing added) and `legit` (create-or-link, "Sign in another way", "Continue with Hugging Face",
"Add the GitHub login alice-gh to this account?", "Add it", both logins on the account).

### R22-02 (Low, confirmed): the tab marker is plantable by a link

**Where**: `obs/web/src/stores/account.ts:67` (`if (p.get('ext') === 'pending') ssSet(EXT_TAB_KEY, '1')` on
every page load), `:75` (`refreshExtPending` trusts the marker), `extroutes.rs:311` (server serves a
signed-out pending identity to any session, by design).

**What**: the marker means "this URL's fragment said `ext=pending`", not "this tab came back from the
provider". A tab opened on `https://app.modgrad.com/#view=login&ext=pending` (a link in mail or chat, a page
left open, a bookmark or homepage set by the previous user) shows the waiting identity and, after any sign-in
in that tab (passkey, email link opened there, zafu), the "Add it" prompt. The hash-change path does not run
`takeExt` (checked: setting `location.hash` in a loaded tab left the marker empty), so a fresh load is needed.

**Reproduction** (`r22-cdp.py p1d`, fresh store): Mallory's GitHub flow left pending, her tab closed; a new
tab navigated straight to `/#view=login&ext=pending` (never went to a provider):
```
plain-link tab marker: '1'
plain-link tab sees: … (alice-gh). | Create an account for it, or sign in another way to add it to the account you already have. | Create an account | Sign in another way | Cancel
```

**Recommended fix**: the callback puts a one-time nonce in the fragment (`&ext=pending&n=<nonce>`) and stores
its hash in `ExtPending`; the web stores the nonce (not `'1'`) in `sessionStorage`; `GET /ext/pending` and
`POST /ext/link` / `create` require it (header). A planted link cannot know it, and with R22-01's binding the
victim's own unrelated sign-in never receives it. Residual stays as r21 stated it (a tab left open on the
screen by the previous person).

**Fix** (1154a87, bc868ac; done): the callback that leaves a pending identity sends the tab
`#view=…&ext=pending&n=<nonce>` (32 random bytes, b64url, in the fragment, so it never reaches a server;
`Referrer-Policy: no-referrer`) and stores only its SHA-256 in `ExtPending.tab`. A continuation (R22-01)
replaces it with a new nonce, so the old one stops working. `GET /api/v1/auth/ext/pending`, `POST …/create` and
`POST …/link` need the nonce in `X-Mg-Ext-Nonce` (`extroutes::NONCE_HEADER`), else 403 `ext_tab`. `DELETE
…/pending` (forget it) does not need it. Web: `takeExt` stores the nonce (43 b64url chars, else nothing) under the
same `sessionStorage` key instead of `'1'` and removes `n` from the URL; `api.extPending/extCreate/extLink` send
it; `refreshExtPending` asks only when the tab holds one. A link to `#…&ext=pending`, or with a made-up `n`,
shows nothing. Tests: `a_link_with_ext_pending_cannot_show_the_waiting_login` (P1b inverted: signed in or out,
without the nonce `GET` and `create` are 403 `ext_tab`; the provider's tab, with it, is shown the login; the
Location is `#view=login&ext=pending&n=<43 chars>`). Browser: `planted` (P1d inverted: the plain link sets no
nonce and shows no create-or-link screen; a made-up nonce is 403). Residual as r21 stated it: a tab left open
on the create-or-link screen (or the account page's prompt) is reused by whoever sits down next, within 10
minutes. A "sign in another way" by an email link opens a new tab from the mail app, and that tab has no nonce.
The prompt then shows in the original tab after a reload, not in the new one, as in r21.

### R22-03 (Info, confirmed server-side; browser race suspected): the old cookie racing the new one

**Where**: `crates/modgrad-obs-server/src/portal.rs:670` (`methods`) and `:1014` (`me`) set
`Set-Cookie: mg_session=<the request's cookie>` to slide it; `portal.rs:675` (`logout`) ends only the
request's cookie.

**What**: (a) a `/me` or `/auth/methods` response computed with the old cookie just before a rotation, but
delivered after the rotating response (another tab, a separate connection or HTTP/2 stream), writes the dead
old cookie back into the jar: the browser is signed out right after proving itself. Fails closed; no access is
gained. (b) A `/logout` already in flight with the old cookie clears the jar (good) but cannot end the rotated
session, which stays alive server-side for `session_days` with nobody holding its cookie (an orphan in the
session list; not reachable by anyone).

**Reproduction** (`p3_rotation_and_echoes`):
```
P3 rotated: old alive false, new alive true
P3 /me (computed before) echoes old cookie: true
P3 logout with old cookie: 204 No Content clears jar: Some(""); new session still alive: true
```
The browser ordering half is not driven (needs controlled delivery order); per RFC 6265 the later
`Set-Cookie` wins.

**Recommended fix**: slide only when it changes something and never echo a cookie the store no longer has:
in `me`/`methods`, set the cookie only if `st.auth.session_state(&c)` is still `Some` at response time (narrows
the window), or stop echoing (the server already slides `expires`; send `Max-Age` refreshes only from the
sign-in routes). For (b): accept it. The orphan is unreachable (nobody holds its cookie), expires with
`session_days`, shows in the sessions list, and `DELETE /me/sessions/:id` ends it. Do not let the old cookie
end the new session (a tombstone pointing at it): that gives a dead, possibly stolen, copy power over the
live session, which is the class rotation closes.

**Fix** (1154a87, bc868ac; done, (b) **against this recommendation, by the owner's decision**): (a) `me` and
`methods` (`portal.rs`) set no cookie. Only responses that issue a cookie set one: sign-in, rotation,
`create`/`link`, and the clearing on sign-out and account deletion. A `signed_out` 401 sets none either, so
a request with a dead old cookie can neither write it back nor clear a newer one. Consequence: the server
still slides `expires`, but the browser's copy now lasts `session_days` (30) from its last issue (sign-in or
rotation), not from its last use. An active user is asked to sign in again 30 days after the last sign-in or
re-proof. (b) `Session.family` (random, kept across rotation; empty for sessions stored before r22, which then
end alone and get a family when they rotate). `rotate_session` keeps the old cookie's hash as retired
(`Db.retired`, memory only) for `RETIRED_SECS` = 300 s. `end_session` (sign-out) with a live or retired cookie
ends the whole family, and `end_session_id` (revoke from the list) ends the family too. The cost the review
names is accepted, bounded to 5 minutes after each rotation: a stolen copy of the old cookie can sign the
owner out (damage, no access; the same class as `DELETE /me/tokens/:id` with a stale cookie, which r22 already
accepts). After 5 minutes, or after a restart, the old cookie names nothing. Tests:
`reads_never_send_back_the_request_cookie` (`/me` and `/auth/methods` signed in: no `mg_session`; with the
rotated-out cookie: no `Set-Cookie` at all); `sign_out_with_a_just_rotated_cookie_ends_the_new_session_and_the_family_keeps_its_start`
(P3 inverted: the logout with the old cookie clears the jar and ends the new session; revoking by id ends the
family; another session of the same account stays); `account::tests::review_r22_session_families` (retired
cookies of a family twice rotated, expiry of the retired entry, sessions without a family); `tests/portal.rs`
`methods_passkeys_and_app_paths` and `mounted_under_a_path_prefix` now check the cookie attributes on the
sign-in response and that `/auth/methods` sets none. The browser ordering (a)
was not driven.

### R22-04 (Info, confirmed): display names that render blank, Cf outside the list

**Where**: `crates/modgrad-obs-server/src/auth.rs:255` and `:264` (`invisible_format`).

**What** (`p4_display_names`, `VerifiedIdentity::cred().label()`): RLO is removed as intended; these pass:
U+3164 Hangul filler, U+2800 braille blank, U+3000 and plain spaces (a name of only these is not "empty", so
the label is blank instead of the issuer title: end to end `{"display":"ㅤ",…}`); Cf characters not in the
list: U+1BCA0 (shorthand format controls), U+13430 (Egyptian format controls), U+0890; also U+034F CGJ,
U+FE0F variation selector, U+2028 line separator. HTML is inert (Solid text binding, `<img …>` kept as text);
length is capped at 100.

**Reach**: low. Hugging Face's display is `preferred_username` (`idp.rs:374`) and GitHub's is `login`, both
ASCII usernames; the free-text `name` is used only when `preferred_username` is absent. Homoglyphs are out of
reach for the same reason; look-alike ASCII names (`rn` for `m`, `alice-gh` vs `alice_gh`) are not, which is
why the age text and R22-01/02 matter more than the filter.

**Recommended fix**: since both providers' usernames are ASCII, allow-list `[A-Za-z0-9._-]` (and a space for
the `name` fallback, trimmed), else show the issuer title; keep the Cf filter as defence in depth.

**Fix** (1154a87; done, by category instead of an ASCII allow-list, by the owner's choice): `auth::clean_display`
drops every code point whose general category is Cc, Cf, Cs, Co or Cn. The categories come from the Unicode 17
tables of `unicode-properties` 0.1.4 (new dependency, no dependencies of its own), not a list kept in our code.
It also drops the rest of Default_Ignorable_Code_Point (Other_Default_Ignorable_Code_Point and
Variation_Selector from PropList.txt: Hangul fillers U+115F, U+1160, U+3164, U+FFA0, the CGJ, the Khmer inherent
vowels, the Mongolian free variation selectors and the variation selectors). Runs of whitespace (U+2028 included)
become one space, the ends are trimmed, and the result is at most 100 chars. A name left with only spaces and
U+2800 is blank. `VerifiedIdentity::cred` falls back to the provider's subject (cleaned) when the display name is
blank or absent (before, an absent name showed the issuer title): the Hugging Face `sub`, or GitHub's numeric id. The broker (`idp.rs`) takes `preferred_username`, else
`name`, whichever is not blank once cleaned. Test: `a_display_name_that_renders_blank_shows_the_login_or_subject`
(every P4 blank case → the subject; U+1BCA0, U+13430, U+0890, U+034F, U+FE0F, U+E0100, U+180B, U+202E, U+E000
dropped; U+2028 → space; ordinary names such as `Zoë Ångström 李` kept; HTML stays text; 500 chars → 100; end to
end a Hangul-filler Hugging Face name shows `blank-sub`, a GitHub login of format characters shows `31337`). The
r21 test `a_display_name_loses_invisible_format_characters` still passes. Look-alike ASCII names are not
addressed (out of reach of any filter); the age text and R22-01/02 cover that case.

### R22-05 (Info, suspected): resolver drift and the step-5 counter

**Where**: `deploy/app/lxc/nftables.conf:48-49`, `deploy/app/lxc/README.md` steps 4-5.

The rules are right (see Checked and sound). Two operational traps, not checked on CT 7470 (out of scope):
(1) Proxmox rewrites a CT's `/etc/resolv.conf` at each start from the CT's `nameserver` option, or from the
host's resolv.conf when that option is unset, unless `/etc/.pve-ignore.resolv.conf` exists. If the host's
resolvers change, every external sign-in fails closed after the next CT reboot. Fix: pin it (`pct set 7470
--nameserver "1.1.1.1 9.9.9.9"`) and say so in step 4. (2) If `hosts:` in `/etc/nsswitch.conf` names
`mdns4_minimal`/`mdns`, uid 990 sends multicast to 224.0.0.251:5353, which the chain drops and counts (measured
below), so step 5's "counter must read 0" would false-alarm. Fix: step 4 also checks `grep ^hosts:
/etc/nsswitch.conf` is `files dns` (Debian's minimal CT template has no libnss-mdns).

**Fix** (c2b0a0e; documentation, no code): README step 4 now says that the CT's Proxmox `nameserver:` option
must name the same addresses as the nftables DNS set, because Proxmox rewrites `/etc/resolv.conf` from it at
every start. It also says that `hosts:` in `/etc/nsswitch.conf` must be `files dns` with no mDNS module, and it
adds `pct config 7470 | grep '^nameserver'` and the nsswitch check to the commands. The owner checked the live
CT 7470 on 2026-11-01: `nameserver: 1.1.1.1 9.9.9.9` is pinned and nsswitch has `hosts: files dns`, no mDNS.
Test: none (documentation; nothing touched the CT).

### R22-06 (Info, confirmed by code, partly run): side effects of rotation

* **Other tabs**: a request already in flight with the old cookie when a re-proof rotates gets 401
  `signed_out`; `onSignedOut` (`obs/web/src/stores/account.ts:126`) clears the account state and, on the account
  page, toasts "your session ended; sign in again" and goes to login, while the jar already holds a valid
  cookie. A reload fixes it. Not driven in a browser.
* **Live streams**: `sse` re-checks `viewer(&h_at_open)` every 10 s (`v1.rs:702`); after a rotation the old
  cookie names no session, so every open stream in every tab gets `revoked` and closes. `liveClient.ts` has
  no `revoked` handler; `EventSource` reconnects with the jar's new cookie and the client emits `resync`.
  Correct, one resync per re-proof; the event name is misleading. Not run end to end.
* **Session list**: `rotate_session` (`account.rs:461`) sets `created: now`; the list loses when the browser
  first signed in.
* **Persist failure halfway**: the swap is made in memory, then `persist` fails, the route answers an error
  and no cookie: the browser is signed out (old cookie dead); on restart the disk has the old session. Fails
  closed.
* **Concurrent re-proof** (`p3`): a callback whose flow began in the new session but which arrives with the old
  cookie is `ext_other_session` (the old cookie is signed out, the flow had an account): fails closed, nothing
  rotates twice.
* `Auth::mark_proven` (`account.rs:447`) is now called only by a unit test; remove it so no later route
  re-introduces in-place freshness.

**Fix** (1154a87, bc868ac; partly done, the rest documented):
* Other tabs (done; checked by `tsc` only, not driven in a browser): on any 401 the web store asks
  `GET /auth/methods` once before treating it as a sign-out. That route answers 200 signed in or out, so this
  cannot loop, and concurrent 401s share one check. If the jar's cookie (the rotated one) is signed in, the store
  reloads the account and shows nothing. Only a real sign-out clears the state and shows "your session ended".
* Live streams: unchanged. After a re-proof each open stream gets `revoked` once; `EventSource` reconnects with
  the jar's new cookie and the client resyncs. This is correct, and the event name is misleading.
* Session list (done): `rotate_session` keeps `created` (the start of the session's lineage) and the `family`.
  Test: `sign_out_with_a_just_rotated_cookie_ends_the_new_session_and_the_family_keeps_its_start` (`created`
  is the same before and after rotation; the list has one entry, with a new id).
* Persist failure halfway (done, not tested: the store has no fault hook): `rotate_session` logs a store write
  error and returns the new cookie. The rotation stands in memory and the browser stays signed in with a valid
  cookie. If the server restarts before the next successful write, the disk still has the old session: the old
  cookie works again (stale, so it gets `reauth` on every fresh-gated route) and the new one does not.
* Concurrent re-proof: unchanged; it fails closed.
* `mark_proven` (done): removed. `review_r7_account_rules` now checks the same freshness rule through
  `rotate_session` (the old cookie dies, the new one is fresh).

## Checked and sound

Rotation (focus 1):

* `rotate_session` has exactly one caller, `finish_core`'s branch for "a credential of this account proven
  again in its own session" (`linked == false`, same account). Linking a new credential needs a fresh session
  already and does not rotate; signed out creates a session; another account's credential is `cred_taken`.
  Every re-proof route goes through it: passkey login and registration, zafu, email link, `ssh login` link,
  external callback, `ext/link` of an identity the account already holds.
* The swap is under one write lock (remove old, insert new); the new token is 32 random bytes; the account,
  opening credential (`cred`, so removing that credential still ends it) carry over; `proven`/`proven_cred` are
  the re-proven credential. An old cookie with no live session is `signed_out` everywhere.
* **Stale stolen cookie, every route** (`p2_stale_cookie_sweep`, session backdated past `REAUTH_SECS`): token
  mint, visibility change, handle change, SSH key add, account delete, `ext/link` → 403 `reauth`; adding the
  attacker's own email by an emailed link requested with the stale cookie → `reauth` at consume. No notice
  can be suppressed (there is no route that removes notices; adding and removing methods both need fresh).
  An owner's re-proof in the same browser kills the copy (R21-01 test and `p3`), whatever started it
  (link from mail, an emailed link the attacker requested to the owner's address).
  Pre-existing, not in the r21 diff, `need_session` only: `DELETE /me/tokens/:id` (204: a stale cookie can
  revoke the owner's tokens: damage, not access), `DELETE /me/sessions/:id`, `POST /me/projects` (201),
  `POST /me/claim`, `POST /auth/email`; reads (`GET /me` lists sessions and token ids).
* Challenges and links are bound to the **account**, not the cookie (`Zafu{account}`, `PasskeyRegister
  {account}`, `EmailTok.requested_by`, `ExtFlow.account`, `ExtPending.account`), so a rotation in another tab
  does not break a flow in progress. Signed URLs and project tokens are not tied to the session; rotation
  moves no epoch (deliberate: not a sign-out; the stolen copy's URLs lived the same before r21).
* CSRF has no per-session token to invalidate (Fetch Metadata / Origin rule).
* `start` signed in: `none`, `cross-site`, `same-site` and header-less are refused (r21 tests pass); the
  "signed in" test is syntactic (a well-formed `mg_session` present, even a dead one), which fails closed.

Pending identity (focus 2):

* Started signed in: `GET /ext/pending`, `link`, `create` from another account or signed out are 409
  `ext_other_session`; `link` checks freshness first. Sign-out clears both `__Host-` cookies and takes both
  entries. A remote attacker cannot plant a pending identity in a victim's browser: the callback needs the
  victim's flow cookie and its state (cross-site start refused; signed-out `none` start yields the victim's
  own provider identity).
* 10-minute limit: the entry's TTL and `Max-Age=600` agree; a newer callback replaces the older entry.
* `/ext/pending` sends no CORS headers; `age` is computed server-side from `started`.
* The `takeExt` hint is not read on `hashchange` (only at load).

Broker (focus 3):

* `WAITERS` (64) is taken with `try_acquire` after the line is read; the wait and the call share one
  `timeout(deadline)`; the permit is released when a worker is taken or the deadline fires; the app's client
  never half-closes (no `shutdown`), so the `try_read == 0` check cannot drop a live request; `ACCEPT_BACKOFF`
  is a sleep in the accept loop only. The r21 tests pass. A client that hangs up while queued holds its waiter
  permit until a worker frees or the deadline (≤ 25 s): bounded.
* Tried (`p5`): the providers list (a broker call in the same queue) while 16 Hugging Face begins hang on a
  20 s discovery, right after the 60 s list cache expired: the list survived and a GitHub callback completed
  (after 6.4 s). Not reproduced as an outage.

nftables (focus 4), measured in a user+net namespace with per-rule counters:

```
uid 990 udp 1.1.1.1:53 -> dns-udp accept (1)      uid 990 tcp 9.9.9.9:53  -> dns-tcp accept (1)
uid 990 tcp 1.2.3.4:443 -> 443 accept (1)
uid 990 udp 8.8.8.8:53, tcp 8.8.8.8:53, udp 1.1.1.1:443, tcp 1.1.1.1:80, udp 224.0.0.251:5353 -> drop (5)
uid 989 udp/tcp 1.1.1.1:53, udp 9.9.9.9:53, udp 10.9.9.1:53, tcp 1.2.3.4:443 -> drop (5)
uid 989 udp 127.0.0.1:53 -> lo accept (no listener: systemd-resolved inactive per R21-04)
other uid (1000) udp 1.1.1.1:53 -> sent (policy accept: host tools unaffected, as r17)
```

The DNS exception is scoped to uid 990 and to udp/tcp 53 at the two addresses; uid 989 has no DNS (and no
other) egress, only loopback, which has no resolver; the 989 lines are r17's with the uid swapped and come
after, and do not interact with, the 990 lines. README migration: snapshot after stop and before `chown -R`;
mp0 named; rollback order (mount back, old units and firewall, reboot, `rmdir /var/lib/modgrad`, then
enable) is correct.

Regressions (focus 5), diff 0bfaf58..e09fc6a (`account.rs`, `auth.rs`, `broker.rs`, `extid.rs`,
`extroutes.rs`, `idp.rs`, `onboard.rs`, `portal.rs`, web store and account view, deploy files):

* `no_fetch_metadata` page: base URL and provider title are HTML-escaped (`onboard::esc`, now `pub(crate)`)
  in a double-quoted attribute; `no-store`; no flow cookie.
* `link` now checks freshness before the pending identity (a stale session gets `reauth` instead of 409/410):
  benign, and the pending identity is kept for the retry.
* JWKS re-read (`idp.rs`): `refetched` only on success, `refetch_failed` gates 5 s, single flight kept.
* No other behaviour change found; the regression suites pass.

## Verdict

**Enable after R22-01 and R22-02 are fixed (small, server + web).** The r21 core fix holds: session rotation
on re-proof is in one place, covers every re-proof route, and a stale stolen cookie gets nothing durable (every
fresh-gated route measured). R21-03/04/05/06/07 fixes check out, and the nftables rules now have a measured
yes: uid 990 reaches DNS only at the two resolvers, uid 989 reaches nothing. What is left is the R21-02 class
(a shared browser): the "only the tab that came back from the provider" control does not hold, because the
server hints `&ext=pending` after an unrelated Hugging Face/GitHub sign-in (R22-01) and any link can set the
marker (R22-02). Both are Low (same browser, 10 minutes, the victim presses "Add it" past a warning), but they
undo the control r21 just added, on the primary button. R22-03..06 are Info and can follow; R22-05's resolver
pin belongs in step 4 before the first real sign-in.

After the fixes (1154a87 server, bc868ac web, c2b0a0e deploy and browser script): every finding is addressed;
see each **Fix** line. R22-01/02 are closed in the server (the nonce) as well as in the web app, and are checked
in a real browser. Not done:
* the browser ordering race of R22-03 (a) and the other-tab recovery of R22-06 were not driven in a browser;
* the persist-failure path of R22-06 has no test;
* probe P5 (the providers list under a slow provider, 61 s of waiting, not a finding) was not made a test.

## Test run

`MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server` after 1154a87: 26 test binaries, 255 tests, 0 failed.
Of these, `external_id` has 34 (27 before, plus 7 for r22), `portal` 24, `idp_broker` 17, and the lib unit
tests 77 (with `review_r22_session_families`). `npm run build` (tsc and vite) in `obs/web` passes.
`scripts/obs_ext_browser.py all` against `modgrad-server` on 19311, the `fake_idp` example on 19312 and headless
Chromium 156 on 19310: 16 checks, 0 failed. The processes were stopped and the scratch directory was removed.
