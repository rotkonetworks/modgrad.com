# Security review round 25: the r24 fixes to external identity sign-in (2026-11-01)

Target `obs-merge` at 15412de (r24 fixes: cdc0653 server, 6e2db6d web + `scripts/obs_ext_browser.py`, 15412de
docs). Diff reviewed: 565c4c5..15412de. Nothing was deployed. No live server and no real provider were used.

## Method

Every finding was reproduced by a probe that ran, unless it is marked **suspected**.

* **Scratch worktree**: `tmp/r25`, detached at 15412de. It was removed at the end. `obs-merge` was not modified.
* **Server probes**: `tests/r25_probe.rs`, built on the `external_id.rs` harness (real router, real broker
  over a unix socket, fake provider), on a multi-thread runtime. The probe section is kept as `tmp/r25-probe.rs`
  (Q1-Q3).
* **Real browser**: `modgrad-server --listen 127.0.0.1:19361 --public-url http://localhost:19361 --static <tmp/r25
  obs/web/dist>` and `fake_idp` on 19362. Headless Chromium 156.0.8078.47, started with `--headless=new
  --disable-extensions --remote-debugging-port=19360`. The probes are `tmp/r25-cdp.py` (B1-B4, log
  `tmp/r25-cdp.log`). Each probe got a fresh server root.
* **Regression**:
  * `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast`, run twice (`tmp/r25-test1.log`,
    `tmp/r25-test2.log`).
  * `scripts/obs_ext_browser.py all` with `OBS_CDP_PORT=19360 OBS_APP=http://localhost:19361
    OBS_RESTORE_CDP_PORT=19363` (`tmp/r25-browser1.log`). The script's own `restore` Chromium also uses
    `--disable-extensions`.
* **Fix check**: the R25-01 fix was prototyped in the scratch worktree (`tmp/r25-pageshow.patch`). B1 and B4 were
  rerun against it (`tmp/r25-cdp-fixed.log`), and so was the full browser script (`tmp/r25-browser-fixed.log`).

All processes were stopped by their PIDs.

The probe files are kept as `tmp/r25-probe.rs` and `tmp/r25-cdp.py` and are not committed. The probes became
regression tests that assert the fixed behaviour, named under each finding's **Fix** line: Q1 became
`concurrent_links_of_one_pending_identity_succeed_once`, B1 and B4 the `bfcache` scenario of
`scripts/obs_ext_browser.py`, and B3 its `denied` scenario.

## Threat model

Same as r21-r24:
* a remote web attacker;
* a holder of a stolen `mg_session`;
* a same-browser attacker, on a shared or kiosk browser before or after the victim;
* a many-address attacker;
* a local non-app process on the CT.

Out of scope: a compromised provider, broker or app binary, TLS, and browser extensions.

r24's framing still holds. Every ticket and nonce route first needs the browser's HttpOnly
`__Host-mg_ext_pending` cookie. So the focus-1 questions reduce to the same browser. The question for this round
is which same-browser paths still reach a waiting login after the nonce moved into page memory.

## Findings

Fixes: b50d0b2 (server and tests), b284d9a (web, browser script), this commit (README, design doc, this file); each
finding ends with a **Fix** line naming what was done and its test.

| ID | Severity | Status | Title |
|---|---|---|---|
| R25-01 | Low | confirmed (real browser), fix prototyped and verified | Back/forward cache: the in-memory nonce survives in a page that was navigated away from. Back gives the next person a live create-or-link screen with no warning |
| R25-02 | Info | confirmed (probe) | `link` still takes the entry without checking that it got it. Concurrent links of one pending identity both answer 200 |
| R25-03 | Info | confirmed (code + browser) | Enablement checklist item 8's "gone after a reload of the first tab" cannot fail since R24-01. Step 4 does not say the uid-989 move must come first |
| R25-04 | Info | confirmed (browser) | A provider denial during "sign in another way" ends the waiting login safely, but the message does not say the first login must be started again |

### R25-01 (Low, confirmed): bfcache restores the create-or-link page with its live nonce

**Where**
* `obs/web/src/stores/account.ts:63-88`. `tabNonce` is a module variable, and `claimExt` is the only place that
  says "interrupted". It runs only on a fresh document load, in `initAccount`.
* The app's HTML is served without `Cache-Control` (`curl -D- /` shows none) and without an `unload` handler,
  so Chromium can keep the page in the back/forward cache.
* A page restored from the bfcache keeps its JS heap, so `tabNonce` comes back, and no `initAccount` runs.

