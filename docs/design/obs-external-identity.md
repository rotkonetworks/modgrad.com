# Sign in with Hugging Face / GitHub (external identity)

Status: design, 2026-11-01. Ships disabled; enabled per provider once its OAuth app is registered.

## 1. The job, and the UX that follows from it

The user's job is "get my training run on a dashboard in 30 seconds, then keep or share it", not "make an
account". So:

1. **No account to start.** Unchanged: the SDK makes an anonymous project and prints its board link.
2. **The account appears at the moment of value.** The anonymous board shows one banner: "Keep this project:
   it expires in N days" -> sign-in.
3. **One obvious button.** The sign-in page shows **Continue with Hugging Face** (primary) and **Use a passkey**
   (secondary). Everything else (GitHub, email, zafu, SSH) is under **Other ways**. A provider that is not
   configured on this server is not shown.
4. **No silent decisions.** Signing in with an external identity no account knows does not create an account by
   itself. One screen asks: "No modgrad account uses this Hugging Face login. **Create an account** or **sign in
   another way** to add it to the account you have." Creating is an explicit act.
5. **Least data.** Stored: issuer, subject, display name. Not the email, not tokens. Notices of added or removed
   sign-in methods also go to an in-app notice list (accounts without email still see them).
6. **Recovery.** An account with a single sign-in method sees, once, "Add a second way to sign in" on the
   account page.

## 2. Layers

* **Authenticators** prove who you are: passkey, zafu, SSH key, email link, external identity.
* **Accounts** are sets of authenticators.
* **Authorisation** is project tokens, sessions, signed URLs.

An external provider is only an authenticator. It grants nothing, and **no provider token is kept**: a database
leak gives no power over anyone's Hugging Face or GitHub.

## 3. Types

```rust
/// What a provider proved, and nothing else. Built only by the broker.
pub struct VerifiedIdentity { pub issuer: Issuer, pub subject: String, pub display: Option<String> }
pub enum Issuer { HuggingFace, GitHub }            // closed set; config enables each
pub enum CredKind { ..., External { issuer: Issuer, subject: String } }
```

