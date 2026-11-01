//! Sign in with Hugging Face / GitHub, the app's side (docs/design/obs-external-identity.md
//! §1, §4): two browser routes that redirect (`/auth/ext/<provider>/start` and `/callback`) and
//! five API routes for the one choice an unknown identity needs (`/api/v1/auth/ext/*`).
//!
//! The browser holds only a `__Host-` cookie with a random id. What the flow needs (state, PKCE
//! verifier, nonce, the allowed destination, the session that started it) is in the server's
//! challenge table under that id, single use, 10 minutes. When no account holds the identity, the
//! callback leaves the id of a *pending identity* in a second cookie: it waits for the explicit
//! "create an account" or, from a fresh session, "add it to this account". It has its own cookie so
//! that signing in again to confirm (a flow of its own) does not replace it (review r20, R20-07).
//! Nothing about the provider's reply is ever in a URL; failures go back as a code from a closed set.
//!
//! `start` is a GET but passes [`crate::portal::csrf`]: a flow that ends in the session's own
//! account proves a credential again, so another site must not be able to begin one (review r20,
//! R20-01). Signed in, it takes `Sec-Fetch-Site: same-origin` only: `none` is also a link opened from
//! a mail or chat app (review r21, R21-01), and a browser that sends no fetch metadata gets a page
//! saying so (R21-07). Proving a credential again rotates the session in any case (see
//! [`crate::portal::finish_core`]), so a stolen copy of the cookie never becomes fresh. The callback
//! cannot pass the rule (it arrives from the provider); it is bound to the flow by the cookie and the
//! state, and nothing another site sends it spends the flow (R20-04).
//!
//! A pending identity remembers the account its flow started from: one started signed in is only
//! that account's to add, one started signed out is any account's that signs in next *in this
//! browser* (the "sign in another way, then add it" choice; the server cannot tell two people in one
//! browser apart). So it is bound to the tab that came back from the provider: the callback sends
//! that tab a one-time claim ticket in the fragment, which the page exchanges at once (`POST
//! /api/v1/auth/ext/pending/claim`) for a tab nonce that is never in a URL; showing, adding or
//! creating the identity needs that nonce in a header ([`NONCE_HEADER`]), and a URL from the
//! browser's history carries only a spent ticket (review r23, R23-01). Another sign-in hints at it
//! (and hands that tab a new ticket) only if its flow was started from that tab as a continuation:
//! the tab trades its nonce for a one-use continuation token (`POST
//! /api/v1/auth/ext/pending/continue`, 1 minute) and starts with `?pending=<token>`, which the flow
//! records (reviews r22 R22-01/02, r27 R27-01: `?pending=1` from any page of the site was enough
//! before, so another tab of the browser could take the login); any other sign-in that
//! completes in this browser ends it, unless it comes from the tab holding the nonce (a passkey or
//! zafu sign-in on the create-or-link screen; R23-01). The page says how long ago it was started.
//! It must be created or added within [`crate::extid::ACT_TTL`] (3 minutes) of the callback, or of a
//! continuation sign-in from its tab while still live; after that it ends with 410 `ext_stale`
//! (review r26), well inside the flow's own 10 minutes.
//! Sign-out ends both the flow and the pending identity (review r21, R21-02).
//!
//! All network traffic is the broker's ([`crate::broker`]); this process has no egress.

use crate::account::{AccountError, deadline, span};
use crate::auth::{Challenge, Issuer};
use crate::extid::{Dest, ExtFlow, ExtPending};
use crate::http::AppState;
use crate::portal::{PResult, PortalError, challenge_limit, csrf, finish_core, json_status, perr, session, need_fresh};
use axum::Router;
use axum::extract::{ConnectInfo, Path, Query, State as AxState};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Instant;

/// The flow cookie. `__Host-` forbids `Domain` and a `Path` other than `/` and needs `Secure`, so it is
/// never set through the session cookie's helper (which scopes `Path` to the public URL's prefix).
pub const FLOW_COOKIE: &str = "__Host-mg_ext";
/// The pending identity's cookie (same attributes).
pub const PENDING_COOKIE: &str = "__Host-mg_ext_pending";
/// The header the tab that came back from the provider sends its claim ticket in (once), then its
/// pending identity's nonce.
pub const NONCE_HEADER: &str = "x-mg-ext-nonce";

fn host_cookie(name: &str, value: &str, max_age: u64) -> HeaderValue {
    HeaderValue::from_str(&format!("{name}={value}; Secure; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}")).expect("cookie is ascii")
}