**What** R24-01 moved the nonce into memory so that a reload, a session restore, Ctrl+Shift+T or a duplicated
tab carries none. A Back navigation that the bfcache serves is not on that list, and it brings the live nonce back:
1. The victim's first-time GitHub sign-in reaches create-or-link. The victim then leaves that page in the same
   tab, in either of two ways:
   * (B1) "Sign in another way" → "Continue with Hugging Face", then stops at the provider's page (does not
     log in there, or the provider fails);
   * (B4) types or clicks to any other site.
2. The victim walks away from the browser, believing they left the page.
3. Within the identity's 10 minutes, the next person presses Back.

The create-or-link page comes back from the bfcache, with no new document request. It shows no
"interrupted" message and offers Create. The nonce still answers 200, and Create makes an account that the
victim's GitHub opens. This is the R23-01(a) pre-hijack, as in R24-01, and the person who creates the account
again sees no age warning.

**Reproduction** (`tmp/r25-cdp.py`, Chromium 156 headless):
```
B1 history: [..., 'http://localhost:19361/#view=login', 'http://127.0.0.1:19362/oauth/authorize?...'] current 3
B1 restored from bfcache (no new document request): True
B1 shows create-or-link: True | interrupted: False
B1 old nonce GET /ext/pending: 200
B1 pressed Create; creds: [['github', 'alice-gh (GitHub #4242)']]
B4 bfcache not used: []
B4 shows create-or-link: True | interrupted: False
B4 old nonce GET /ext/pending: 200
B4 next person pressed Create; creds: [['github', 'alice-gh (GitHub #4242)']]
```
In B1 the provider's authorize request was failed with CDP `Fetch.failRequest`, because the fake provider
approves at once. A real provider's login page needs no such step: the bfcache eligibility of the app's page
does not depend on the page that follows it.

**Reach**: same browser, within 10 minutes, and the tab must still be open. It is close to the accepted
"tab left open" residual. It differs in two ways:
* The tab is not showing create-or-link. It shows the provider, or wherever the victim went.
* In B1 the victim did what the screen asked ("sign in another way").

r24's "Checked and sound" said "bfcache and Back: `replaceState` rewrote the entry". That covers the ticket in
the URL, not the in-memory nonce. This is not a regression: before r24 the nonce was in `sessionStorage`, and
Back restored it with or without the bfcache. But it is a path that r24's fix and §4.4's wording ("carries none")
do not cover. Low, the same rating as R24-01.

**Fix** (web, a few lines; prototyped in `tmp/r25-pageshow.patch`): on `pageshow` with `event.persisted` and a
nonce held, do what a reload does:
```ts
window.addEventListener('pageshow', (e) => {
  if (!e.persisted || !tabNonce) return;
  forgetExtTab(); setExtPending(null);
  if (!extError()) setExtError(EXT_INTERRUPTED);
  void api.extCancel().catch(() => undefined);
});
```
* With the prototype, B1 and B4 show "interrupted", offer no Create, and the old nonce gets 404
  (`tmp/r25-cdp-fixed.log`).
* `obs_ext_browser.py all` still passes, 48 of 48, including `legit`'s provider continuation, which is a new
  document and not a bfcache restore.
* Do not use `pagehide` to send the DELETE. "Sign in another way" with a provider leaves the page through
  `pagehide`, so that would end the login it is continuing.
* `Cache-Control: no-store` on the HTML alone is not a fix: Chromium is rolling out bfcache for no-store pages.
* A side effect of this fix, in the safe direction: after a *successful* provider continuation (a new document,
  a new nonce, the add prompt showing), the old create-or-link page may still be in the bfcache as an earlier
  history entry. Pressing Back onto it fires the handler with the stale nonce. Its DELETE needs only the cookie,
  so it ends the login that the newer page is waiting to add. This is a nuisance only, in the same class as
  "reload loses it". Accept it and say so. Do not fix it by requiring the nonce on DELETE: the interrupt is
  cookie-only on purpose.
* Regression test: add B1 and B4 to `scripts/obs_ext_browser.py` as a `back` scenario, and assert the side effect
  above (Back after a continuation says "interrupted", and the add prompt is gone).
* Docs: add "a page restored by Back (bfcache)" to §4.4's list.