* The key is `(issuer, subject)`. Hugging Face is OIDC: the ID token is verified (issuer, audience, nonce,
  expiry, signature against the provider's JWKS). GitHub is not OIDC: an adapter reads `GET /user` with the
  just-issued token and takes the **numeric id** as subject (never the login, which can be renamed and reused).
* Everything above the broker sees one shape; the account code never names a provider.

## 4. Invariants (each a test)

1. **Identity:** accounts are matched by `(issuer, subject)` only. Email is never used to match or merge.
2. **Flow binding:** `state` and the PKCE verifier live in a `__Host-` cookie (Secure, Path=/, no Domain,
   HttpOnly, SameSite=Lax, 10-minute life, single use); the ID token's `nonce` must match; the redirect URI is
   exact and per provider (`/auth/ext/<provider>/callback`); the authorisation response's `iss` is checked when
   the provider sends it (mix-up defence, RFC 9207); a callback for provider A never completes a flow started
   for provider B. `start` passes the CSRF rule of the state-changing routes (another site cannot begin a flow
   that would make a stale session fresh), and a callback without the flow's state spends nothing (review r20).
   Signed in, `start` takes `Sec-Fetch-Site: same-origin` only (`none` is also a link opened from a mail or
   chat app); a browser that sends no fetch metadata gets a page saying why (review r21).
3. **Linking:** an external identity is added to an account only from a signed-in session that proved a
   credential in the last 10 minutes (the r7 rule), on an explicit confirm, with a notice. Proving a
   credential again in a session (any method) gives it a new cookie and ends the old one, so a stolen copy of
   a stale cookie never becomes fresh (review r21). The new cookie is the same session family and keeps its
   start time. Sign-out and revoke end the family (review r22). A sign-out with a cookie rotated in the last 5
   minutes ends that family too, but unlike one with the live cookie it leaves the account's signed URLs valid
   (review r23). Only a response that issues a cookie sets one (review r22), and `/me` re-sends the family's
   live cookie at most once a day. A family ends 90 days after its first sign-in, however active; then a sign-in
   is needed (review r23).
4. **Creation:** only on the explicit "Create an account" choice; counts against the existing per-address and
   per-/48 account limits; the pending identity is held server-side (by a single-use id in its own `__Host-`
   cookie, so a sign-in to confirm it's you does not replace it; review r20), never in a URL. It records the
   account its flow started from: started signed in, only that account may add it (and nobody may create
   with it); started signed out, it may be created, or added by the account that signs in next in this
   browser. It is bound to the tab that came back from the provider, in two halves (reviews r22, r23):
   * The **claim ticket** is what a URL carries. The callback puts it in the fragment. It is one-time: the page
     removes it from the URL and spends it as it loads (`POST /api/v1/auth/ext/pending/claim`), and it lives
     2 minutes. A URL from the browser's history, copied or planted, carries a spent or expired ticket.
   * The **tab nonce** is what the ticket buys. It is never in a URL or in storage: the page keeps it in
     memory only (review r24), so a reload, a session restore, Ctrl+Shift+T, "Duplicate tab" or a
     `window.open` copy carries none. A page brought back by Back from the back/forward cache keeps its
     memory, and so its nonce; the page treats that restore as a reload (below; review r25). Showing, adding or creating the identity needs it. Without it, every
     state answers the same 404. The page claims the ticket before anything else it asks the server.

   Reloading the create-or-link screen (or the account page's prompt), or reopening or restoring it, loses the
   login: the page remembers in `sessionStorage` only that a login waited there and its provider's name (no
   secret), says the sign-in was interrupted, and ends it (`DELETE /api/v1/auth/ext/pending`, which needs only
   the pending cookie). The person starts again.

   The back/forward cache (review r25, R25-01): a page left in the same tab (to a provider from "sign in
   another way" whose page the person does not finish, or to another site) and brought back by Back is not a
   new document, so nothing above runs and its memory still holds the nonce. The page listens for `pageshow`
   with `persisted` and, if it holds a nonce, does what a reload does: forgets it, says interrupted, sends the
   DELETE. It does not send the DELETE on `pagehide`: "sign in another way" leaves the page that way, and that
   would end the login it continues. As defence in depth the server sends the app's HTML (the shell, not the
   hashed assets) with `Cache-Control: no-store`, which keeps it out of the back/forward cache in browsers that
   honour it, so Back loads it afresh and the reload path runs; Chromium is rolling out a cache for such pages,
   so the `pageshow` handler is the fix and the header is not. Accepted side effect: after a provider
   continuation succeeded (a new document, a new nonce, the add prompt), Back onto the old create-or-link page
   (still cached) fires the handler with the old nonce, and its cookie-only DELETE ends the newer waiting login
   too. That is a nuisance in the "a reload loses it" class, and the DELETE stays cookie-only on purpose.

   A provider error or a cancel during "sign in another way" comes back as a new document without a ticket,
   so the login that waited ends the same way. The page shows the provider's message and adds that the
   waiting login has ended too and which sign-in to start again (review r25, R25-04).

   A provider sign-in hints at it, with a new ticket (the old nonce ends), only when that flow was started
   from the tab as its continuation (review r27, R27-01). A navigation cannot carry the nonce header, so the
   tab first trades its nonce for a **continuation token** (`POST /api/v1/auth/ext/pending/continue`,
   CSRF-checked, the nonce in the header; 410 `ext_stale` past the act window): one use, 1 minute
   (`extid::CONT_TTL`, `PortalConfig::ext_cont_ttl`), kept on the pending identity, a newer one replacing an
   unspent one. The page then navigates to `start?pending=<token>`. `start` (same-origin only) spends it and
   records the pending identity and the token in the flow (not a `next` value), and binds the identity to
   that flow; the callback hints, and renews the ticket, only for the flow it is bound to, once. Anything
   else is a plain sign-in: `pending=1` (what r22-r26 took, from any page of the site in this browser, even
   after the tab was closed), a spent, expired, made-up or another login's token. In a URL the token is
   like the ticket: spent by the time the history holds it. A sign-in by another method (passkey, zafu) sent
   with the tab nonce is its continuation too, and the nonce stays as it is. Any other sign-in in this
   browser ends it, including an email link, which opens in another
   tab. Sign-out ends it, and any flow in progress (review r21).

   **The act window** (review r26). The pending identity must be created or added within **3 minutes**
   (`extid::ACT_TTL`, `PortalConfig::ext_act_ttl`) of the callback that made it. A continuation from its
   tab (a provider flow started with its continuation token, or a passkey, zafu or email sign-in sent with
   the tab nonce)
   starts the 3 minutes again, but only while they have not run out: after that, the continuation is a
   sign-in like any other and ends it, and a provider continuation comes back with
   `ext_error=ext_stale`. Past the window, the tab's read, Create and Add answer 410 `ext_stale` ("used
   in this browser more than 3 minutes ago … Start the sign-in again") and the pending identity ends; a
   request without the tab nonce still gets the one 404. The flow's own 10 minutes (§4.2, the round trip
   to the provider) are separate and unchanged; the pending identity's entry still lives at most 10
   minutes, but past its act window it can no longer be used. The pending identity, its tickets and tokens
   and the challenge table are memory only, so their times run on the monotonic clock (`Instant`; review
   r27, R27-02): a step of the host's wall clock neither reopens nor ends them.

   Every screen that offers Create or Add (create-or-link signed out or signed in, and the account
   page's prompt) says "This GitHub login was used N minutes ago in this browser. If that was not you
   (a shared computer), press Cancel", and that it works for a few minutes only.

   Every client-side path that ends the waiting login (the page forgets the nonce and sends `DELETE
   /api/v1/auth/ext/pending`, unless the server already ended it):
   * a load of a tab where a login waited without a ticket: a reload, a session restore, Ctrl+Shift+T,
     "Duplicate tab", a `window.open` copy, a URL from the history (its ticket spent) (review r24);
   * Back onto a page kept in the back/forward cache (`pageshow` with `persisted`; review r25);
   * leaving the sign-in or account page for any other view of the app in the same document: a header
     view tab, an in-app link, Back or Forward over a pushed hash (review r26, R26-01). It fires on the
     move from `login`/`account` to another view, not on every hash change: a provider continuation
     whose `next` is the anonymous board being kept (`board:anon-…`) is a new document that loads on
     the board with its new ticket, and keeps the login there until the person opens the account page
     to add it. Moving between the sign-in and the account page keeps it (a sign-in on the
     create-or-link screen goes on to the account page's "Add it"). A move made before the page's claim
     was answered (no nonce yet to end) is caught when the claim lands: on a view other than the sign-in,
     the account page or the place the page loaded on, it ends the login the same way (review r27). The
     DELETE is sent with `keepalive`, so a move that reloads the page (another board) does not abort it;
   * a provider error or cancel during "sign in another way" (a new document without a ticket; R25-04);
   * Cancel, sign-out, and Create or Add themselves (one use).

   And on the server: any sign-in in this browser that is not its continuation (a provider sign-in is
   one only with the tab's continuation token), sign-out, the act window, and the 10-minute lifetime.

   The screen names the identity by its display name (if username-shaped) beside the provider's stable id,
   "alice-gh (GitHub #4242)", and so does the account's credential list (review r24).

   What is left: **someone using the same browser within the short window (3 minutes) after the
   original user reached the create-or-link screen** (or after their last continuation from it), in the
   tab still showing that screen or the account page's prompt. The screen tells them whose login it is
   and how long ago it was used (from the callback, not the last continuation, so it may say more
   minutes than the window; review r27, R27-05). Also, within those 3 minutes: an attacker who stops her
   own page before its script claims the ticket, then plants the unclaimed ticket (2 minutes). Another
   tab of the browser, open or opened later, cannot continue it (review r27, R27-01): it holds no nonce,
   so it gets no continuation token, and its sign-in ends the login.

   That tab brought back by a session restore after a browser restart was real (confirmed in Chromium 156,
   review r24 R24-01: the next person could press Create). With the nonce in memory it brings back nothing.
   Back to a cached create-or-link page after the person left it in the same tab was real too (Chromium 156,
   review r25 R25-01, no warning and Create offered); the `pageshow` handler ends it. Leaving it for another
   view of the app and coming back by "sign in" or Back was real (Chromium 156, review r26 R26-01, no
   warning and Create offered); leaving the portal ends it. Another tab's `start?pending=1` taking it,
   also after its tab was closed, was real (Chromium 156, review r27 R27-01: the other tab got the add
   prompt and added it to its own account); the continuation token ends it. Rounds r23-r27 each found one
   more way to bring the screen back in the same browser; the act window bounds whatever path is still
   unfound to 3 minutes after the person last acted on it.
5. **No retained authority:** the provider's access/refresh tokens are dropped as soon as the identity is read;
   the requested scopes are the minimum (`openid profile` on Hugging Face; no scopes on GitHub, which still
   allows `GET /user`).
6. **No open redirect:** the post-sign-in destination is a same-origin path from a fixed allow-list, carried in
   the flow, not a free URL parameter.

## 5. The broker (egress lives in one small place)

The app has no outbound network (r17: nft drops new connections from its UID range). OAuth needs outbound calls
(token, JWKS, userinfo/`/user`). So a separate **`modgrad-idp-broker`**:

* its own hardened unit (DynamicUser, no capabilities, same sandbox as the app), the only process whose egress is
  allowed, and only to the providers' hosts on 443 (nft rule on its UID/cgroup);
* holds the client secrets (systemd `LoadCredential=`, never in the app's environment);
* listens on a unix socket; the app connects for two operations: `begin(provider) -> authorize URL + flow
  secrets` and `finish(provider, code, flow secrets) -> VerifiedIdentity`;
* the app checks the socket peer is the broker (`SO_PEERCRED`), the broker trusts only the app's UID;
* never sees run data, sessions or tokens of ours.

A broker bug cannot read anyone's runs; an app bug cannot reach the internet or the client secrets.

## 6. CLI

`modgrad login` uses our own device flow: the CLI shows a short code; the user approves it in a browser where
they are signed in (by any method). The CLI never talks to a provider. (Slice 3.)

## 7. E2E

An external identity carries no key material, so it cannot unlock an E2E project. Turning E2E on says: "Encrypted
projects need a passkey or zafu to unlock" with one button to add one.

## 8. Slices

1. Types, account rules (match, link, create, notices), the broker (HF OIDC + GitHub), the routes and the UX
   (primary button, Other ways, create-or-link screen, keep-this-project banner, second-method nudge); disabled
   unless configured. Tests for every invariant against a fake provider.
2. A review round on the flow (state, PKCE, nonce, mix-up, open redirect, linking, broker boundary), then enable
   per provider.
3. The CLI device flow.
