//! Sign in with Hugging Face / GitHub, the app's side (docs/design/obs-external-identity.md
//! §1, §4): two browser routes that redirect (`/auth/ext/<provider>/start` and `/callback`) and
//! four API routes for the one choice an unknown identity needs (`/api/v1/auth/ext/*`).
//!
//! The browser holds only a `__Host-` cookie with a random id. What the flow needs (state, PKCE
//! verifier, nonce, the allowed destination, the session that started it) is in the server's
//! challenge table under that id, single use, 10 minutes. After the callback the cookie holds the
//! id of a *pending identity* instead, when no account holds the identity: it waits for the
//! explicit "create an account" or, from a fresh session, "add it to this account". Nothing about
//! the provider's reply is ever in a URL; failures go back as a code from a closed set.
//!
//! All network traffic is the broker's ([`crate::broker`]); this process has no egress.

use crate::account::AccountError;
use crate::auth::{Challenge, Issuer};
use crate::extid::{Dest, ExtFlow, ExtPending};
use crate::http::AppState;
use crate::portal::{PResult, PortalError, finish_core, json_status, perr, session, need_fresh, client_ip, CHALLENGES_PER_IP};
use axum::Router;
use axum::extract::{ConnectInfo, Path, Query, State as AxState};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;

/// The flow cookie. `__Host-` forbids `Domain` and a `Path` other than `/` and needs `Secure`, so it is
/// never set through the session cookie's helper (which scopes `Path` to the public URL's prefix).
pub const FLOW_COOKIE: &str = "__Host-mg_ext";

fn flow_cookie(value: &str, max_age: u64) -> HeaderValue {
    HeaderValue::from_str(&format!("{FLOW_COOKIE}={value}; Secure; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}")).expect("cookie is ascii")
}

/// The flow cookie's id, if well-formed (32 random bytes, b64url).
fn flow_id(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let v = kv.trim().strip_prefix(FLOW_COOKIE)?.strip_prefix('=')?;
        (v.len() == 43 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| v.to_string())
    })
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

async fn offered(st: &AppState, p: Issuer) -> Option<crate::extid::ExtIdp> {
    let e = st.portal.ext.clone()?;
    e.providers().await.contains(&p).then_some(e)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// `GET /auth/ext/<provider>/start?next=<allow-listed place>`: remember the flow, go to the provider.
async fn start(AxState(st): AxState<AppState>, Path(slug): Path<String>, Query(q): Query<HashMap<String, String>>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> Response {
    let Some(p) = Issuer::from_slug(&slug) else { return not_found() };
    let Some(ext) = offered(&st, p).await else { return not_found() };
    if !st.portal.allow("challenge", &client_ip(peer.map(|c| c.0), &h), CHALLENGES_PER_IP, modgrad_obs::now_unix()) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many sign-in attempts from this address; wait a few minutes").into_response();
    }
    let me = session(&st, &h).map(|(a, _)| a);
    // not a URL: a name from a closed set, else the default for who is asking
    let dest = q.get("next").and_then(|n| Dest::parse(n)).unwrap_or(if me.is_some() { Dest::Account } else { Dest::Login });
    let begun = match ext.client.begin(p, &redirect_uri(&st, &h, p)).await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("identity broker begin ({}): {e}", p.slug());
            return failed(&st, &h, "ext_failed");
        }
    };
    // a flow still open in this browser is replaced
    if let Some(old) = flow_id(&h) {
        st.auth.take_challenge(old.as_bytes());
    }
    let id = match crate::auth::random_b64url(32) {
        Ok(i) => i,
        Err(e) => return PortalError::from(AccountError::Store(e.to_string())).into_response(),
    };
    let flow = ExtFlow { issuer: p, state: begun.state, verifier: begun.verifier, nonce: begun.nonce, dest, account: me };
    if let Err(e) = st.auth.put_challenge_for(id.as_bytes(), Challenge::ExtFlow(flow), st.auth.portal.ext_ttl) {
        return PortalError::from(e).into_response();
    }
    let mut r = (StatusCode::SEE_OTHER, [(header::LOCATION, begun.url), (header::CACHE_CONTROL, "no-store".into()), (header::REFERRER_POLICY, "no-referrer".into())]).into_response();
    r.headers_mut().append(header::SET_COOKIE, flow_cookie(&id, ttl_secs(&st)));
    r
}