**Fix** (b284d9a web, b50d0b2 header; done): `obs/web/src/stores/account.ts` listens for `pageshow`; on
`persisted` with a nonce held it runs `interruptExt()`, the same path a reload takes (`claimExt`'s no-ticket
branch now calls it too): forget the nonce, say "interrupted", `DELETE /api/v1/auth/ext/pending`. Nothing is
sent on `pagehide`. The accepted side effect (Back onto the old page after a successful continuation ends the
newer waiting login) is recorded in §4.4. As defence in depth the server sends `Cache-Control: no-store` on the
app's HTML documents (`headers_layer`, the app-page branch that also sets COOP; not on assets, downloads or the
API, whose policies are unchanged). It is compatible with COOP/COEP/CORP, which do not interact with caching, and
with the caching design: the shell had no cache header before, the hashed assets still have none from the
server, there is no service worker, and `deploy/app/lxc/app.modgrad.com.nginx` proxies the shell from
modgrad-server and adds no headers, so the header reaches the browser. In Chromium 156 with the header, Back
loads the page afresh (the reload path runs); with the header removed, Back is a bfcache restore and the
`pageshow` handler runs. Tests:
* `scripts/obs_ext_browser.py bfcache`: B1 (to the provider from "sign in another way", its page not finished)
  and B4 (to another site), each as served and again with the app documents' `Cache-Control` removed over CDP
  (`Fetch.continueResponse`), where it asserts that Back was a bfcache restore. Each asserts "interrupted", no
  Create, and 404 for the old nonce. It also asserts the side effect: Back after a continuation says
  "interrupted", and the add prompt is gone. With the `pageshow` handler disabled, the stripped runs fail 7
  checks (the old nonce answers 200).
* `tests/isolation.rs` `the_app_shell_is_not_stored_and_its_assets_are_left_alone`: `/`, `/login`, `/account`
  and `/index.html` carry `no-store` (and COOP/COEP still); `.js` and `.wasm` carry no `Cache-Control`.
* README checklist item 6 gains "Sign in another way → provider, stop, Back: interrupted, no Create".

### R25-02 (Info, confirmed): `link` takes the entry without checking that it got it

**Where**: `crates/modgrad-obs-server/src/extroutes.rs:501-509`. `pending_of` peeks the entry. Then
`st.auth.take_challenge(id)` runs and its result is ignored, and `finish_core` runs anyway.

R24-02 made `claim`, `renew_ticket` and `create` change the entry in place, and `create` guards against a second
`create`. `link` has no such guard.

**Reproduction** (`r25_q1`: 150 rounds, 4 concurrent `link` calls, each with the same session, pending cookie and
nonce):
```
Q1 150 rounds of 4 concurrent links: rounds with >1 success 97, successes 247, successes that rotated the session (linked=false) 97
```
Q2, the control: 4 concurrent `create` calls, 100 rounds, gave exactly one success every round.

**Reach**: none harmful.
* The extra 200 is the "credential proven again" path: `linked=false`, the session rotates, and no second
  notice is sent.
* It needs the tab's nonce and a fresh session of the account the identity is bound to.
* The web disables the button while busy.
* A non-continuation sign-in racing a `link` is linearizable at `pending_of`, the same as for `create`.

**Fix** (optional, one line): `if st.auth.take_challenge(id.as_bytes()).is_none() { return Err(no_pending()) }`.
Better, hold the entry in place as `create` does, so a refused `finish_core` (a race with removal elsewhere) does
not lose it. Assert one 200 in a race test.

**Fix** (b50d0b2; done, the in-place hold): `link` holds the entry as `create` does
(`Auth::update_challenge` sets the tab nonce aside if it matches; otherwise `410 ext_expired`). It takes the
entry only after `finish_core` succeeds; on a refusal it gives the nonce back, unless a sign-in ended the entry or
a continuation renewed it meanwhile. Tests (`tests/external_id.rs`):
`concurrent_links_of_one_pending_identity_succeed_once` (Q1: 60 rounds of 4 concurrent links, exactly one 200 per
round, the losers 410 or 404) and `a_refused_link_keeps_the_pending_identity` (the login was taken by another
account meanwhile: link is refused and the tab still holds the pending identity; before, it was lost). Both fail
on the old code.

### R25-03 (Info, confirmed): two problems in `deploy/app/lxc/README.md`