fn flow_cookie(value: &str, max_age: u64) -> HeaderValue {
    host_cookie(FLOW_COOKIE, value, max_age)
}

fn pending_cookie(value: &str, max_age: u64) -> HeaderValue {
    host_cookie(PENDING_COOKIE, value, max_age)
}

/// A host cookie's id, if well-formed (32 random bytes, b64url).
fn cookie_id(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let v = kv.trim().strip_prefix(name)?.strip_prefix('=')?;
        (v.len() == 43 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| v.to_string())
    })
}

fn flow_id(h: &HeaderMap) -> Option<String> {
    cookie_id(h, FLOW_COOKIE)
}

fn pending_id(h: &HeaderMap) -> Option<String> {
    cookie_id(h, PENDING_COOKIE)
}

/// Sign-out: the flow and the pending identity of this browser end with the session, server side
/// and in the cookie jar (review r21, R21-02). Returns the cookies that clear them.
pub(crate) fn end_with_session(st: &AppState, h: &HeaderMap) -> [HeaderValue; 2] {
    if let Some(id) = flow_id(h)
        && let Some(Challenge::ExtFlow(_)) = st.auth.peek_challenge(id.as_bytes())
    {
        st.auth.take_challenge(id.as_bytes());
    }
    if let Some(id) = pending_id(h)
        && let Some(Challenge::ExtPending(_)) = st.auth.peek_challenge(id.as_bytes())
    {
        st.auth.take_challenge(id.as_bytes());
    }
    [flow_cookie("", 0), pending_cookie("", 0)]
}

/// A random secret and its hash (the hash is what is kept): a claim ticket or a tab nonce.
fn secret() -> Option<(String, String)> {
    let n = crate::auth::random_b64url(32).ok()?;
    let h = crate::auth::hash(&n);
    Some((n, h))
}

/// A claim ticket, for the fragment, and what the pending identity keeps of it.
fn ticket(st: &AppState) -> Option<(String, (String, Instant))> {
    secret().map(|(t, h)| (t, (h, deadline(st.auth.portal.ext_ticket_ttl))))
}

/// A new claim ticket for the pending identity `id`, for the callback of the provider flow its tab
/// started with the continuation token whose hash is `bound` (review r27, R27-01): the tab's nonce
/// ends, and the tab claims a new one with the ticket. Once per token. `Err(false)` if it is gone or
/// not bound to that flow. A continuation that comes back after the act window ([`stale`]) does not
/// revive it: it ends, `Err(true)`.
fn renew_ticket(st: &AppState, id: &str, bound: &str) -> Result<String, bool> {
    // changed in place: a sign-in that ends it meanwhile cannot find it missing (review r24, R24-02)
    let renewed = st.auth.update_challenge(id.as_bytes(), |c| {
        let Challenge::ExtPending(p) = c else { return Err(false) };
        if bound.is_empty() || p.bound != bound {
            return Err(false);
        }
        p.bound = String::new();
        if stale(st, p) {
            return Err(true);
        }
        // the tab's nonce ends, and with it any token it was given that no start has spent
        p.tab = String::new();
        p.cont = None;
        let (t, kept) = ticket(st).ok_or(false)?;
        p.ticket = Some(kept);
        p.fresh = Instant::now();
        Ok(t)
    });
    let r = renewed.unwrap_or(Err(false));
    if r == Err(true) {
        end_stale(st, id);
    }
    r
}

/// Past its act window: the callback (or the last continuation from its tab) was more than
/// `ext_act_ttl` ago (review r26).
fn stale(st: &AppState, p: &ExtPending) -> bool {
    p.fresh.elapsed() > span(st.auth.portal.ext_act_ttl)
}

/// End a pending identity that went [`stale`] (it is not taken if a newer one replaced it).
fn end_stale(st: &AppState, id: &str) {
    if let Some(Challenge::ExtPending(p)) = st.auth.peek_challenge(id.as_bytes())
        && stale(st, &p)
    {
        st.auth.take_challenge(id.as_bytes());
    }
}

/// The answer to create, link (and the screen's own read) past the act window.
fn stale_error(st: &AppState) -> PortalError {
    let m = (st.auth.portal.ext_act_ttl / 60.0).ceil().max(1.0) as u64;
    let span = if m == 1 { "1 minute".to_string() } else { format!("{m} minutes") };
    perr(StatusCode::GONE, "ext_stale", format!("This login was used in this browser more than {span} ago, so it can no longer be added or used to create an account. Start the sign-in again."))
}