/// `GET /auth/ext/<provider>/callback?code&state[&iss]`. Whatever happens, the flow is spent and
/// the cookie cleared.
async fn callback(AxState(st): AxState<AppState>, Path(slug): Path<String>, Query(q): Query<HashMap<String, String>>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> Response {
    let Some(p) = Issuer::from_slug(&slug) else { return not_found() };
    let Some(ext) = offered(&st, p).await else { return not_found() };
    let Some(id) = flow_id(&h) else { return failed(&st, &h, "ext_expired") };
    let Some(Challenge::ExtFlow(flow)) = st.auth.take_challenge(id.as_bytes()) else { return failed(&st, &h, "ext_expired") };
    // a callback for provider A never completes a flow started for provider B (design §4.2)
    if flow.issuer != p {
        tracing::warn!("ext callback for {} on a {} flow", p.slug(), flow.issuer.slug());
        return failed(&st, &h, "ext_failed");
    }
    // the state in the URL is the one this browser started with (login CSRF / code injection)
    if q.get("state").map(String::as_str) != Some(flow.state.as_str()) {
        return failed(&st, &h, "ext_failed");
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
        (Some(holder), cur) if cur.as_ref().is_none_or(|(a, _)| *a == holder) => match finish_core(&st, &h, peer, current, kind, false) {
            Ok(f) => back(&st, &h, &flow.dest.fragment(), f.cookie.into_iter().chain([clear]).collect()),
            Err(e) => failed(&st, &h, err_code(&e)),
        },
        (Some(_), _) => failed(&st, &h, "ext_taken"),
        // unknown: nothing is created or linked until the person says so
        (None, cur) => {
            let pid = match crate::auth::random_b64url(32) {
                Ok(i) => i,
                Err(_) => return failed(&st, &h, "ext_failed"),
            };
            if st.auth.put_challenge_for(pid.as_bytes(), Challenge::ExtPending(ExtPending { identity, dest: flow.dest }), st.auth.portal.ext_ttl).is_err() {
                return failed(&st, &h, "ext_failed");
            }
            let view = if cur.is_some() { "account" } else { "login" };
            back(&st, &h, &format!("#view={view}&ext=pending"), vec![flow_cookie(&pid, ttl_secs(&st))])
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

fn pending_of(st: &AppState, h: &HeaderMap) -> Result<(String, ExtPending), PortalError> {
    let gone = || perr(StatusCode::GONE, "ext_expired", "this sign-in expired; start again");
    let id = flow_id(h).ok_or_else(gone)?;
    match st.auth.peek_challenge(id.as_bytes()) {
        Some(Challenge::ExtPending(p)) => Ok((id, p)),
        _ => Err(gone()),
    }
}

/// `GET /api/v1/auth/ext/pending`: who the provider said this is, for the create-or-link screen.
/// Reads only; the display name is the only thing shown.
pub(crate) async fn pending(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    let (_, p) = pending_of(&st, &h)?;
    let kind = p.identity.cred();
    Ok(axum::Json(json!({ "issuer": p.identity.issuer.as_str(), "title": p.identity.issuer.title(), "display": kind.label(), "signed_in": session(&st, &h).is_some() })).into_response())
}

/// `DELETE /api/v1/auth/ext/pending`: forget it.
pub(crate) async fn cancel(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    if let Some(id) = flow_id(&h) {
        st.auth.take_challenge(id.as_bytes());
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(header::SET_COOKIE, flow_cookie("", 0));
    Ok(r)
}

/// `POST /api/v1/auth/ext/create`: the explicit "Create an account". Signed out only (signed in,
/// the choice is to add it to the account you have), under the per-address and per-network limits.
pub(crate) async fn create(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    let (id, p) = pending_of(&st, &h)?;
    if session(&st, &h).is_some() {
        return Err(perr(StatusCode::CONFLICT, "signed_in", "you are signed in: add this login to your account, or sign out to create a new account"));
    }
    let (_, until) = st.auth.take_challenge_until(id.as_bytes()).map(|(c, e)| (c, e)).ok_or_else(|| perr(StatusCode::GONE, "ext_expired", "this sign-in expired; start again"))?;
    let kind = p.identity.cred();
    match finish_core(&st, &h, peer, None, kind, true) {
        Ok(f) => {
            let mut r = json_status(StatusCode::OK, json!({ "account": { "id": f.account, "created": f.created_at }, "linked": f.linked, "created": f.created, "next": p.dest.fragment() }));
            r.headers_mut().append(header::SET_COOKIE, flow_cookie("", 0));
            if let Some(c) = f.cookie {
                r.headers_mut().append(header::SET_COOKIE, c);
            }
            Ok(r)
        }
        Err(e) => {
            // a limit says "later": the pending identity waits out its own lifetime
            st.auth.restore_challenge(id.as_bytes(), Challenge::ExtPending(p), until);
            Err(e)
        }
    }
}

/// `POST /api/v1/auth/ext/link`: add the pending identity to the signed-in account, from a
/// session that proved a credential in the last 10 minutes (design §4.3), with a notice.
pub(crate) async fn link(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    let (id, p) = pending_of(&st, &h)?;
    // a stale session keeps the pending identity: sign in again here, then confirm
    let (account, _) = need_fresh(&st, &h)?;
    let current = session(&st, &h);
    let kind = p.identity.cred();
    st.auth.take_challenge(id.as_bytes());
    let f = finish_core(&st, &h, peer, current, kind.clone(), false)?;
    debug_assert_eq!(f.account, account);

    let mut r = json_status(StatusCode::OK, json!({ "account": { "id": f.account, "created": f.created_at }, "linked": f.linked, "created": false, "next": p.dest.fragment() }));
    r.headers_mut().append(header::SET_COOKIE, flow_cookie("", 0));
    Ok(r)
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/auth/ext/:provider/start", get(start)).route("/auth/ext/:provider/callback", get(callback))
}
