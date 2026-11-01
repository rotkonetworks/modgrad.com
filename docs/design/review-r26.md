# Security review round 26: the r25 fixes (2026-11-01)

Target `obs-merge` at 42f3343 (b50d0b2 server, b284d9a web + `scripts/obs_ext_browser.py`, 42f3343 docs). Diff
reviewed: 15412de..42f3343 (code: `extroutes.rs` link, `http.rs` headers_layer, `account.ts`, two tests). Nothing
deployed; no live server, no real provider.

## Method

* Scratch worktree `tmp/r26` (detached at 42f3343), removed at the end; `obs-merge` not modified.
* Server probes Q1-Q2 appended to `tests/external_id.rs` in the scratch tree only; kept as `tmp/r26-probe.rs`.
* Real browser: `modgrad-server` on 19381, `fake_idp` on 19382, headless Chromium 156.0.8078.47 (`--headless=new
  --disable-extensions --remote-debugging-port=19380`), a plain `http.server` on 127.0.0.1:19388 as the other
  origin (`tmp/r26-www`). Probes C1-C7: `tmp/r26-cdp.py`, log `tmp/r26-cdp.log`. Fresh root and profile for the
  probes after the regression script.
* All processes stopped by PID.

The probe files are kept as `tmp/r26-probe.rs` and `tmp/r26-cdp.py` and are not committed. C2 and C7 became
the `leave` scenario of `scripts/obs_ext_browser.py`, which asserts the fixed behaviour (see the **Fix** line).

## Findings

Fixes: a6da91a (server and tests), ecd3bd3 (web, browser script), this commit (design doc, README checklist,
this file). The finding ends with a **Fix** line naming what was done and its tests.

| ID | Severity | Status | Title |
|---|---|---|---|
| R26-01 | Low | confirmed (real browser), fixed | Leaving create-or-link by in-app navigation keeps the nonce; "sign in" (or Back over a pushed hash) brings Create back with no warning |

### R26-01 (Low, confirmed): in-app navigation is a same-document "leave" the pageshow fix cannot see

**Where**: `obs/web/src/stores/account.ts:55-92` (the nonce lives for the whole document; only reload, bfcache
restore, sign-out and the explicit choices clear it); `obs/web/src/components/Header.tsx:70-74` (the view tabs,
`setHash`, same document); `obs/web/src/views/LoginView.tsx:36` (create-or-link shown whenever `extPending()`).

