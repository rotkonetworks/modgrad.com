# Security review round 21: external identity sign-in after the r20 fixes (2026-11-01)

Target `obs-merge` at 0bfaf58 (r20 fixes 004850e, 825379b, 613826e, 0bfaf58 on the slice 24e8d54, cc0ebf6,
7f6df01, 51b6251). Not deployed; nothing was run against the live CT or a real provider.

Method: every finding below was reproduced by a probe that ran, unless it says **suspected**. Probes:

* `tests/r21_probe.rs` in a scratch worktree: the `external_id.rs` harness (real router, real broker
  over a unix socket, the fake provider on ports 19282-19286), plus raw-socket clients against
  `broker::serve`.
* Real binaries: `modgrad-server --public-url http://localhost:19280 --idp-broker-socket …` with the
  `fake_idp` example (fake provider and broker in one process) on 19281, driven with curl.
* Headless Chromium against a header-logging server on 19288, to see what `Sec-Fetch-Site` a real browser sends.
* The `fake_idp` broker under `prlimit --nofile=48`, with a python client, for the accept loop.

The worktree and the build directory were removed at the end. The probe file is kept next to this one as
`tmp/r21-probe.rs` (drop it into `crates/modgrad-obs-server/tests/` to run it). The probes were turned into regression
tests that assert the fixed behaviour (named under each finding's **Fix** line); the probe file itself is not
committed.

## Threat model

* **Remote web attacker**: can make the victim's browser load any URL (links, forms, top-level
  navigations from another site), and can send the victim links by mail or chat. Cannot read
  `app.modgrad.com` responses (no CORS) or set `__Host-` cookies.
* **Holder of a stolen session cookie** (the r7/r20 model): has a copy of a *stale* `mg_session` (older
  than the 10-minute re-proof window). Can read, cannot add a sign-in method until the session is fresh.
* **Same-browser attacker**: uses a shared or kiosk browser before the victim (library, lab, family
  machine), with no access to the victim's devices.
* **Many-address attacker**: IPv4 /24s or IPv6 /48s in numbers, to fill shared tables.
* **Local process on the CT** that is not the app (uid other than 989): can connect to the broker's 0666
  socket. **The app (uid 989)**: trusted, but driven by remote requests.
* Out of scope: a compromised provider, a compromised broker or app binary, the TLS terminator.

## Findings

Fixes: 3df6ffb (server and tests), 0614499 (web), e5e3c63 (deploy); each finding ends with a **Fix**
line naming what changed and its tests. `MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server`: 26 binaries,
247 tests, 0 failed (`external_id` 27, `idp_broker` 17); `npm run build` in `obs/web` passes.

| ID | Severity | Status | Title |
|---|---|---|---|
| R21-01 | Medium | confirmed | `Sec-Fetch-Site: none` passes `start`: the R20-01 takeover works through a link opened from outside the browser |
| R21-02 | Low | confirmed | A pending identity survives sign-out and is offered to, and linkable by, the next account signed in in that browser |
| R21-03 | Low | confirmed | Broker: after the line is read, the wait for a worker has no deadline and no cap; it serves clients that left; `accept` errors spin |
| R21-04 | Low | **suspected** | Broker DNS is dropped by the new nftables rules unless the CT resolves through a loopback stub |
| R21-05 | Info | **suspected** | The migration's rollback is incomplete; no snapshot before moving the only copy of the data |
| R21-06 | Info | confirmed (code) | JWKS re-read window starts before the fetch; a failed re-read blocks the next for 60 s |
| R21-07 | Info | confirmed | Signed in, a browser without `Sec-Fetch-Site` (Safari < 16.4 and others) cannot start an external flow at all |

### R21-01 (Medium, confirmed): `Sec-Fetch-Site: none` reopens R20-01

**Where**: `crates/modgrad-obs-server/src/extroutes.rs:113` (start calls `portal::csrf`),
`crates/modgrad-obs-server/src/portal.rs:378-393` (`csrf`: `"same-origin" | "none" => Ok(())`),
`portal.rs:565-568` (`finish_core`: `mark_proven` on the *existing* session token).