/// A sign-in from the pending identity's tab (a passkey or zafu continuation) succeeded: the person
/// is at the tab, so its act window starts again, if it is still live (review r26).
pub(crate) fn continued(st: &AppState, h: &HeaderMap) {
    let Some(id) = pending_id(h) else { return };
    st.auth.update_challenge(id.as_bytes(), |c| {
        if let Challenge::ExtPending(p) = c
            && !stale(st, p)
            && nonce_matches(h, &p.tab)
        {
            p.fresh = Instant::now();
        }
    });
}

/// Does this request come from the tab holding the pending identity's nonce? Then a sign-in it
/// completes is that identity's continuation (review r23, R23-01). Past its act window it is not:
/// the sign-in ends it, like any other (review r26).
pub(crate) fn from_pending_tab(st: &AppState, h: &HeaderMap) -> bool {
    let Some(id) = pending_id(h) else { return false };
    let Some(Challenge::ExtPending(p)) = st.auth.peek_challenge(id.as_bytes()) else { return false };
    nonce_matches(h, &p.tab) && !stale(st, &p)
}

/// The header's value hashes to `kept` (a tab nonce, or a ticket); an empty `kept` (nothing issued
/// or claimed yet) matches nothing.
fn nonce_matches(h: &HeaderMap, kept: &str) -> bool {
    let sent = h.get(NONCE_HEADER).and_then(|v| v.to_str().ok()).filter(|n| n.len() == 43);
    !kept.is_empty() && sent.is_some_and(|n| crate::auth::hash(n) == kept)
}

/// A sign-in that is not the pending identity's continuation completed in this browser: the login
/// waiting here may be someone else's, so it ends, server side and in the jar (review r23,
/// R23-01). Returns the cookie that clears it, if the browser had one.
pub(crate) fn drop_pending(st: &AppState, h: &HeaderMap) -> Option<HeaderValue> {
    let id = pending_id(h)?;
    if let Some(Challenge::ExtPending(_)) = st.auth.peek_challenge(id.as_bytes()) {
        st.auth.take_challenge(id.as_bytes());
    }
    Some(pending_cookie("", 0))
}

fn ttl_secs(st: &AppState) -> u64 {
    st.auth.portal.ext_ttl.ceil() as u64
}

fn redirect_uri(st: &AppState, h: &HeaderMap, p: Issuer) -> String {
    format!("{}/auth/ext/{}/callback", st.base_url(h), p.slug())
}

/// 303 to a place in the app, with the cookie change and no caching.
fn back(st: &AppState, h: &HeaderMap, fragment: &str, cookies: Vec<HeaderValue>) -> Response {
    let mut r = (StatusCode::SEE_OTHER, [(header::LOCATION, format!("{}/{fragment}", st.base_url(h))), (header::CACHE_CONTROL, "no-store".to_string()), (header::REFERRER_POLICY, "no-referrer".to_string())]).into_response();
    for c in cookies {
        r.headers_mut().append(header::SET_COOKIE, c);
    }
    r
}

fn failed(st: &AppState, h: &HeaderMap, code: &str) -> Response {
    debug_assert!(crate::extid::ERR_CODES.contains(&code));
    back(st, h, &format!("#view=login&ext_error={code}"), vec![flow_cookie("", 0)])
}

/// [`failed`] for a callback that does not belong to this browser's flow (no flow, or not its
/// provider or state): the flow and its cookie stay, so a link from another site cannot end a
/// sign-in in progress (review r20, R20-04).
fn not_ours(st: &AppState, h: &HeaderMap, code: &str) -> Response {
    debug_assert!(crate::extid::ERR_CODES.contains(&code));
    back(st, h, &format!("#view=login&ext_error={code}"), vec![])
}