**What**: R25-01 covered leaving the page for another document. Leaving the create-or-link screen *inside the app*
(a header view tab such as "Board") is the same document: no `pageshow`, nothing is interrupted, and the nonce and
`extPending` stay. The tab now shows a board, not the sign-in. The next person clicks "sign in" (or Back, if the
hash was pushed) and gets "No modgrad account uses this GitHub login: alice-gh (GitHub #4242)" with Create. The
signed-out screen shows no age line (only the account page's prompt does).

**Repro** (`tmp/r26-cdp.py` C2, C7):
```
C2 clicked header tab: Board | url http://localhost:19381/ | create shown: False
C2 after 'sign in': create shown: True | interrupted: False | age line: []
C2 old nonce GET: 200
C2 next person pressed Create; creds: [['github', 'alice-gh (GitHub #4242)']]
C7 after hash nav: create shown: False
C7 after Back (same document): create shown: True | old nonce: 200
```

**Reach**: same browser, open tab, within 10 minutes, and the next person must click "sign in" and then Create.
Strictly this is the accepted "tab left open" residual (one live document), but it differs from it in the two ways
r25 used to rate R25-01 Low: the tab is not showing create-or-link, and the victim did something that looks like
leaving it. Not a regression, by reading (with the nonce in sessionStorage before r24, same-document navigation kept it
too); not run against 15412de.

**Fix** (either):
1. Web: end the waiting login on a transition *from* a portal view (`login`/`account`) to a non-portal view while a
   nonce is held (`interruptExt()`), tracking the previous `portalView()`. It must not fire on every hash change
   while on a non-portal view: a provider continuation with `next=board:anon-…` lands on a board fragment with
   `&ext=pending` (`extroutes.rs:335-338`) and holds the nonce there legitimately. Test: add C2/C7 to
   `obs_ext_browser.py` (tab away, "sign in": interrupted, no Create, old nonce 404), and keep `legit` and the
   claim-intent path green.
2. Or accept it: widen §4.4's residual to "a tab left open on the app (any view) after the create-or-link screen",
   and consider showing the age line ("used in this browser N minutes ago") on the signed-out screen too, as the
   account page does.

**Fix** (a6da91a server, ecd3bd3 web; done, option 1 plus a class reduction): the instance is fixed on the
client, and the window for the whole class is cut on the server, because rounds r23-r26 each found one more
same-browser way to bring a waiting login back.
* Web, the instance: `obs/web/src/stores/account.ts` `endExtOnLeavingPortal()` (called once from `App`'s
  `onMount`) watches `portalView()` and, on a move *from* `login` or `account` to any other view while the tab
  holds a nonce, runs `interruptExt()`: forget the nonce, say "interrupted", `DELETE /api/v1/auth/ext/pending`.
  It fires on the transition only, so the provider continuation that lands on the anonymous board it keeps
  (`next=board:anon-…`, a new document whose first view is the board) keeps its nonce, and moving between the
  sign-in and the account page (a sign-in on create-or-link goes on to "Add it") keeps it too. The header tab
  (`setHash`) and Back over a pushed hash (`popstate`) both change the same `hash` signal, so one effect covers
  both. `EXT_INTERRUPTED` now reads "(the page was reloaded, reopened or left)".
* Server, the class: a pending identity must be created or added within **3 minutes** (`extid::ACT_TTL`,
  `PortalConfig::ext_act_ttl`) of its callback. `ExtPending.fresh` records when; a continuation from its tab (a
  provider flow with `pending=1` via `renew_ticket`, or a passkey, zafu or email sign-in sent with the tab nonce
  via `portal::finish` → `extroutes::continued`) restarts it only while it is live. Past it, the tab's `GET
  /pending`, `create` and `link` answer 410 `ext_stale` ("This login was used in this browser more than 3
  minutes ago, so it can no longer be added or used to create an account. Start the sign-in again.") and the
  entry ends; `from_pending_tab` no longer counts it, so a late sign-in from the tab ends it like any other, and
  a late provider continuation comes back with `ext_error=ext_stale` and no ticket. The check comes after the
  nonce check, so a request without the nonce still gets the one 404 (R23-02). The flow's own 10 minutes are
  unchanged. The page shows the server's message and forgets the login (`extStale`).
* The age line: one `ExtUsed` component ("This GitHub login was used N minutes ago in this browser. If that was
  not you (a shared computer), press Cancel. It can be added or used to create an account for a few minutes
  only; after that, start again.") on every screen offering Create or Add: create-or-link (signed out or in;
  before, it had none) and the account page's prompt.
* Docs: §4.4 states the act window, lists every client-side path that ends the waiting login, and states the
  residual as "someone using the same browser within the short window after the original user reached the
  create-or-link screen". `deploy/app/lxc/README.md` checklist items 6 and 8 gain the header-tab check and the
  3-minute Create check.

Tests:
* `tests/external_id.rs` `a_pending_identity_must_be_acted_on_within_its_window` (`ext_act_ttl` 1 s; the
  default is 180 and below `ext_ttl`): a callback 1.3 s after `start` still works (the flow's limit is
  separate); 1.3 s after it, Create answers 410 `ext_stale` with the "Start the sign-in again" message and
  creates nothing, and the tab then gets 404; signed in, the read answers `ext_stale` and Add adds nothing;
  without the nonce the answer stays 404 `ext_tab`.
* `a_continuation_from_its_tab_restarts_the_window_only_while_it_is_live` (`ext_act_ttl` 3 s): an email
  sign-in from the tab at 1.8 s, then Add at 3.6 s, succeeds; the same sign-in at 3.3 s ends the login (pending
  cookie cleared) and Add gets 404; a provider continuation at once renews it and Add succeeds, at 3.3 s it
  lands on `#view=account&ext_error=ext_stale` with no ticket and Add gets 404.
* `scripts/obs_ext_browser.py leave` (Chromium 156): (C2) header tab "Board" → the old nonce is 404 at once;
  "sign in" → "interrupted", no Create, Create with the old nonce 404; (C7) `#view=runs` pushed, Back → on the
  sign-in, "interrupted", no Create, old nonce 404; and the board landing: a continuation with
  `next=board:anon-k3j9x2` lands on `#project=anon-k3j9x2` holding a new nonce (200), the account page asks to
  add the GitHub login with the age line, and Add adds it. `first_github` (used by most scenarios) now also
  asserts the signed-out create-or-link screen's age line. With the effect not firing (a first build where
  `on(…, {defer: true})` left `prev` undefined), `leave` failed 15 checks, the old nonce answering 200.
* Regression: `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast` twice, 26 binaries, 273
  passed, 0 failed; `npm run build` (with `tsc --noEmit`) passes; `scripts/obs_ext_browser.py all`
  (`--disable-extensions`, fresh root and profile, ports 19390-19393): 107 checks, 0 failed (`bfcache` as served: new document loads; stripped: back/forward cache restores, handled).

Not done: a browser check of the act window itself (the server's `ext_act_ttl` is not a command-line option,
so the script cannot shorten it; the server tests cover it). A person who leaves the screen in the fraction of
a second before the page has claimed its ticket carries the nonce to the other view, where nothing ends it;
the act window bounds that.

## Checked and sound