1. **Checklist item 8, last bullet** (`README.md:179`): "A second account's sign-in in another tab ends it (the
   waiting login is gone after a reload of the first tab, 404)". Since R24-01, reloading the first tab ends the
   login itself, through the "interrupted" DELETE. The check therefore passes even if the second sign-in did not
   end it. Replace it with: do not reload the first tab, press Create (or Add) there, and it must fail ("this
   sign-in expired" or 404).
2. **Step 4's `systemctl restart modgrad-app` with the new unit** (`README.md:117-127`). The unit has
   `User=modgrad-app`, uid 989. Step 3 creates only the broker's user. The uid-989 move ("Moving the live CT off
   DynamicUser", `:196`) appears after the checklist and is not referenced from step 4.
   * If the CT is still on DynamicUser, step 4 restarts the app into a missing user (the unit fails), or into the
     mount-rename failure that section describes.
   * **Suspected** only: the live CT's state was not checked.
   * Fix: one line at the top of step 4: "the app must already run as uid 989 (see 'Moving the live CT off
     DynamicUser'); `ps -o uid -C modgrad-server` shows 989".

The rest of the checklist matches the code:
* the redirect URIs, `/auth/ext/{hf,github}/callback`;
* the name beside the `sub`;
* the GitHub numeric subject;
* the cookie names: `__Host-mg_ext`, `__Host-mg_ext_pending`, and `mg_session` for item 9;
* claim answering 200 once, and the reload message.

After R25-01 lands, item 6 should add: "Sign in another way → provider, then Back: says interrupted, no Create."

**Fix** (the docs commit; done): item 8's last bullet now says to press Create (or Add) in the first tab **without
reloading it**, and that it must fail ("this sign-in expired" or 404) and add nothing. Step 4 opens with "the app
must already run as uid 989: do 'Moving the live CT off DynamicUser' first", with the `ps -o uid= -C
modgrad-server` check. Item 6 gains the Back check above. Test: none automated (a manual checklist); the live CT
was not touched, so the step-order point stays **suspected**.

### R25-04 (Info, confirmed): provider denial during "sign in another way" fails safe

**Where**: `obs/web/src/stores/account.ts:76-83` (`claimExt`'s no-ticket branch: forget, interrupt, DELETE) and
`:93-98` (`takeExt` sets `extError` from `ext_error` first, so the "interrupted" text is suppressed).

**Reproduction** (B3):
1. A pending GitHub login.
2. "Sign in another way" → "Continue with Hugging Face". The provider is held. Then the HF callback is opened with
   `error=access_denied` and the flow's state.

The server spends the flow and answers `#ext_error=ext_denied`. The page has the "a login waited" mark and no
ticket, so it ends the waiting login (DELETE). It shows only "You chose not to continue, so nothing was changed."
It offers no Create, and the old nonce gets 404.

So it is safe. The message does not tell the person that the GitHub login they were adding is gone and must be
started again. Optional wording: append "Start the GitHub sign-in again if you still want to add it" when the mark
was set.

**Fix** (b284d9a; done): the tab's `sessionStorage` mark now holds the waiting login's provider name once
`/ext/pending` has answered ("GitHub" or "Hugging Face", checked against that list when read; still no secret).
When a tab with the mark comes back without a ticket and a provider error is already shown, the page appends "The
login that was waiting to be added has ended too: start the GitHub sign-in again if you still want to add it."
Test: `scripts/obs_ext_browser.py denied` (B3: the continuation's flow state answered with
`error=access_denied`): the page says "You chose not to continue" and "start the GitHub sign-in again", offers no
Create, and the old nonce gets 404.

## Checked and sound

Focus 1: the memory-only nonce and the interrupt mark.
* **Reload, session restore, and new documents**: `obs_ext_browser.py`'s `reload` and `restore` pass. The
  restored tab and the reloaded tab hold no nonce, say "interrupted", offer no Create, and the old nonce gets 404.
* **`window.open` with an opener** (B2, run with a user gesture so the popup is allowed):
  * The copy has no nonce and loads as a plain sign-in page. It ran the interrupt, so it must have had the copied
    `sessionStorage` mark. That is shown by its effect, not observed directly: the mark was already cleared by the
    time it was read, and the opener's nonce answers 404 afterwards.
  * This is the stated "tab A's reload ends tab B's login" behaviour, and the safe direction. The app opens no
    same-origin window with an opener, so it needs script in the tab.
* **Cross-site interrupt**:
  * A cross-site page cannot set the app origin's `sessionStorage`. It cannot send the DELETE either: a
    cross-origin `fetch` DELETE needs a preflight that no CORS layer answers, a form cannot send DELETE, and the
    route is under `csrf_layer` anyway (`portal.rs:1259`, with the `route_layer` at the end of `routes()`).
  * It can end a waiting login only through the known email-link login CSRF (r24, accepted), or by navigating a
    tab it already controls, which loses the in-memory nonce anyway.
  * Every interrupt path ends a login. None keeps one alive or moves it.
* **Shared pending cookie**: there is one pending identity per browser, and a newer callback replaces the older.
  * The worst a tab-A interrupt does to tab B is end B's login.
  * A DELETE racing B's `create`: either `create`'s in-place hold fails (410), or `create` has already set the
    tab aside and completes. Nothing comes back afterwards. Q3 checked the analogous sign-in race: 0 of 150
    survived.
* **A history row's ticket in a tab with the mark**: the claim fails, so no interrupt runs. Nothing is reachable,
  because the ticket is spent and the old nonce is in no live page.

Focus 2: `Auth::update_challenge`.
* **Locking**: one `db.write()` for the whole closure.
* **No re-entry**: no closure takes the DB lock again. They call `nonce_matches` (SHA-256), `secret`/`ticket`
  (`/dev/urandom` and the plain `portal` config field) and `mem::take`, so there is no deadlock. There is no
  `.await` inside, and expiry is checked under the lock.
* **Partial updates on error**:
  * `claim`'s `secret()?` returns before anything is mutated.
  * In `renew_ticket`, a failed `ticket()` leaves `tab = ""` and `ticket = None`, so the entry is unusable
    (it fails closed).
  * A panic inside `create`'s `finish_core` leaves the tab set aside, which also fails closed.
  * Minor: `/dev/urandom` is opened while the global write lock is held. That costs microseconds, and an FD
    failure fails closed.
* **`take_challenge_until` / `restore_challenge`**: gone; no caller is left (grep).
* **Take-then-use paths**: the remaining ones are single-use (zafu, passkey, flow) or end the entry (`cancel`,
  `drop_pending`, `end_with_session`). The exception is `link` (R25-02).
* **`create` refusal**: Q3 refused 150 `create` calls under the account limit, while a non-continuation
  `ssh … login` sign-in raced each one. The waiting login survived 0 times. In the control, a refusal alone gave
  the nonce back, 15 of 15. Q2: one success in each of 100 rounds of 4 concurrent creates.

Focus 3: rendering "alice-gh (GitHub #4242)".
* **Web**: the label renders as JSX text (escaped) or as attributes (escaped). It appears in
  `<bdi class="extname">` on both prompts, in the credential table (`title` and text), in `ConfirmButton`'s
  `what`, and in the header's `me.label`. There is no `innerHTML`, `insertAdjacentHTML` or `document.write` in
  `obs/web/src`.
* **Server HTML**: there is one server-rendered page (`no_fetch_metadata`), and it escapes the provider title.
  It never shows a label.
* **Notices and mails**: `cred_notice` names only "a GitHub login" or "a Hugging Face login".
* **Other consumers**: `label()` has no consumer outside `portal.rs` (`me_summary`, the creds list) and
  `extroutes.rs` (`pending`). The SSH door does not print it.
* **Content**: the name part is `username_like`, so ASCII `[A-Za-z0-9._-]`. The id part is `clean_display`'s
  output, with controls and format characters removed and at most 100 characters: a GitHub numeric id, or an HF
  `sub` from a verified ID token.

Focus 4: provider failure or cancel during "sign in another way" fails safe (R25-04). Back from a provider page
was not safe: see R25-01.

Focus 5: test runs.
* `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast` at 15412de: 26 binaries, 268 passed,
  0 failed, in both runs. The r24 flaky test (`linking_rule_and_last_cred`) passed both times.
* `npm run build` in `obs/web` passes, with `obs/pkg` and `node_modules` copied into the worktree.
* `scripts/obs_ext_browser.py all` (`--disable-extensions`): 48 checks, 0 failed. It also passed with the
  R25-01 prototype: 48 checks, 0 failed.
* `Network.setBlockedURLs` really blocks in this Chromium: a blocked fetch fails. So `methods_down` tests what it
  says.

## Verdict

**Ready to enable once R25-01 lands.** It is web-only, about six lines, prototyped and verified above, and it
closes the remaining warning-free same-browser path, the one r24's fix aimed at.
* If the owner prefers to enable first: R25-01 is Low and needs the same browser, an open tab and Back within
  10 minutes. It is close to the accepted "tab left open" residual. In that case, record it in §4.4 as an accepted
  residual.
* R25-02 and R25-04 can follow.
* Before the first live sign-in, apply R25-03's two README corrections. The checklist item as written would pass
  a broken "second sign-in ends it". The step order is **suspected** only, because the live CT was not checked.
* No finding this round reaches beyond the same browser. The r24 server change (`update_challenge`) is sound,
  with no deadlock and no partial state that fails open. The display change escapes everywhere it renders.

## After the fixes

* `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast`, twice: 26 binaries, 271 passed, 0 failed,
  both runs (268 before, plus the three tests named above).
* `npm run build` in `obs/web` passes.
* `scripts/obs_ext_browser.py all` (fresh server root and profile, `--disable-extensions`, Chromium 156): 78 checks,
  0 failed, including the new `bfcache` and `denied` scenarios. As served (with `no-store`), Back in `bfcache` was a
  new document load; with the header removed it was a bfcache restore, handled by `pageshow`.