async fn offered(st: &AppState, p: Issuer) -> Option<crate::extid::ExtIdp> {
    let e = st.portal.ext.clone()?;
    e.providers().await.contains(&p).then_some(e)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// A signed-in start from a browser that sends no `Sec-Fetch-Site` (Safari before 16.4, some
/// embedded webviews): it cannot show that the request came from this site's own page, so it is
/// refused, with a page that says why instead of the CSRF layer's JSON (review r21, R21-07).
fn no_fetch_metadata(st: &AppState, h: &HeaderMap, p: Issuer) -> Response {
    let b = crate::onboard::esc(&st.base_url(h));
    let t = crate::onboard::esc(p.title());
    let page = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>modgrad: this browser cannot use {t} sign-in here</title>
<style>
body{{margin:0;background:#f6f1e7;color:#1d1b18;font:15px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif}}
@media (prefers-color-scheme: dark){{body{{background:#171512;color:#ebe5d8}}}}
main{{max-width:640px;margin:0 auto;padding:24px 16px}} h1{{font-size:18px;margin:0 0 12px}} a{{color:#cf3a24}}
</style></head>
<body><main>
<h1>This browser cannot add or confirm a {t} login while signed in</h1>
<p>To keep another site from starting a sign-in in your name, modgrad needs the browser to say which page a request came from (the <code>Sec-Fetch-Site</code> header). This browser does not send it: it may be too old (Safari before 16.4) or an app's built-in browser.</p>
<p>Nothing was changed. Update the browser or open modgrad in another one, or use another way to sign in: a passkey, an email link, a zafu wallet or an SSH key.</p>
<p><a href="{b}/#view=account">Back to your account</a></p>
</main></body></html>
"#
    );
    (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], page).into_response()
}

/// `GET /auth/ext/<provider>/start?next=<allow-listed place>`: remember the flow, go to the provider.
async fn start(AxState(st): AxState<AppState>, Path(slug): Path<String>, Query(q): Query<HashMap<String, String>>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> Response {
    let Some(p) = Issuer::from_slug(&slug) else { return not_found() };
    let Some(ext) = offered(&st, p).await else { return not_found() };
    // only this site's own pages begin a flow: one that comes back with the account's own identity
    // proves a credential in the session (review r20, R20-01). Signed out, a typed address or a
    // bookmark (`none`) may too; signed in, only `same-origin`: `none` is also a link opened from a
    // mail or chat app, the ordinary way a phishing link arrives (review r21, R21-01)
    let site = h.get("sec-fetch-site").map(|v| v.to_str().unwrap_or(""));
    let signed_in = crate::portal::cookie(&h).is_some();
    if signed_in && site.is_none() {
        return no_fetch_metadata(&st, &h, p);
    }
    if let Err(e) = csrf(&st, &h) {
        return e.into_response();
    }
    if signed_in && site != Some("same-origin") {
        return perr(StatusCode::FORBIDDEN, "csrf", "cross-site request refused: signed in, a sign-in starts only from this site's own pages").into_response();
    }
    // the per-address and per-network limits of every challenge (R20-02)
    if let Err(e) = challenge_limit(&st, peer, &h) {
        return e.into_response();
    }
    let me = session(&st, &h).map(|(a, _)| a);
    // not a URL: a name from a closed set, else the default for who is asking
    let dest = q.get("next").and_then(|n| Dest::parse(n)).unwrap_or(if me.is_some() { Dest::Account } else { Dest::Login });
    // a continuation of the login waiting in this browser ("sign in another way", "confirm it's
    // you"): only from this site's own page (a planted link is `none` or cross-site), recorded in the
    // flow, not in `next` (review r22, R22-01), and only from the tab holding that login's nonce,
    // which traded it for this one-use token just before (review r27, R27-01). Anything else
    // (`pending=1`, a spent, expired or wrong token) starts a plain sign-in, which ends the login.
    let continues = q
        .get("pending")
        .filter(|t| site == Some("same-origin") && is_secret(t))
        .zip(pending_id(&h))
        .and_then(|(t, id)| spend_cont(&st, &id, t).map(|hash| (id, hash)));
    let begun = match ext.client.begin(p, &redirect_uri(&st, &h, p)).await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("identity broker begin ({}): {e}", p.slug());
            return failed(&st, &h, "ext_failed");
        }
    };
    // a flow still open in this browser is replaced (a pending identity, in its own cookie, is not)
    if let Some(old) = flow_id(&h)
        && let Some(Challenge::ExtFlow(_)) = st.auth.peek_challenge(old.as_bytes())
    {
        st.auth.take_challenge(old.as_bytes());
    }
    let id = match crate::auth::random_b64url(32) {
        Ok(i) => i,
        Err(e) => return PortalError::from(AccountError::Store(e.to_string())).into_response(),
    };
    let flow = ExtFlow { issuer: p, state: begun.state, verifier: begun.verifier, nonce: begun.nonce, dest, account: me, continues };
    if let Err(e) = st.auth.put_challenge_for(id.as_bytes(), Challenge::ExtFlow(flow), st.auth.portal.ext_ttl) {
        return PortalError::from(e).into_response();
    }
    let mut r = (StatusCode::SEE_OTHER, [(header::LOCATION, begun.url), (header::CACHE_CONTROL, "no-store".into()), (header::REFERRER_POLICY, "no-referrer".into())]).into_response();
    r.headers_mut().append(header::SET_COOKIE, flow_cookie(&id, ttl_secs(&st)));
    r
}

/// `GET /auth/ext/<provider>/callback?code&state[&iss]`. A callback with this browser's flow's
/// provider and state spends the flow and clears its cookie, whatever happens next; any other
/// leaves both alone (review r20, R20-04).
async fn callback(AxState(st): AxState<AppState>, Path(slug): Path<String>, Query(q): Query<HashMap<String, String>>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> Response {
    let Some(p) = Issuer::from_slug(&slug) else { return not_found() };
    let Some(ext) = offered(&st, p).await else { return not_found() };
    let Some(id) = flow_id(&h) else { return not_ours(&st, &h, "ext_expired") };
    // looked at, not taken, until the request is shown to be this flow's
    let Some(Challenge::ExtFlow(flow)) = st.auth.peek_challenge(id.as_bytes()) else { return not_ours(&st, &h, "ext_expired") };
    // the state in the URL is the one this browser started with (login CSRF / code injection)
    if q.get("state").map(String::as_str) != Some(flow.state.as_str()) {
        return not_ours(&st, &h, "ext_failed");
    }
    // a callback for provider A never completes a flow started for provider B (design §4.2); with
    // the right state that is a mix-up, not a stray link, so the flow is spent
    if flow.issuer != p {
        tracing::warn!("ext callback for {} on a {} flow", p.slug(), flow.issuer.slug());
        st.auth.take_challenge(id.as_bytes());
        return failed(&st, &h, "ext_failed");
    }
    // single use: of two callbacks racing with the right state, one gets the flow
    if !matches!(st.auth.take_challenge(id.as_bytes()), Some(Challenge::ExtFlow(_))) {
        return failed(&st, &h, "ext_expired");
    }
    if q.contains_key("error") {
        return failed(&st, &h, if q["error"] == "access_denied" { "ext_denied" } else { "ext_failed" });
    }
    let Some(code) = q.get("code").filter(|c| !c.is_empty() && c.len() <= 2048) else { return failed(&st, &h, "ext_failed") };
    let current = session(&st, &h);
    // the session that started the flow completes it (zafu's rule): a flow begun signed out is not
    // finished into someone else's session, nor the other way round
    if current.as_ref().map(|(a, _)| a) != flow.account.as_ref() {
        return failed(&st, &h, "ext_other_session");
    }
    let identity = match ext.client.finish(p, &redirect_uri(&st, &h, p), code, &flow.verifier, &flow.nonce, q.get("iss").map(String::as_str)).await {
        Ok(i) if i.issuer == p => i,
        Ok(_) => return failed(&st, &h, "ext_failed"),
        Err(e) => {
            tracing::warn!("identity broker finish ({}): {e}", p.slug());
            return failed(&st, &h, "ext_failed");
        }
    };
    let kind = identity.cred();
    let clear = flow_cookie("", 0);
    match (st.auth.holder_of(&kind), &current) {
        // a known identity signs in (or proves itself again in its own account's session)
        (Some(holder), cur) if cur.as_ref().is_none_or(|(a, _)| *a == holder) => {
            // this browser's pending identity, still bound to this flow's token (looked at here, checked
            // again and spent in `renew_ticket`): only then is the sign-in its continuation
            let continues = flow.continues.as_ref().filter(|(c, bound)| {
                pending_id(&h).as_deref() == Some(c.as_str()) && matches!(st.auth.peek_challenge(c.as_bytes()), Some(Challenge::ExtPending(p)) if p.bound == *bound)
            });
            match finish_core(&st, &h, peer, current, kind, false, continues.is_some()) {
                Ok(f) => {
                    // the pending identity this flow continues (this sign-in was the confirmation it
                    // needed): the page asks for it again, in this tab only, with a new ticket. Any
                    // other sign-in ended it (`finish_core`): it may be someone else's (reviews r22
                    // R22-01, r23 R23-01)
                    // past its act window it ended instead, and the tab is told so (review r26)
                    let mut clear_pending = f.clear_pending;
                    let waiting = match continues {
                        Some((c, bound)) if pending_for(&st, &h, Some(&f.account)).is_ok() => match renew_ticket(&st, c, bound) {
                            Ok(n) => Some(format!("&ext=pending&n={n}")),
                            Err(true) => Some("&ext_error=ext_stale".to_string()),
                            // no longer bound to this flow (a race with a newer continuation): this
                            // sign-in was not its continuation after all, so it ends like any other
                            Err(false) => {
                                clear_pending = drop_pending(&st, &h);
                                None
                            }
                        },
                        _ => None,
                    };
                    back(&st, &h, &format!("{}{}", flow.dest.fragment(), waiting.unwrap_or_default()), f.cookie.into_iter().chain([clear]).chain(clear_pending).collect())
                }
                Err(e) => failed(&st, &h, err_code(&e)),
            }
        }
        (Some(_), _) => failed(&st, &h, "ext_taken"),
        // unknown: nothing is created or linked until the person says so
        (None, cur) => {
            let pid = match crate::auth::random_b64url(32) {
                Ok(i) => i,
                Err(_) => return failed(&st, &h, "ext_failed"),
            };
            let Some((t, kept)) = ticket(&st) else { return failed(&st, &h, "ext_failed") };
            let now = Instant::now();
            let pending = ExtPending { identity, dest: flow.dest, account: flow.account.clone(), started: now, fresh: now, tab: String::new(), ticket: Some(kept), cont: None, bound: String::new() };
            if st.auth.put_challenge_for(pid.as_bytes(), Challenge::ExtPending(pending), st.auth.portal.ext_ttl).is_err() {
                return failed(&st, &h, "ext_failed");
            }
            // one pending identity per browser: a newer one replaces it
            if let Some(old) = pending_id(&h) {
                st.auth.take_challenge(old.as_bytes());
            }
            let view = if cur.is_some() { "account" } else { "login" };
            // the claim ticket goes to this tab only (a fragment: never sent to a server; the page
            // removes it from the URL and spends it as it loads); see [`claim`]
            back(&st, &h, &format!("#view={view}&ext=pending&n={t}"), vec![clear, pending_cookie(&pid, ttl_secs(&st))])
        }
    }
}

fn err_code(e: &PortalError) -> &'static str {
    match e.code {
        "reauth" => "ext_reauth",
        "cred_taken" => "ext_taken",
        "rate_limited" => "ext_limit",
        _ => "ext_failed",
    }
}

/// The one answer to a request without this browser's pending identity's tab nonce, whatever is or
/// is not waiting (no cookie, gone, another account's, a wrong or spent nonce): the state is not told
/// to a tab that does not hold the login (review r23, R23-02).
fn no_pending() -> PortalError {
    perr(StatusCode::NOT_FOUND, "ext_tab", "no login is waiting in this tab; start again")
}

/// This browser's pending identity, if the request may see it: it comes from the tab that holds
/// its nonce ([`NONCE_HEADER`], claimed with the ticket; review r22 R22-02, r23 R23-01; else
/// [`no_pending`], checked first, R23-02), and one started from an account's session is that
/// account's only (another account signed in here gets 409 and cannot add it, nor can a signed-out
/// browser create an account with it; review r21, R21-02). Past its act window (after the nonce
/// check, so only its tab learns it) it ends, and the answer is 410 `ext_stale` (review r26).
fn pending_of(st: &AppState, h: &HeaderMap) -> Result<(String, ExtPending), PortalError> {
    let id = pending_id(h).ok_or_else(no_pending)?;
    match st.auth.peek_challenge(id.as_bytes()) {
        Some(Challenge::ExtPending(p)) if nonce_matches(h, &p.tab) => {
            if stale(st, &p) {
                end_stale(st, &id);
                return Err(stale_error(st));
            }
        }
        _ => return Err(no_pending()),
    }
    pending_for(st, h, session(st, h).map(|(a, _)| a).as_deref())
}

/// [`pending_of`] for the account `me` (the callback: the request's cookie may just have been rotated).
fn pending_for(st: &AppState, h: &HeaderMap, me: Option<&str>) -> Result<(String, ExtPending), PortalError> {
    let gone = || perr(StatusCode::GONE, "ext_expired", "this sign-in expired; start again");
    let id = pending_id(h).ok_or_else(gone)?;
    let p = match st.auth.peek_challenge(id.as_bytes()) {
        Some(Challenge::ExtPending(p)) => p,
        _ => return Err(gone()),
    };
    if let Some(started_from) = &p.account
        && me != Some(started_from.as_str())
    {
        return Err(perr(StatusCode::CONFLICT, "ext_other_session", "this login was started from another account's session; only that account can add it"));
    }
    Ok((id, p))
}

/// `POST /api/v1/auth/ext/pending/claim` (ticket in [`NONCE_HEADER`]): the tab that came back from
/// the provider trades the one-time ticket in its fragment for the tab nonce, `{nonce}`, which it
/// keeps out of every URL. The ticket is spent by the first claim and lives `ext_ticket_ttl` (2 min);
/// the tab's nonce is replaced. Any failure is [`no_pending`] (review r23, R23-01/02).
pub(crate) async fn claim(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    let id = pending_id(&h).ok_or_else(no_pending)?;
    // checked and spent in place, under one lock: two claims cannot both win, and the entry is never
    // out of the store, so a sign-in that ends it meanwhile cannot miss it (review r24, R24-02)
    let nonce = st.auth.update_challenge(id.as_bytes(), |c| {
        let Challenge::ExtPending(p) = c else { return None };
        let live = p.ticket.as_ref().is_some_and(|(kept, t_until)| *t_until > Instant::now() && nonce_matches(&h, kept));
        let (nonce, kept) = if live { secret()? } else { return None };
        p.ticket = None;
        p.tab = kept;
        Some(nonce)
    });
    let nonce = nonce.flatten().ok_or_else(no_pending)?;
    let mut r = json_status(StatusCode::OK, json!({ "nonce": nonce }));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}

/// Shaped like a ticket, a nonce or a continuation token (32 random bytes, b64url).
fn is_secret(s: &str) -> bool {
    s.len() == 43 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `start` with `pending=<token>`: spend the continuation token of the pending identity `id`, in
/// place and once (two starts with one token: one wins), and bind the identity to the flow being
/// started; the hash it is bound by, if the token was live (review r27, R27-01).
fn spend_cont(st: &AppState, id: &str, token: &str) -> Option<String> {
    let h = crate::auth::hash(token);
    st.auth
        .update_challenge(id.as_bytes(), |c| {
            let Challenge::ExtPending(p) = c else { return None };
            let live = p.cont.as_ref().is_some_and(|(kept, until)| *until > Instant::now() && *kept == h);
            if !live {
                return None;
            }
            p.cont = None;
            p.bound = h.clone();
            Some(h)
        })
        .flatten()
}

/// `POST /api/v1/auth/ext/pending/continue` (the tab nonce in [`NONCE_HEADER`]): the tab holding the
/// waiting login is about to start a provider sign-in as its continuation ("sign in another way",
/// "confirm it's you"). It trades its nonce for a one-use token, `{token}`, that lives
/// `ext_cont_ttl` (1 minute) and goes in that start's URL (`?pending=<token>`): a navigation cannot
/// carry the header, and without this any page of the site in the same browser could continue it
/// (review r27, R27-01). The tab's nonce stays as it is until that flow comes back; a newer token
/// replaces an unspent one. Without the nonce: [`no_pending`]; past the act window: 410 `ext_stale`;
/// started from another account's session: 409.
pub(crate) async fn continue_token(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    let (id, _) = pending_of(&st, &h)?;
    let (token, kept) = secret().ok_or_else(|| PortalError::from(AccountError::Store("no randomness".into())))?;
    // set in place, with the nonce and the window checked again under the same lock (`pending_of`
    // only looked; reviews r24 R24-02, r25 R25-02)
    let set = st.auth.update_challenge(id.as_bytes(), |c| match c {
        Challenge::ExtPending(p) if nonce_matches(&h, &p.tab) && !stale(&st, p) => {
            p.cont = Some((kept, deadline(st.auth.portal.ext_cont_ttl)));
            true
        }
        _ => false,
    });
    if set != Some(true) {
        return Err(no_pending());
    }
    let mut r = json_status(StatusCode::OK, json!({ "token": token }));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}

/// `GET /api/v1/auth/ext/pending`: who the provider said this is, for the create-or-link screen.
/// Reads only; the display name is the only thing shown.
pub(crate) async fn pending(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    let (_, p) = pending_of(&st, &h)?;
    let kind = p.identity.cred();
    // how long ago it was started: the page says so, so that a login someone else began in this
    // browser does not pass for one's own (review r21, R21-02)
    let age = p.started.elapsed().as_secs_f64().round() as u64;
    Ok(axum::Json(json!({ "issuer": p.identity.issuer.as_str(), "title": p.identity.issuer.title(), "display": kind.label(), "signed_in": session(&st, &h).is_some(), "age": age })).into_response())
}

/// `DELETE /api/v1/auth/ext/pending`: forget it.
pub(crate) async fn cancel(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    if let Some(id) = pending_id(&h)
        && let Some(Challenge::ExtPending(_)) = st.auth.peek_challenge(id.as_bytes())
    {
        st.auth.take_challenge(id.as_bytes());
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(header::SET_COOKIE, pending_cookie("", 0));
    Ok(r)
}

/// `POST /api/v1/auth/ext/create`: the explicit "Create an account". Signed out only (signed in,
/// the choice is to add it to the account you have), under the per-address and per-network limits.
pub(crate) async fn create(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    let (id, p) = pending_of(&st, &h)?;
    if session(&st, &h).is_some() {
        return Err(perr(StatusCode::CONFLICT, "signed_in", "you are signed in: add this login to your account, or sign out to create a new account"));
    }
    // held for this create in place: its tab nonce is set aside, so a second create (or link) finds
    // no match, while the entry stays in the store for a sign-in that ends it (review r24, R24-02)
    let held = st.auth.update_challenge(id.as_bytes(), |c| match c {
        Challenge::ExtPending(q) if !q.tab.is_empty() && nonce_matches(&h, &q.tab) => Some(std::mem::take(&mut q.tab)),
        _ => None,
    });
    let tab = held.flatten().ok_or_else(|| perr(StatusCode::GONE, "ext_expired", "this sign-in expired; start again"))?;
    let kind = p.identity.cred();
    match finish_core(&st, &h, peer, None, kind, true, true) {
        Ok(f) => {
            st.auth.take_challenge(id.as_bytes());
            let mut r = json_status(StatusCode::OK, json!({ "account": { "id": f.account, "created": f.created_at }, "linked": f.linked, "created": f.created, "next": p.dest.fragment() }));
            r.headers_mut().append(header::SET_COOKIE, pending_cookie("", 0));
            if let Some(c) = f.cookie {
                r.headers_mut().append(header::SET_COOKIE, c);
            }
            Ok(r)
        }
        Err(e) => {
            // a limit says "later": the pending identity waits out its own lifetime, with its tab
            // nonce back, unless a sign-in ended it (or a continuation renewed it) meanwhile
            st.auth.update_challenge(id.as_bytes(), |c| {
                if let Challenge::ExtPending(q) = c
                    && q.tab.is_empty()
                    && q.ticket.is_none()
                {
                    q.tab = tab;
                }
            });
            Err(e)
        }
    }
}

/// `POST /api/v1/auth/ext/link`: add the pending identity to the signed-in account, from a
/// session that proved a credential in the last 10 minutes (design §4.3), with a notice.
pub(crate) async fn link(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    // a stale session keeps the pending identity: sign in again here, then confirm
    let (account, _) = need_fresh(&st, &h)?;
    let (id, p) = pending_of(&st, &h)?;
    let current = session(&st, &h);
    let kind = p.identity.cred();
    // held for this link in place, as create holds it: a second link (or create) racing this one
    // finds no match and is refused, instead of finishing too (review r25, R25-02)
    let held = st.auth.update_challenge(id.as_bytes(), |c| match c {
        Challenge::ExtPending(q) if !q.tab.is_empty() && nonce_matches(&h, &q.tab) => Some(std::mem::take(&mut q.tab)),
        _ => None,
    });
    let tab = held.flatten().ok_or_else(|| perr(StatusCode::GONE, "ext_expired", "this sign-in expired; start again"))?;
    let f = match finish_core(&st, &h, peer, current, kind.clone(), false, true) {
        Ok(f) => {
            st.auth.take_challenge(id.as_bytes());
            f
        }
        Err(e) => {
            // refused (taken meanwhile, a limit): the tab nonce goes back, unless a sign-in ended the
            // pending identity (or a continuation renewed it) meanwhile
            st.auth.update_challenge(id.as_bytes(), |c| {
                if let Challenge::ExtPending(q) = c
                    && q.tab.is_empty()
                    && q.ticket.is_none()
                {
                    q.tab = tab;
                }
            });
            return Err(e);
        }
    };
    debug_assert_eq!(f.account, account);

    let mut r = json_status(StatusCode::OK, json!({ "account": { "id": f.account, "created": f.created_at }, "linked": f.linked, "created": false, "next": p.dest.fragment() }));
    r.headers_mut().append(header::SET_COOKIE, pending_cookie("", 0));
    // an identity this account already holds is a credential proven again: the session rotated
    if let Some(c) = f.cookie {
        r.headers_mut().append(header::SET_COOKIE, c);
    }
    Ok(r)
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/auth/ext/:provider/start", get(start)).route("/auth/ext/:provider/callback", get(callback))
}