Focus 1, `Cache-Control: no-store` (C1, `headers_layer` `http.rs:752-786`):
* Gets it: every HTML response the server makes without its own CSP: `/`, `HEAD /`, `/?x=1`, `/login`, `/account`,
  `/index.html`, `/dashboard.html` (what production serves at `/`), `//login`, `/docs`. Each also keeps COOP
  same-origin, COEP require-corp, XFO DENY and `frame-ancestors 'none'`. The no-fetch-metadata 403 page of
  `/auth/ext/*/start` sets its own `no-store` (`extroutes.rs:218`) and gets COOP from the layer: by reading only.
  C1's `start` and `callback` rows followed the redirects (urllib) and measured the final `/` page, so the
  redirect responses themselves were not probed.
* No HTML shell left cacheable: the 404s (`/nope`, `/nope.html`, `/login/`, `/runs/x/y.html`) are JSON, not HTML;
  `obs/web/dist` has only `index.html` and `dashboard.html` as HTML.
* Nothing wrongly caught: hashed `.js`/`.wasm`/`.css` and `/theme.js` carry no Cache-Control (as before); the API
  keeps its own no-store; `/` and `/llms.txt` for text clients stay text/plain with `Vary: Accept` and no
  validators (not heuristically cacheable).
* Chromium 156 as served: Back is not a bfcache restore, reasons `MainResourceHasCacheControlNoStore`,
  `JsNetworkRequestReceivedCacheControlNoStoreResource`; the reload path runs (C5: interrupted, no Create, old
  nonce 404). With the header stripped the `pageshow` handler does it (script `bfcache stripped`, below).
* nginx (`deploy/app/lxc/app.modgrad.com.nginx`): `proxy_cache off`, no `expires`, no `proxy_hide_header`/
  `proxy_ignore_headers`, no add_header but Certbot's HSTS (server sends none, so no duplicate); the upstream's
  Cache-Control passes through. By reading; nginx not run.
* COOP/COEP unaffected (C1 rows above).

Focus 2, other resurrections:
* Framing denied: a cross-origin `<iframe>` of the app fails `net::ERR_BLOCKED_BY_RESPONSE` (C3).
* `window.opener`: another origin's `window.open` of the app gets a closed handle; the app's `window.opener` is
  null (C4, COOP).
* Prerender: the app ships no speculation rules and CSP `script-src 'self'` blocks inline ones; a cross-site page's
  rules did not prerender it (C6: `PreloadingDisabled` in headless, so inconclusive as a browser test). What
  carries it: a prerender is a new document in its own browsing context, with no in-memory nonce, so there is
  nothing to resurrect; at worst it runs the interrupt (the safe direction). Whether Chromium allows cross-site
  prerender of this origin was not verified.
* Same-document hash history: see R26-01.

Focus 3, `link` holding the entry:
* Q1: 50 refused links in a row (identity taken by another account): 50 x `409 cred_taken`, holder unchanged,
  the tab still gets `GET /pending` 200, a wrong nonce gets `404 ext_tab` (pending_of checks the nonce before
  anything, so no oracle), DELETE 204 then 404. A retry brute-forces nothing: every attempt needs the tab nonce
  and a fresh session of the bound account.
* Q2: 100 rounds x 4 concurrent refused links: answers 214 `409 cred_taken`, 133 `410 ext_expired`, 53
  `404 ext_tab` (losers that peeked while the tab was set aside); the entry was lost or left locked in 0 rounds.
* No early return between hold and restore; `finish_core` is synchronous, so client disconnect/timeout cannot
  drop the future mid-hold. A panic in `finish_core` leaves the tab set aside: fails closed, bounded by the
  10-minute expiry (same as `create`, accepted in r25). `sign_in_gated` refusals happen before any state change;
  `may_create` is false for link so no rate token is spent.

Focus 4, regressions:
* `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server --no-fail-fast` twice (`tmp/r26-test1.log`,
  `tmp/r26-test2.log`): 26 binaries, 271 passed, 0 failed, both runs.
* `npm run build` (obs/web) passes.
* `scripts/obs_ext_browser.py all` (`--disable-extensions`, fresh root/profile): 78 checks, 0 failed
  (`tmp/r26-browser1.log`); bfcache as served = new document load, stripped = bfcache restore handled.
* `account.ts` diff: the sessionStorage mark now carries a provider title, read only against `EXT_TITLES`;
  `interruptExt` clears state synchronously before its DELETE, so a click on a restored frame sends an empty
  nonce (404). No other code paths changed.

## Verdict

**Ready to enable once R26-01 is fixed or recorded as a residual.** r25 held enablement on R25-01, a Low of the
same class (same browser, open tab, 10 minutes, Create offered without warning), so for consistency R26-01 gets
the same treatment: option 1 (a few lines of web code) or option 2 (one paragraph in §4.4), either before the
first live sign-in. Recording it is a reasonable choice here: unlike R25-01 the document never left the app, so it
is closer to the accepted "tab left open" residual than R25-01 was. The r25 fixes
hold: `no-store` covers exactly the HTML shells and nothing else, the `pageshow` handler covers real bfcache
restores, and `link`'s hold neither double-finishes nor loses or locks the entry.