**What**: the r20 fix lets `start` through when `Sec-Fetch-Site` is `same-origin` **or `none`**. A browser
sends `none` for any navigation the user starts outside a page: a typed address, a bookmark, and **a link
opened from another application** (mail client, Slack/Discord/Teams desktop, a PDF, a QR code). That is
the ordinary way a phishing link is opened. Such a navigation also carries the `SameSite=Lax` session
cookie. So the R20-01 chain still works: the holder of a stale cookie mails the owner
`https://app.modgrad.com/auth/ext/github/start?next=account`; the owner clicks it in their mail client;
the provider bounces straight back (assumed, not tested here: no contact with real providers; GitHub's
documented behaviour is to skip the consent screen for an OAuth app the user already authorised with the
same scopes, and if a provider re-prompts, the attack needs one more click from the victim); the callback
finds the account's own identity and `finish_core` marks **the session token** proven. The attacker's
copy is the same token, so it is fresh too. The attacker then links their own GitHub, which is a
persistent way into the account that survives revocation of the stolen session.

**Reproduction**:

1. Real browser (Chromium 156.0.8078.47, headless). A server on 19288 logs the header:
   ```
   chromium --headless=new … --dump-dom http://localhost:19288/opened-from-another-app   # how xdg-open / a mail client hands over a link
   chromium --headless=new … http://127.0.0.1:19288/attacker                             # page that clicks a link to localhost
   REQ /opened-from-another-app sec-fetch-site= none origin= None
   REQ /from-other-site         sec-fetch-site= cross-site origin= None
   ```
   An externally opened link is `none`; a link on another site is `cross-site` (r20 refuses that one
   correctly).
2. Server, end to end (`p1_fetch_site_none_refreshes_a_stale_stolen_cookie`): Hugging Face account,
   session backdated past `REAUTH_SECS`, start with `Sec-Fetch-Site: none` and the session cookie,
   fake approves, callback:
   ```
   P1 callback -> 303 See Other https://app.example.test/#view=account
   P1 session fresh after a 'none' start: true
   P1 attacker link: 200 OK {"account":{…"id":"acct_hocr…"},"created":false,"linked":true,…}
   P1 attacker's later GitHub sign-in: … -> account Some("acct_hocr…")
   ```

**Recommended fix**: make re-proof **rotate the session**: when `finish_core` re-proves a credential in its own
session (`portal.rs:567`), issue a new session token, mark *it* proven, return its cookie, and end the old
token (or leave the old one stale and give freshness only to the new one). A stolen copy then can never
become fresh, whatever starts the flow, and the same holds for every other re-proof path. Also, as defence
in depth, in `start` accept only `same-origin` when the request carries a session cookie (`none` stays
allowed signed out, where it gains nothing). The change is small: `finish_core` already returns
`cookie: Option<HeaderValue>` and the sign-in callers (`finish`, `callback`, `create`) forward it (`link` never re-proves), so the
re-proof branch at `portal.rs:567` only has to mint the new session (`new_session_with`), mark it proven,
end the old one and return the cookie. Test: the P1 sequence ends with the old cookie stale and
`link` answering `reauth` with it, while the new cookie the callback set is fresh.

**Fix** (3df6ffb, all done): `finish_core` (`portal.rs`), the one place every re-proof goes through
(passkey login and registration, zafu, email link, `ssh … login` link, external callback, and `link` when
the identity is already the account's), no longer calls `mark_proven` on the request's token: it calls the
new `Auth::rotate_session` (`account.rs`), which under one write lock removes the old session and inserts a
new one for the same account and opening credential, proven now, and returns its cookie (no project epoch
moves: a re-proof is not a sign-out). The routes forward the cookie (`link` now forwards it too). An old
cookie that names no live session is `signed_out`. `start` (`extroutes.rs`), signed in (an `mg_session`
cookie present), takes only `Sec-Fetch-Site: same-origin`; `none` stays allowed signed out. The callback's
`&ext=pending` check looks at the account the sign-in finished in, since the request's cookie may just have
been rotated. Tests (`tests/external_id.rs`): `a_start_link_opened_from_a_mail_app_cannot_refresh_a_stolen_stale_cookie`
(the P1 chain: `none` start with the stale cookie is 403 `csrf` with no flow cookie, the session stays stale,
the attacker's GitHub link answers `reauth`; signed out, `none` still starts);
`proving_a_credential_again_rotates_the_session_and_ends_the_old_cookie` (same-origin Hugging Face re-proof:
the callback sets a new `mg_session`, the old one is gone (`session`/`session_state` None, `link` with it
401 `signed_out`), the new one is fresh and links; the email-link route rotates too, and the account lists
one session, not two); `start_is_refused_cross_site` (rows: `none` with the cookie refused, `none` without it
passes, plus the probe's P4 spellings and `HEAD`); the r20 tests that re-proved now follow the new cookie.

### R21-02 (Low, confirmed): a pending identity crosses a sign-out into another account

**Where**: `portal.rs:671-678` (`logout` clears only `mg_session`), `extroutes.rs:206-220` (the pending
identity is minted with `{identity, dest}` only, not who was signed in), `extroutes.rs:290-303` (`link`
accepts any fresh session that holds the cookie), `obs/web/src/stores/account.ts:133-140` (`signedIn()`
calls `refreshExtPending()` after **every** sign-in, so any sign-in shows "Add the … login … to this
account?").

**What**: on a shared browser, Mallory (signed out) presses "Continue with GitHub" with her own GitHub,
which no account knows, and walks away from the create-or-link screen. For 10 minutes the browser holds
`__Host-mg_ext_pending`. The next person to sign in in that browser, by any method, lands on their
account page with "Add the GitHub login `<mallory's login>` to this account?" and a fresh session; one
click on "Add it" links Mallory's GitHub to their account, and Mallory then signs in to it from anywhere.
The same works for a pending identity minted inside account A's session after A signs out (B can add A's
login). Sign-out does not clear the cookie or the server-side entry. The display name is attacker
chosen (Hugging Face `name` is free text; up to 100 characters with control characters removed, but format
characters such as bidi overrides are kept, `auth.rs:254`), which helps the social engineering.

**Reproduction** (`p2_pending_identity_crosses_a_sign_out_into_another_account`, `p2b_…`):
```
P2 logout set-cookie: ["mg_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure"]
P2 pending cookie: __Host-mg_ext_pending=b5tE…; Secure; Path=/; HttpOnly; SameSite=Lax; Max-Age=600
P2 B sees pending: 200 OK {"display":"alice-gh","issuer":"github","signed_in":true,"title":"GitHub"}
P2 B presses Add: 200 OK {…"linked":true,…}
P2 Mallory's GitHub sign-in lands in: Some("acct_x7nm…") (B is acct_x7nm…)
P2b logout (204 No Content) set-cookie: ["mg_session=; …Max-Age=0; Secure"]
P2b B links A's pending GitHub: 200 OK {…"linked":true,…}
```
The UI half (the prompt after any sign-in) is from the code at `stores/account.ts:137`; not driven in a
browser (it would need a passkey ceremony in headless Chromium).

**Recommended fix**: (1) `logout` also clears `__Host-mg_ext` and `__Host-mg_ext_pending` and takes both challenges.
(2) Record in `ExtPending` the account the flow was started from (`flow.account`); a pending identity
minted signed in links only into that account. (3) A pending identity minted signed out is the
"sign in another way to add it" case: show it only in the tab that came back with `&ext=pending` (drop
the unconditional `refreshExtPending()` from `signedIn()`, or gate it on a `sessionStorage` marker set by
`takeExt`), and say on the prompt that this login was started in this browser *N minutes ago*.
(4) Filter Unicode format characters (`Cf`) from the display name as well as `Cc`.

**Fix** (3df6ffb, 0614499; done except the time-in-words on the create-or-link screen): (1) `logout`
(`portal.rs`) also clears `__Host-mg_ext` and `__Host-mg_ext_pending` and takes both entries
(`extroutes::end_with_session`). (2) `ExtPending` records `account` (the flow's) and `started`. **The rule**:
a pending identity started signed in is that account's only: `GET /ext/pending` and `link` from another
account's session are 409 `ext_other_session`, and `create` (signed out) is refused the same way; one
started signed out may be created, or linked by a fresh session of the account that signs in next in this
browser (the server cannot tell this from "sign in another way, then add it", so this part is the web app's);
either ends at sign-out, at use, or after 10 minutes. `link` checks freshness before the pending identity.
(3) Web: the prompt is shown only in the tab that came back with `&ext=pending` (a `sessionStorage` marker set
by `takeExt`, checked by `refreshExtPending`, which `signedIn` and `initAccount` call; cleared on create, link,
cancel, sign-out and a gone answer); `/ext/pending` returns `age` (seconds) and the account page's prompt says
"This … login was used in this browser N minutes ago. If that was not you (a shared computer), press Cancel."
Residual: a tab left open on the create-or-link screen is reused by whoever sits down next, within 10 minutes;
and "sign in another way" by an email link opens a new tab (from the mail app) without the marker, so the prompt
shows in the original tab (it re-reads the marker on reload), not in the new one.
(4) `VerifiedIdentity::cred` (`auth.rs`) drops invisible Cf characters (bidi embeddings, overrides, isolates,
marks, zero-width, soft hyphen, BOM, tags) as well as `Cc`. Tests (`tests/external_id.rs`):
`sign_out_ends_the_flow_and_the_pending_identity` (P2b inverted: the logout response clears all three cookies,
the pending entry is 410 for B's link, the flow's callback is `ext_expired`; a pending identity started signed
out ends at the next sign-out too); `a_pending_identity_started_in_an_account_is_only_that_accounts` (B sees and
links 409, create 409, A still links; `age` present); `a_display_name_loses_invisible_format_characters`.
The tab rule is checked by `npm run build` (tsc) only, not in a browser.

### R21-03 (Low, confirmed): the broker's wait for a worker is unbounded

**Where**: `crates/modgrad-obs-server/src/broker.rs:147-158` (after `drop(reading)`,
`slots.acquire_owned().await` has no timeout and no cap; `CALL_DEADLINE` wraps only `handle`), and
`broker.rs:130` (`let Ok((s, _)) = listener.accept().await else { continue };`).

**What**: the r20 change correctly stops an idle connection from holding a worker, but a connection that
has sent its line now waits for one **for as long as it takes, in an unbounded queue**, and is then served
even if the client went away long ago: the provider call (a token-endpoint POST, a `GET /user`) is made
for nobody. The app's client gives up after 27 s. Each waiting connection holds a file descriptor
(`LimitNOFILE=1024`). When descriptors run out, `accept` fails at once on every iteration and the loop
spins a core.

**Reproduction**:

* `p3_broker_serves_clients_that_left`: 16 Hugging Face `begin`s against a discovery that takes 8 s hold
  every worker (one fetching, 15 waiting on it); then 300 GitHub `finish` lines whose clients hang up
  immediately:
  ```
  P3 begin reply after 500 ms: Err(Elapsed(())) discovery calls 1
  P3 300 clients sent and closed in 37.7ms; token calls so far: 0
  P3 after the workers freed: token-endpoint calls made for clients that had hung up: 300 of 300
  ```
* fd exhaustion: `prlimit --nofile=48:48 fake_idp 19281 b.sock` (the same `broker::serve`), 80 idle
  client connections: `broker CPU while 80 idle connections exceed its fd limit: 99% of one core over 1.8s`.

**Reach**: only uid 989 is served (other uids are closed right after `accept` and cannot hold
descriptors), and remote traffic reaches the broker only through `start` (30 per address, 300 per network
per 10 minutes) and single-use callbacks, so a remote attacker gets no amplification. Hence Low: a
robustness gap that matters when the providers are slow and real traffic queues up.

**Recommended fix**: `tokio::time::timeout(CALL_DEADLINE, async { let _p = slots.acquire_owned().await; handle(…).await })`,
so a request waits and runs within one deadline; cap the waiters (e.g. a second semaphore of 64 taken
with `try_acquire`, past it reply `{"ok":false,"error":"busy"}`); on an `accept` error, log once and sleep
100 ms before the next `accept` (what hyper and axum do).

**Fix** (3df6ffb, done; fd exhaustion not tested): `broker::serve` is `serve_with(…, CALL_DEADLINE)`; after the
line is read a request takes one of `WAITERS` (64) with `try_acquire` (past it the reply is
`{"ok":false,"error":"busy"}`), then waits for a worker and runs its call under one `timeout(deadline, …)`;
with a worker, a non-blocking `try_read` that returns 0 (the client closed) ends it before any provider call;
an `accept` error is logged once per run of errors and followed by a 100 ms sleep (`ACCEPT_BACKOFF`). Tests
(`tests/idp_broker.rs`): `the_wait_for_a_worker_is_inside_the_call_deadline_and_the_queue_is_capped` (16
workers held by 5 s calls, 64 waiters, the 65th gets `busy` at once, every waiter is closed unanswered within
one 1 s deadline of sending, waiting included); `a_client_that_hung_up_while_waiting_costs_no_provider_call`
(P3 shape: 40 clients that hung up while waiting cost 0 `finish` calls, the one that stayed is served). The
`accept` back-off is not tested (it needs a descriptor limit on the test process).

### R21-04 (Low, suspected): broker DNS is dropped unless the resolver is on loopback

**Where**: `deploy/app/lxc/nftables.conf` output chain (`meta skuid 990 oif lo accept`, `… tcp dport 443
ct state new accept`, `… ct state new counter drop`) and its comment ("it asks a stub on loopback
(systemd-resolved, 127.0.0.53)").

**What**: the broker resolves `huggingface.co` and `github.com` itself (ureq). If the CT's
`/etc/resolv.conf` names a resolver that is not on loopback (Proxmox writes the host's or the
configured nameserver into a Debian CT, and Debian's LXC template does not run systemd-resolved), the
query is a new UDP flow from uid 990 to port 53 and hits the final drop. Sign-in then fails closed: the
buttons appear (`providers` needs no network) and every start ends in `ext_failed`. Not a security hole;
an enablement trap. Not checked on CT 7470 (out of scope to touch it).

**Recommended fix**: README step 4: `cat /etc/resolv.conf` first; if the nameserver is not 127.0.0.x, add the two lines
the comment already describes (udp and tcp 53 to that address) before enabling. Step 5: after the first
real sign-in, the drop counter on `meta skuid 990 ct state new counter drop` must still read 0.

**Fix** (e5e3c63, done): CT 7470's `/etc/resolv.conf` is `nameserver 1.1.1.1` / `nameserver 9.9.9.9` with
systemd-resolved inactive (checked by the owner). `nftables.conf`: `meta skuid 990 ip daddr { 1.1.1.1, 9.9.9.9 }
udp dport 53 ct state new accept` and the `tcp` twin, before the drop; IPv4 only, since the file has no
IPv6-specific output rules and the resolvers are IPv4; uid 989 unchanged (no egress). The comment and README
step 4 say the set must equal the `nameserver` lines of `/etc/resolv.conf` (with the commands to check), step
5 that the uid-990 drop counter must still be 0 after the first real sign-in. Test: the output chain loads
in an unprivileged user and network namespace (`unshare -rn nft -f`, the output chain alone; the full file
still needs the `limit` and `nat` modules there, as in r21).

### R21-05 (Info, suspected): rollback and snapshot in "Moving the live CT off DynamicUser"

**Where**: `deploy/app/lxc/README.md`, section "Moving the live CT off DynamicUser", last paragraph.

The forward steps are correct and safely ordered (see "Checked and sound"). The rollback says:
`DynamicUser=yes`, the mount back at `/var/lib/private/modgrad`, the old `--app-uids` and nftables. It
leaves out removing the empty `/var/lib/modgrad` directory the migration created. Under DynamicUser,
systemd (exec-invoke `setup_exec_directory`) finds `/var/lib/private/modgrad` present and then links
`/var/lib/modgrad` to it; a real directory there makes that step fail and the unit does not start
(read from systemd's source; not run, since it needs a system manager). It fails closed, but during a
rollback, which is when nobody wants surprises. Also, the steps change the only copy of the data
(`chown -R`, symlink removal, mount move) while backups are listed as "target not chosen yet".

**Recommended fix**: rollback: `rmdir /var/lib/modgrad` (empty after the mount moves back) before starting the old
unit. Forward: `zfs snapshot <volume>@pre-uid989` on bkk07 before `systemctl stop modgrad-app`, and
`rmdir /var/lib/private/modgrad` (now an empty leftover) after the reboot check.

**Fix** (e5e3c63, done): README migration: after `systemctl stop modgrad-app` and before `chown -R`, on bkk07
`zfs snapshot bkk07pool/subvol-7470-disk-1@pre-uid989` (the dataset behind `mp0`), and `pct set 7470 -mp0
bkk07pool:subvol-7470-disk-1,mp=/var/lib/modgrad[,…]`; `rmdir /var/lib/private/modgrad` after the checks;
`zfs destroy` of the snapshot later. Rollback, in order: mount back at `/var/lib/private/modgrad`, old units
and firewall, reboot, `rmdir /var/lib/modgrad`, then `enable --now`, with the reason (systemd.exec(5),
`StateDirectory=` with `DynamicUser=`: `/var/lib/modgrad` must become a symlink to the private directory, and a
real directory there blocks it) and `zfs rollback` if the data was harmed. Test: none (documentation).

### R21-06 (Info, confirmed by code): JWKS re-read window starts before the fetch

`idp.rs:216-219`: `g.refetched = Some(Instant::now())` is set before `get_json(jwks_uri)`; a re-read that
fails (provider blip), or one made with no discovery cached, still blocks the next re-read for 60 s.
After a real rotation that coincides with a blip, Hugging Face sign-in fails for up to a minute. Not
attacker reachable (see "Checked and sound": the `kid` comes from the provider's own token reply). Fix:
set `refetched` only after a successful fetch, or use a shorter retry after a failure.

**Fix** (3df6ffb, done): `jwks_for` (`idp.rs`) sets `refetched` only after a successful re-read; a failed one
sets `refetch_failed`, and the next may come `FAILURE_TTL` (5 s) later. The `fetching` lock is still held
across the fetch (single flight); no discovery cached sets nothing. Test (`tests/idp_broker.rs`):
`a_failed_jwks_re_read_may_be_retried_after_seconds` (rotation with the JWKS down: one failed re-read, none at
once after it, one after 5.2 s that succeeds, then an unpublished `kid` is not re-read within the minute); the
fake has a `jwks_down` knob.

### R21-07 (Info, confirmed): signed-in browsers without `Sec-Fetch-Site` cannot start

`portal::csrf` without `Sec-Fetch-Site` needs `Origin` when the session cookie is present; a top-level
GET navigation never carries `Origin`, so in a browser that does not send fetch metadata (Safari before
16.4, some embedded webviews) a **signed-in** start is always 403 `{code: csrf}`, and on the r20 page
"Confirm with Hugging Face" (re-proof for a pending link) does not work there. Measured
(`p4_start_csrf_variants`): `GET sfs=None session=true: 403`. This is the r20 trade-off working as written;
the page should say why (the 403 is a JSON body shown as a bare page). If R21-01's fix rotates sessions on
re-proof, `start` could drop the CSRF rule for signed-out requests only and accept header-less signed-in
starts, because a fresh stolen copy is then impossible anyway.

**Fix** (3df6ffb, done): a signed-in `start` with no `Sec-Fetch-Site` is answered 403 `text/html`, `no-store`
(`extroutes::no_fetch_metadata`): the browser did not say which page the request came from (old Safari, an
app's built-in browser), nothing was changed, update it or use another browser, or a passkey, an email link,
zafu or an SSH key; a link back to the account page. Header-less signed-in starts stay refused: with rotation
they could no longer refresh a stolen copy, but the owner asked for the explanation, not the relaxation.
`none` and cross-site refusals stay the CSRF layer's JSON. Test (`tests/external_id.rs`):
`a_signed_in_start_without_fetch_metadata_gets_a_page_saying_why` (403, HTML, no-store, the text, no flow
cookie; signed out the same request starts).

## Checked and sound

r20 fixes, re-attacked:

* **R20-01 (cross-site start)**: refused for `cross-site`, `same-site`, `""`, `Same-Origin` (case
  differs; fails closed), `same-origin, cross-site`, and header-less with the cookie; no flow cookie set,
  no broker call (`p4`). `HEAD` goes through the same handler and the same check (`HEAD cross-site` 403,
  `HEAD same-origin` 303). Method override: `POST` with `X-HTTP-Method-Override: GET` is 405 (real binary).
  A redirect chain should not launder a cross-site start into `none` (the Fetch Metadata spec computes the
  header over the whole redirect chain; per spec, not tested here; only the direct cross-site click was
  measured, `cross-site`). Only the `none` hole above remains.
* **R20-02 (challenge table)**: all three writers of the challenge table (`zafu`, passkey register and
  login options, external `start`) call `challenge_limit`; the pending identity is written only by a
  callback that consumed a start. Key derivation (real binary, curl): 30 requests from
  `X-Real-IP: ::ffff:1.2.3.4` then `1.2.3.4` → 429 (one bucket); `X-Real-IP` wins over `X-Forwarded-For`;
  `X-Forwarded-For` alone uses its last hop; the forwarded headers are believed only from loopback or
  `--trust-proxy` peers, the unit has no `--trust-proxy` and listens on 127.0.0.1, and nginx sets
  `X-Real-IP $remote_addr` after `real_ip` (trusting `X-Forwarded-For` only from private hops). A start
  can leave two entries (flow, then pending), so one network holds at most 600 (0.6% of the table). No IPv6
  on the CT yet, so /48 arithmetic is not reachable today.
* **R20-03 (idle connections)**: the r20 test passes; a connection from a uid not served is dropped right
  after `accept` (cannot hold a descriptor or a reader slot); the 256-reader cap can only be filled by uid
  989. The remaining gap is R21-03.
* **R20-04 (stray callback)**: a callback with no flow, a non-flow entry, or another state returns before
  reading `error`/`code` and changes no cookie or entry (`not_ours`); with the right state for the wrong
  provider the flow is spent (mix-up). The state never appears in a URL we emit with a `Referer`
  (`Referrer-Policy: no-referrer` on both redirects).
* **R20-06 (JWKS / discovery)**: the `kid` that triggers a re-read is read from the ID token in the
  broker's own TLS reply from the provider's token endpoint; the browser supplies only `code` and `state`.
  An attacker therefore cannot present an unknown `kid` without controlling the provider, so cannot spend
  the shared 60 s re-read budget ahead of a real rotation. The 5 s negative discovery cache is not
  reachable either (the attacker cannot make the provider's discovery fail, and cannot reach the broker).
  Single flight: callers with a fresh cache never take `fetching`; GitHub never takes it.
* **R20-07 (pending cookie)**: `__Host-mg_ext_pending` is `Secure; Path=/; HttpOnly; SameSite=Lax`, no
  `Domain`, `Max-Age=600` equal to the server-side lifetime; a sibling subdomain cannot set or shadow it
  (`__Host-` prefix), and the parser matches the exact name (`__Host-mg_ext=` does not match
  `__Host-mg_ext_pending=`). Overwritten only by this browser's own callback (the old entry is taken).
  `/api/v1/auth/ext/pending` sends no CORS headers (no `Access-Control-*` anywhere in the crate), so another
  site cannot read the display name. `&ext=pending` is only a hint: it makes the page ask the server, the
  content shown is the server's (Solid text binding, no HTML), and the redirect target is
  `--public-url` + a fixed fragment, so it is neither an open redirect nor a way to put attacker text on
  the page. Remaining issue: R21-02 (lifetime across sign-out and accounts).
* **azp**: `verify_id_token` accepts a string `aud` equal to the client id, or a list that contains it
  and either has one element or an `azp` equal to the client id; an `azp` present must be the client id
  in every case. `several_audiences_need_azp_to_be_us` covers the eight combinations and passes.
* **Links to `start` from elsewhere**: no page outside `obs/web` (landing site, docs) links to
  `/auth/ext/<p>/start`, so the r20 rule refusing `same-site` (`modgrad.com` → `app.modgrad.com`) breaks
  nothing today.
* **Other new code**: `start` takes an old flow only if the entry is an `ExtFlow` (a pending entry under a
  flow cookie from an older build is left alone); `create` restores the pending identity on a limit
  error; `link` ignores the result of `take_challenge`, which matters only for two concurrent links from
  one browser (same cookie, same account; the second gets `cred_taken` or links nothing new).
  `Dest::parse` keeps the redirect to a closed set (`account`, `login`, `board:<valid anon project>`).

Deploy files (`deploy/app/lxc/`):

* `modgrad-app.service`: the only changes are `DynamicUser=yes` → `User=modgrad-app` / `Group=modgrad-app`
  (and the quota flags from db31080). Everything DynamicUser implied is set explicitly already
  (`ProtectSystem=strict`, `ProtectHome=yes`, which is stricter than the implied read-only,
  `PrivateTmp`, `RemoveIPC`, `NoNewPrivileges`, `RestrictSUIDSGID`), so no hardening is lost.
  `StateDirectory=modgrad` / `0700` unchanged.
* `modgrad-idp-broker.service`: only `--app-uids 61184-65519` → `989`. Credentials, sandbox and
  `RuntimeDirectoryMode=0755` (a squatter cannot bind the socket path) unchanged.
* `nftables.conf`: the three uid-989 lines are the r17 lines with the uid swapped; uid 990 keeps
  loopback, established, new TCP 443, then drop; the app's new connections stay dropped, so only the
  broker reaches 443. The output chain parses and loads (`nft -f` in an unprivileged user+net namespace;
  loopback connect accepted). The kernel modules for `limit` and `nat` were missing in that namespace, so
  the whole file was not loaded there, and a non-loopback drop could not be exercised (no veth or dummy
  device there); the rule text is identical to what r17 tested apart from the uid.
* Migration order: user created with a `getent` precheck; app stopped and **disabled** before the mount
  moves; the symlink is removed and replaced by a directory, so systemd's "rename back from private/"
  path (taken only when `/var/lib/modgrad` is a symlink) is not taken; units and firewall pushed
  before the reboot, so the first start as uid 989 happens with its drop rule loaded; checks of the mount,
  owner, `skuid 989` lines and process uid come before `enable --now`. Remaining notes in R21-04/R21-05.

Tests: `cargo test -p modgrad-obs-server` at 0bfaf58: see the end of this file.

## Verdict

**Not yet.** R21-01 is the r20 Medium in a narrower but ordinary form (a link opened from a mail or chat
app), and the robust fix (rotate the session token on re-proof) is small and closes the class for every
way a re-proof can be triggered. R21-02 needs `logout` to clear the pending identity and the prompt not to
appear after unrelated sign-ins. With those two fixed and tested, the flow is safe to enable per provider;
R21-03 (broker deadline and waiter cap), R21-04 (check the CT's resolver before enabling) and R21-05/06/07
can land with them or right after, R21-04 before the first real sign-in.

After the fixes (3df6ffb server, 0614499 web, e5e3c63 deploy): every finding is addressed; see each **Fix**
line. R21-04 still needs its resolver check on the CT before the first real sign-in (README step 4).

## Test run

`MODGRAD_BACKEND=cpu cargo test -p modgrad-obs-server` at 0bfaf58 in the scratch worktree: 26 test
binaries, 238 tests of the tree plus the 5 r21 probes, 0 failed (`external_id` 21, `idp_broker` 14). The
probes assert the vulnerable behaviour, so they pass today and must be inverted when R21-01..03 are fixed.
(The tree's own tests bind ephemeral ports for their fakes, as before; the r21 probes used only
19280-19289.)
