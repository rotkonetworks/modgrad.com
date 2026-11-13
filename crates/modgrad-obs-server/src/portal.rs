//! The account portal over HTTP: `/api/v1/auth/*` (sign in with an email
//! link, a zafu signature, a passkey, or an `ssh <server> login` link) and
//! `/api/v1/me/*` (credentials, projects, tokens, sessions). The contract
//! is `docs/design/portal-spec.md`; the account rules are in [`crate::account`].
//!
//! Sessions are a cookie (`mg_session`, HttpOnly, SameSite=Lax, Secure
//! under an https `--public-url`). Every state-changing request here passes
//! [`csrf`]: a browser's `Sec-Fetch-Site` must be `same-origin`/`none`,
//! else its `Origin` must be this site's; a request with neither header
//! (curl) may not carry the cookie. Errors are `{error, code}`.
//!
//! The origin is `--public-url`'s, else the request's own (Host /
//! X-Forwarded-*), which is also how a dev server works on localhost. The
//! WebAuthn rpId is the origin's host.
//!
//! [`access`] and [`viewer`] are the read side: what the rest of the API
//! asks before serving a private project.

use crate::account::{Access, AccountError, SignIn, Viewer, normalize_email};
use crate::auth::{Challenge, Cred, CredKind, Visibility};
use crate::http::AppState;
use crate::mail::{LogMailer, Mailer, sign_in_mail};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, Request, State as AxState};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

/// The session cookie's name.
pub const COOKIE: &str = "mg_session";
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Portal parts of [`AppState`]: the mailer, the email rate limits, and
/// the SSH sign-in command to show.
#[derive(Clone)]
pub struct Portal {
    pub mailer: Arc<dyn Mailer>,
    limits: Arc<Mutex<Limits>>,
    /// Anonymous project creation: per client address, and in total.
    anon: Arc<Mutex<(HashMap<String, VecDeque<f64>>, VecDeque<f64>, f64)>>,
    /// Other per-address sliding windows ([`Portal::allow`]), by (what, address).
    /// (what, client) -> (window seconds, times); plus when it was last swept
    windows: Arc<Mutex<(HashMap<(&'static str, String), (f64, VecDeque<f64>)>, f64)>>,
    /// Open live streams per client.
    streams: Arc<Mutex<HashMap<String, usize>>>,
    /// E.g. `ssh -p 2222 modgrad.com login` or `ssh ssh.modgrad.com login`; None = no SSH door.
    pub ssh_login: Option<String>,
    /// The identity broker (`--idp-broker-socket`); None = no external sign-in.
    pub ext: Option<crate::extid::ExtIdp>,
}

/// New anonymous projects per client address per hour, and per hour in
/// total: each one carries its own storage allowance, so creating them is
/// rate limited (sign in for more).
pub const ANON_PER_IP_HOUR: usize = 10;
pub const ANON_TOTAL_HOUR: usize = 600;

/// Requests per client per minute, on every route (the static app included):
/// a page load and a busy board stay far under it; a loop does not.
pub const REQUESTS_PER_CLIENT: (usize, f64) = (3000, 60.0);
/// Live streams (SSE) one client may hold open.
pub const STREAMS_PER_CLIENT: usize = 16;

/// The per-client request limit, in front of every route (review r3b: there
/// was none on the data plane). 429 with Retry-After.
pub async fn rate_layer(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, req: Request, next: Next) -> Response {
    let key = client_ip(peer.map(|c| c.0), req.headers());
    if !st.portal.allow("request", &key, REQUESTS_PER_CLIENT, modgrad_obs::now_unix()) {
        let mut r = (StatusCode::TOO_MANY_REQUESTS, axum::Json(json!({ "error": "too many requests from this address; slow down", "code": "rate_limited" }))).into_response();
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
        return r;
    }
    next.run(req).await
}

impl Portal {
    /// Take one of a client's live-stream slots (released when the returned
    /// guard drops), or None at [`STREAMS_PER_CLIENT`].
    pub fn stream_slot(&self, key: &str) -> Option<StreamSlot> {
        let mut m = self.streams.lock().unwrap();
        let n = m.entry(key.to_string()).or_default();
        if *n >= STREAMS_PER_CLIENT {
            return None;
        }
        *n += 1;
        Some(StreamSlot(self.streams.clone(), key.to_string()))
    }
}

/// A held live-stream slot.
pub struct StreamSlot(Arc<Mutex<HashMap<String, usize>>>, String);
impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.1);
            }
        }
    }
}

/// Sign-in challenges (passkey, zafu) per address per 10 minutes: they are
/// held in a bounded table, so one client must not be able to fill it.
pub const CHALLENGES_PER_IP: (usize, f64) = (30, 600.0);
/// The same per IPv6 /48 or IPv4 /24 (review r20, R20-02): per /64 alone, one /48 (65,536 /64s)
/// filled the 100,000-entry table in seconds and every sign-in got 503. At 300 a net per 10 minutes
/// (a challenge lives 5 or 10), filling it takes 334 networks; one holds 0.3% of it.
pub const CHALLENGES_PER_NET: (usize, f64) = (300, 600.0);
/// New accounts per client address, and overall, per hour.
pub const ACCOUNTS_PER_IP: (usize, f64) = (5, 3600.0);
/// New accounts per IPv6 /48 or IPv4 /24, per hour.
pub const ACCOUNTS_PER_NET: (usize, f64) = (20, 3600.0);
/// Handle changes per account per day.
pub const HANDLE_CHANGES: (usize, f64) = (5, 86400.0);
/// New SSH keys (each one an account and a project) per address per hour.
pub const NEW_KEYS_PER_IP: (usize, f64) = (5, 3600.0);

impl Portal {
    /// Count one `what` for `ip` if fewer than `max` happened in the last `window` seconds.
    pub fn allow(&self, what: &'static str, ip: &str, (max, window): (usize, f64), now: f64) -> bool {
        let mut g = self.windows.lock().unwrap();
        let (m, swept) = &mut *g;
        // expired windows go at most once a minute (each by its own length: a day-long handle
        // window is not dropped after an hour), not on every call once the map is big (review r8)
        if m.len() > 10_000 && now - *swept > 60.0 {
            m.retain(|_, (w, q)| q.back().is_some_and(|t| now - t < *w));
            *swept = now;
        }
        let (w, q) = m.entry((what, ip.to_string())).or_insert_with(|| (window, VecDeque::new()));
        *w = window;
        while q.front().is_some_and(|t| now - t >= window) {
            q.pop_front();
        }
        if q.len() >= max {
            return false;
        }
        q.push_back(now);
        true
    }

    /// Count one anonymous project for `ip`, if under both limits.
    pub fn allow_anon(&self, ip: &str, now: f64) -> bool {
        self.anon_window(ip, now, true)
    }

    /// Is `ip` under both limits, without counting? (review r16: asked before the body is read, so a
    /// caller over its limit costs nothing; the count is taken once the body proved good, as before.)
    pub fn anon_open(&self, ip: &str, now: f64) -> bool {
        self.anon_window(ip, now, false)
    }

    fn anon_window(&self, ip: &str, now: f64, charge: bool) -> bool {
        let mut g = self.anon.lock().unwrap();
        let (by_ip, total, swept) = &mut *g;
        let trim = |q: &mut VecDeque<f64>| {
            while q.front().is_some_and(|t| now - t >= 3600.0) {
                q.pop_front();
            }
        };
        trim(total);
        if by_ip.len() > 10_000 && now - *swept > 60.0 {
            *swept = now;
            by_ip.retain(|_, q| {
                trim(q);
                !q.is_empty()
            });
        }
        if !charge {
            return total.len() < ANON_TOTAL_HOUR && by_ip.get_mut(ip).is_none_or(|q| (trim(q), q.len() < ANON_PER_IP_HOUR).1);
        }
        let q = by_ip.entry(ip.to_string()).or_default();
        trim(q);
        if q.len() >= ANON_PER_IP_HOUR || total.len() >= ANON_TOTAL_HOUR {
            return false;
        }
        q.push_back(now);
        total.push_back(now);
        true
    }
}

impl Default for Portal {
    fn default() -> Self {
        Portal { mailer: Arc::new(LogMailer), limits: Arc::default(), anon: Arc::default(), windows: Arc::default(), streams: Arc::default(), ssh_login: None, ext: None }
    }
}

/// Sliding-window counters for sign-in emails.
#[derive(Default)]
struct Limits {
    by_address: HashMap<String, VecDeque<f64>>,
    by_ip: HashMap<String, VecDeque<f64>>,
    swept: f64,
}

impl Limits {
    /// Count one email to `address` from `ip`, if both are under their limits.
    fn allow(&mut self, address: &str, ip: &str, per_address: (usize, f64), per_ip: (usize, f64), now: f64) -> bool {
        fn trim(q: &mut VecDeque<f64>, window: f64, now: f64) {
            while q.front().is_some_and(|t| now - t >= window) {
                q.pop_front();
            }
        }
        if self.by_address.len() + self.by_ip.len() > 10_000 && now - self.swept > 60.0 {
            self.swept = now;
            self.by_address.retain(|_, q| {
                trim(q, per_address.1, now);
                !q.is_empty()
            });
            self.by_ip.retain(|_, q| {
                trim(q, per_ip.1, now);
                !q.is_empty()
            });
        }
        let a = self.by_address.entry(address.into()).or_default();
        trim(a, per_address.1, now);
        let full_a = a.len() >= per_address.0;
        let i = self.by_ip.entry(ip.into()).or_default();
        trim(i, per_ip.1, now);
        if full_a || i.len() >= per_ip.0 {
            return false;
        }
        i.push_back(now);
        self.by_address.get_mut(address).unwrap().push_back(now);
        true
    }
}

/// A portal error: `{error, code}` with a status.
#[derive(Debug)]
pub struct PortalError {
    pub status: StatusCode,
    pub code: &'static str,
    pub error: String,
}

pub(crate) fn perr(status: StatusCode, code: &'static str, error: impl Into<String>) -> PortalError {
    PortalError { status, code, error: error.into() }
}

impl From<AccountError> for PortalError {
    fn from(e: AccountError) -> Self {
        if let AccountError::Store(m) = &e {
            tracing::error!("auth store: {m}");
        }
        PortalError { status: StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), code: e.code(), error: e.to_string() }
    }
}

impl IntoResponse for PortalError {
    fn into_response(self) -> Response {
        (self.status, axum::Json(json!({ "error": self.error, "code": self.code }))).into_response()
    }
}

pub(crate) type PResult = Result<Response, PortalError>;

pub(crate) fn signed_out() -> PortalError {
    perr(StatusCode::UNAUTHORIZED, "signed_out", "sign in first")
}

pub(crate) fn bad(m: impl Into<String>) -> PortalError {
    perr(StatusCode::BAD_REQUEST, "bad_request", m)
}

// ------------------------------------------------------------ origin, cookie

/// `scheme://host[:port]` of a URL.
pub(crate) fn origin_of(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{}", rest.split('/').next().unwrap_or(rest)),
        None => url.trim_end_matches('/').to_string(),
    }
}

/// This site's origin: `--public-url`'s, else the request's.
pub fn origin(st: &AppState, h: &HeaderMap) -> String {
    origin_of(&st.base_url(h))
}

/// The WebAuthn relying-party id: the origin's host, without port.
pub fn rp_id(origin: &str) -> String {
    let host = origin.split_once("://").map_or(origin, |(_, r)| r);
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6).to_string(),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h).to_string(),
    }
}

/// The `mg_session` cookie of a request, if well-formed.
pub fn cookie(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let v = kv.trim().strip_prefix(COOKIE)?.strip_prefix('=')?;
        (v.len() == 43 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| v.to_string())
    })
}

fn secure(st: &AppState, h: &HeaderMap) -> bool {
    match st.public_url.as_deref() {
        Some(u) => u.starts_with("https://"),
        // no --public-url: the scheme the client used (X-Forwarded-Proto from a TLS proxy)
        None => crate::v1::base_url(h).starts_with("https://"),
    }
}

/// The path of a URL (`/app` of `https://modgrad.com/app/`), `/` for none (`https://app.modgrad.com`).
pub(crate) fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.find('/').map_or("", |i| rest[i..].trim_end_matches('/'));
    if path.is_empty() { "/".into() } else { path.to_string() }
}

/// The cookie is scoped to `--public-url`'s path, so a server mounted under
/// a prefix (`https://modgrad.com/app`) does not hand its session to the
/// rest of the site. It never carries `Domain`: host-only, so a sibling
/// subdomain (`modgrad.com` next to `app.modgrad.com`) neither gets nor sets it.
fn set_cookie(st: &AppState, h: &HeaderMap, value: &str, max_age: u64) -> HeaderValue {
    let path = st.public_url.as_deref().map_or_else(|| "/".to_string(), path_of);
    let s = format!("{COOKIE}={value}; HttpOnly; SameSite=Lax; Path={path}; Max-Age={max_age}{}", if secure(st, h) { "; Secure" } else { "" });
    HeaderValue::from_str(&s).expect("cookie is ascii")
}

pub(crate) fn session_cookie(st: &AppState, h: &HeaderMap, value: &str) -> HeaderValue {
    set_cookie(st, h, value, (st.auth.portal.session_days * 86400.0) as u64)
}

/// The signed-in account and its cookie.
pub(crate) fn session(st: &AppState, h: &HeaderMap) -> Option<(String, String)> {
    let c = cookie(h)?;
    st.auth.session(&c).map(|a| (a, c))
}

pub(crate) fn need_session(st: &AppState, h: &HeaderMap) -> Result<(String, String), PortalError> {
    session(st, h).ok_or_else(signed_out)
}

/// A session that proved a credential within [`crate::account::REAUTH_SECS`]:
/// (account, the session's credential key).
pub(crate) fn need_fresh(st: &AppState, h: &HeaderMap) -> Result<(String, Option<String>), PortalError> {
    let (_, c) = need_session(st, h)?;
    match st.auth.session_state(&c) {
        Some((a, cred, true)) => Ok((a, cred)),
        Some(_) => Err(AccountError::Reauth.into()),
        None => Err(signed_out()),
    }
}

/// Who is asking: session account and bearer credential (an unknown or
/// expired token counts as none, as reads always treated it).
pub fn viewer(st: &AppState, h: &HeaderMap) -> Viewer {
    Viewer { account: session(st, h).map(|(a, _)| a), cred: st.auth.cred(crate::v1::bearer(h).as_deref()).unwrap_or(Cred::None) }
}

/// May this request read `project`? Looks at the session and token only
/// when the project is private.
pub fn access(st: &AppState, h: &HeaderMap, project: &str) -> Access {
    // no project is no permission (a run path with an empty first segment
    // must not read as an open, unowned project)
    if project.is_empty() {
        return Access::Denied;
    }
    match st.auth.owned(project) {
        Some(o) if o.visibility == Visibility::Private => st.auth.readable(project, &viewer(st, h)),
        _ => Access::Open,
    }
}

/// The CSRF rule for state-changing requests (see the module docs).
pub fn csrf(st: &AppState, h: &HeaderMap) -> Result<(), PortalError> {
    let refuse = |why: &str| Err(perr(StatusCode::FORBIDDEN, "csrf", format!("cross-site request refused: {why}")));
    if let Some(s) = h.get("sec-fetch-site") {
        return match s.to_str().unwrap_or("") {
            "same-origin" | "none" => Ok(()),
            other => refuse(&format!("Sec-Fetch-Site is {other:?}")),
        };
    }
    if let Some(o) = h.get(header::ORIGIN) {
        let want = origin(st, h);
        return if o.to_str().ok() == Some(want.as_str()) { Ok(()) } else { refuse(&format!("Origin is not {want}")) };
    }
    if cookie(h).is_some() {
        return refuse("a request with the session cookie needs an Origin header");
    }
    Ok(())
}

async fn csrf_layer(AxState(st): AxState<AppState>, req: Request, next: Next) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && let Err(e) = csrf(&st, req.headers())
    {
        return e.into_response();
    }
    next.run(req).await
}

/// Is `ip` where a reverse proxy in front of this server would connect
/// from: loopback, or a private network (a container network, e.g. nginx
/// and this server on one podman network)?
/// Peers whose X-Real-IP / X-Forwarded-For are believed, besides loopback:
/// `--trust-proxy <cidr,…>` (e.g. the container network nginx sits on).
/// Unset: loopback only, so a host that merely shares a private network
/// cannot pick the address every per-client limit is keyed on.
static TRUSTED: std::sync::OnceLock<Vec<(std::net::IpAddr, u8)>> = std::sync::OnceLock::new();

/// Parse and install `--trust-proxy` (once, at startup).
pub fn set_trusted_proxies(spec: &str) -> Result<(), String> {
    let mut v = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, n) = part.split_once('/').unwrap_or((part, ""));
        let ip: std::net::IpAddr = a.parse().map_err(|_| format!("--trust-proxy: {part:?} is not an address or cidr"))?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let bits = if n.is_empty() { max } else { n.parse::<u8>().ok().filter(|b| *b <= max).ok_or_else(|| format!("--trust-proxy: bad prefix in {part:?}"))? };
        v.push((ip, bits));
    }
    TRUSTED.set(v).map_err(|_| "--trust-proxy set twice".to_string())
}

fn in_cidr(ip: std::net::IpAddr, (net, bits): (std::net::IpAddr, u8)) -> bool {
    match (ip, net) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(b)) => bits == 0 || (u32::from(a) ^ u32::from(b)) >> (32 - bits as u32) == 0,
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(b)) => bits == 0 || (u128::from(a) ^ u128::from(b)) >> (128 - bits as u32) == 0,
        _ => false,
    }
}

fn local_proxy(ip: std::net::IpAddr) -> bool {
    let ip = match ip {
        std::net::IpAddr::V6(v) => v.to_ipv4_mapped().map_or(ip, std::net::IpAddr::V4),
        v => v,
    };
    ip.is_loopback() || TRUSTED.get().is_some_and(|t| t.iter().any(|c| in_cidr(ip, *c)))
}

/// The client address for rate limits: the peer, unless it is a local
/// reverse proxy (see [`local_proxy`]), in which case the address it forwarded.
/// The key per-client limits use: an IPv4 address, or an IPv6 address's /64
/// (one host is usually given a whole /64, so per-address keys would be free
/// to multiply; review r3b).
pub(crate) fn client_ip(peer: Option<SocketAddr>, h: &HeaderMap) -> String {
    let ip = client_addr(peer, h);
    ip.parse().map(ip_key).unwrap_or(ip)
}

/// The rate-limit key of an address: IPv6 by /64 (one host gets a /64).
pub(crate) fn ip_key(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V6(v) if v.to_ipv4_mapped().is_none() => {
            let s = v.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        std::net::IpAddr::V6(v) => v.to_ipv4_mapped().unwrap().to_string(),
        v4 => v4.to_string(),
    }
}

/// The wider network of a client: IPv6 /48 (a site), IPv4 /24.
pub(crate) fn client_net(peer: Option<SocketAddr>, h: &HeaderMap) -> String {
    match client_addr(peer, h).parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v)) if v.to_ipv4_mapped().is_none() => {
            let s = v.segments();
            format!("{:x}:{:x}:{:x}::/48", s[0], s[1], s[2])
        }
        Ok(ip) => {
            let o = match ip {
                std::net::IpAddr::V4(v) => v.octets(),
                std::net::IpAddr::V6(v) => v.to_ipv4_mapped().unwrap().octets(),
            };
            format!("{}.{}.{}.0/24", o[0], o[1], o[2])
        }
        Err(_) => "unknown".into(),
    }
}

fn client_addr(peer: Option<SocketAddr>, h: &HeaderMap) -> String {
    let forwarded = || {
        h.get("x-real-ip").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).or_else(|| h.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next()).map(|s| s.trim().to_string()))
    };
    match peer {
        Some(p) if !local_proxy(p.ip()) => p.ip().to_string(),
        Some(p) => forwarded().unwrap_or_else(|| p.ip().to_string()),
        None => forwarded().unwrap_or_else(|| "unknown".into()),
    }
}

// ------------------------------------------------------------ bodies

/// The largest body an account or sign-in route reads (a passkey attestation is a few KiB).
pub const MAX_PORTAL_BODY: usize = 64 << 10;

/// A portal body, parsed under [`crate::bounded::Limits::PORTAL`] (review r16: `parse_body` built a
/// `Value` of any size, before the rate limit, on the tokenless sign-in routes). The routes that
/// need a session check it before they call this; the rest are bounded by the limits alone.
pub(crate) fn body(b: &Bytes) -> Result<Value, PortalError> {
    if b.len() > MAX_PORTAL_BODY {
        return Err(perr(StatusCode::PAYLOAD_TOO_LARGE, "too_large", format!("the body is at most {} KiB", MAX_PORTAL_BODY >> 10)));
    }
    let v = crate::v1::parse_body_with(b, &crate::bounded::Limits::PORTAL).map_err(|_| bad("the body must be a JSON object"))?;
    if v.is_null() { Ok(json!({})) } else if v.is_object() { Ok(v) } else { Err(bad("the body must be a JSON object")) }
}

fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str, PortalError> {
    v.get(k).and_then(Value::as_str).ok_or_else(|| bad(format!("{k} (a string) is required")))
}

fn unhex(s: &str, what: &str) -> Result<Vec<u8>, PortalError> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad(format!("{what} must be hex")));
    }
    Ok((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unb64(s: &str, what: &str) -> Result<Vec<u8>, PortalError> {
    B64.decode(s.trim_end_matches('=')).or_else(|_| base64::engine::general_purpose::STANDARD.decode(s)).map_err(|_| bad(format!("{what} must be base64url")))
}

pub(crate) fn ua(h: &HeaderMap) -> String {
    h.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

pub(crate) fn json_status(status: StatusCode, v: Value) -> Response {
    (status, axum::Json(v)).into_response()
}

/// What presenting a credential did: the account, whether the credential joined a signed-in
/// account or made a new one, and the session cookie to set: a new session when there was none, or
/// the rotated one when a credential was proven again in its own session (review r21, R21-01).
pub(crate) struct Finished {
    pub account: String,
    pub created_at: Option<f64>,
    pub linked: bool,
    pub created: bool,
    pub cookie: Option<HeaderValue>,
    /// Clears this browser's pending external identity: the sign-in was not its continuation
    /// ([`crate::extroutes::drop_pending`], review r23, R23-01).
    pub clear_pending: Option<HeaderValue>,
}

/// After a proven credential: link or sign in, and start a session when there was none.
/// `may_create` false = never make an account here (an external identity only creates on its own
/// explicit choice, design §4.4). `continues` false = this sign-in is not the continuation of the
/// external login waiting in this browser, which then ends (review r23, R23-01).
pub(crate) fn finish_core(st: &AppState, h: &HeaderMap, peer: Option<ConnectInfo<SocketAddr>>, current: Option<(String, String)>, kind: CredKind, allow_create: bool, continues: bool) -> Result<Finished, PortalError> {
    let (ip, net) = (client_ip(peer.map(|c| c.0), h), client_net(peer.map(|c| c.0), h));
    let now = modgrad_obs::now_unix();
    // new accounts (each gets a free tier) are metered per address and per network; no global
    // window, which one client could fill to close sign-up for everyone (reviews r6, r7)
    let may_create = || allow_create && st.portal.allow("account", &ip, ACCOUNTS_PER_IP, now) && st.portal.allow("account-net", &net, ACCOUNTS_PER_NET, now);
    // adding a sign-in method takes a recent sign-in, not just a (possibly stolen) cookie (review r7)
    let fresh = current.as_ref().is_some_and(|(_, c)| st.auth.session_state(c).is_some_and(|s| s.2));
    let SignIn { account, linked, created } = st.auth.sign_in_gated(current.as_ref().map(|(a, _)| a.as_str()), kind.clone(), &may_create, || fresh)?;
    let acct = st.auth.account(&account);
    // an account the SSH door made pays for its first web session like a new one (review r7)
    if current.is_none() && acct.as_ref().is_some_and(|a| a.auto) && !may_create() {
        return Err(AccountError::RateLimited("too many new accounts; try again later".into()).into());
    }
    if linked && let Some(a) = &acct {
        cred_notice(st, h, a, &kind, true);
    }
    let cookie = match &current {
        None => {
            let c = st.auth.new_session_with(&account, &ua(h), Some(&kind))?;
            Some(session_cookie(st, h, &c))
        }
        // a credential of this account proven again in its session: a new cookie, fresh for a
        // while, and the old one ends, so a stolen copy of it never becomes fresh, whatever route
        // or link made its owner prove a credential (review r21, R21-01)
        Some((cur, c)) if !linked && *cur == account => match st.auth.rotate_session(c, &ua(h), &kind)? {
            Some(n) => Some(session_cookie(st, h, &n)),
            None => return Err(signed_out()),
        },
        Some(_) => None,
    };
    let clear_pending = if continues { None } else { crate::extroutes::drop_pending(st, h) };
    Ok(Finished { created_at: acct.as_ref().map(|a| a.created), account, linked, created, cookie, clear_pending })
}

/// [`finish_core`] as the JSON answer of the sign-in routes:
/// `{account: {id, created}, linked, created}`. A sign-in sent from the tab holding the external
/// login waiting in this browser (its nonce in the header) is that login's continuation; any other
/// ends it (review r23, R23-01).
fn finish(st: &AppState, h: &HeaderMap, peer: Option<ConnectInfo<SocketAddr>>, current: Option<(String, String)>, kind: CredKind) -> PResult {
    let continues = crate::extroutes::from_pending_tab(st, h);
    let f = finish_core(st, h, peer, current, kind, true, continues)?;
    if continues {
        // the person is at that tab: its act window starts again (review r26)
        crate::extroutes::continued(st, h);
    }
    let mut r = json_status(StatusCode::OK, json!({ "account": { "id": f.account, "created": f.created_at }, "linked": f.linked, "created": f.created }));
    if let Some(c) = f.cookie {
        r.headers_mut().insert(header::SET_COOKIE, c);
    }
    if let Some(c) = f.clear_pending {
        r.headers_mut().append(header::SET_COOKIE, c);
    }
    Ok(r)
}

/// Tell an account's email addresses that a sign-in method was added or
/// removed, so a session in the wrong hands cannot quietly change them. A
/// removed address is told too (removing the email first must not silence
/// the rest: review r7). No user-chosen label goes in the mail.
pub(crate) fn cred_notice(st: &AppState, h: &HeaderMap, a: &crate::auth::Account, changed: &CredKind, added: bool) {
    // the in-app list first: an account without an email address still sees the change (design §1.5)
    let word = if added { "added to" } else { "removed from" };
    let label = match changed {
        CredKind::External { issuer, .. } => format!("a {} login", issuer.title()),
        CredKind::Email { address } => format!("the email address {address}"),
        other => format!("a {} sign-in", other.kind()),
    };
    if let Err(e) = st.auth.add_notice(&a.id, format!("A sign-in method was {word} this account: {label}.")) {
        tracing::warn!("notice for {}: {e}", a.id);
    }
    let mut to: Vec<String> = a.creds.iter().filter_map(|c| match &c.kind {
        CredKind::Email { address } if c.kind.key() != changed.key() => Some(address.clone()),
        _ => None,
    }).collect();
    if let (false, CredKind::Email { address }) = (added, changed) {
        to.push(address.clone());
    }
    if to.is_empty() {
        return;
    }
    let what = match changed {
        CredKind::Email { address } => format!("the email address {address}"),
        CredKind::External { issuer, .. } => format!("a {} login", issuer.title()),
        other => format!("a {} key", other.kind()),
    };
    let (subject, verb) = if added { ("A sign-in method was added to your modgrad account", "added to") } else { ("A sign-in method was removed from your modgrad account", "removed from") };
    let settings = format!("{}/account", st.base_url(h));
    let mailer = st.portal.mailer.clone();
    tokio::task::spawn_blocking(move || {
        for t in to {
            let m = crate::mail::Mail {
                to: t,
                subject: subject.into(),
                body: format!("A way to sign in was {verb} your modgrad account: {what}.\n\nIf this was you, there is nothing to do. If not, sign in at {settings}, check your sign-in methods and tokens, and sign out other sessions.\n"),
            };
            if let Err(e) = mailer.send(&m) {
                tracing::warn!("credential notice to {} failed: {e}", m.to);
            }
        }
    });
}

// ------------------------------------------------------------ auth routes

fn me_summary(st: &AppState, account: &str) -> Value {
    let Some(a) = st.auth.account(account) else { return Value::Null };
    let label = a.creds.iter().find(|c| c.kind.kind() == "email").or(a.creds.first()).map(|c| c.kind.label());
    json!({ "id": a.id, "created": a.created, "label": label })
}

async fn methods(AxState(st): AxState<AppState>, h: HeaderMap) -> Response {
    let me = session(&st, &h);
    // the providers the broker can serve; not shown when it is absent or has no secret for one
    let external: Vec<Value> = match &st.portal.ext {
        Some(e) => e.providers().await.into_iter().map(|i| json!({ "id": i.slug(), "title": i.title() })).collect(),
        None => vec![],
    };
    // no Set-Cookie here: a response only sets the cookie the server just issued, or (`me`, once a
    // day) the family's live cookie again. One that slid the request's own cookie could arrive
    // after a rotation in another tab and put the dead cookie back over the new one (review r22,
    // R22-03); the web app's recheck after a 401 asks this route, which never sets one.
    axum::Json(json!({
        "email": st.portal.mailer.delivers(),
        "zafu": true,
        "passkey": true,
        "ssh": st.portal.ssh_login.as_ref().map(|c| json!({ "command": c })),
        "external": external,
        "account": me.as_ref().map(|(a, _)| me_summary(&st, a)),
    }))
    .into_response()
}

/// `POST /api/v1/auth/logout`: the session ends with its family, also when the cookie sent was
/// rotated a moment ago (review r22, R22-03).
async fn logout(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    if let Some(c) = cookie(&h) {
        st.auth.end_session(&c)?;
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(header::SET_COOKIE, set_cookie(&st, &h, "", 0));
    // an external sign-in in flight or waiting for its choice ends with the session (review r21, R21-02)
    for c in crate::extroutes::end_with_session(&st, &h) {
        r.headers_mut().append(header::SET_COOKIE, c);
    }
    Ok(r)
}

/// `GET /api/v1/auth/whoami`: the account behind a request, for services
/// next to this one (the metered LLM proxy) that bill modgrad accounts.
/// A bearer token, when sent, decides: a project token stands for its
/// project's owner (`{account, via: "token", project}`); an unknown or
/// expired token, a run token, or a token of an unowned (anonymous)
/// project is 401. Without one, the session cookie (`{account, via:
/// "session"}`). Nothing is 401 `signed_out`. Reads only; no cookie is set.
async fn whoami(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    let no_store = |v: Value| {
        let mut r = axum::Json(v).into_response();
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        r
    };
    let Some(token) = crate::v1::bearer(&h) else {
        let (account, _) = need_session(&st, &h)?;
        return Ok(no_store(json!({ "account": account, "via": "session" })));
    };
    let refuse = |code: &'static str, m: &str| perr(StatusCode::UNAUTHORIZED, code, m);
    match st.auth.cred(Some(&token)) {
        // only a token minted to spend stands for the account: CI, SSH-door and once-anonymous
        // tokens write data, they do not open the owner's wallet (review r6)
        Ok(Cred::Project(_)) if !st.auth.token_spends(&token) => Err(refuse("no_spend", "this project token may not spend; mint one with \"may spend credits\" on the account page")),
        Ok(Cred::Project(p)) => match st.auth.owned(&p) {
            Some(o) if st.auth.account(&o.owner).is_some() => Ok(no_store(json!({ "account": o.owner, "via": "token", "project": p }))),
            _ => Err(refuse("unowned", "this token's project has no account; sign in and claim it (POST /api/v1/me/claim)")),
        },
        Ok(Cred::Run(_)) => Err(refuse("run_token", "a run token only writes its run; send a project token (obsp_…)")),
        Ok(Cred::None) | Err(_) => Err(refuse("bad_token", "unknown or expired token")),
    }
}

/// `POST /api/v1/auth/email {email}`: 202 whether or not a mail went out
/// (never says whether an account exists; rate limits are silent too).
async fn email(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap, b: Bytes) -> PResult {
    // with `--mail log` nothing could be delivered: say so, and do not mint a link (review r17, R17-09)
    if !st.portal.mailer.delivers() {
        return Err(perr(StatusCode::NOT_IMPLEMENTED, "email_disabled", "email sign-in is not enabled on this server; sign in with a passkey, zafu or an SSH key"));
    }
    let v = body(&b)?;
    let address = normalize_email(field(&v, "email")?).ok_or_else(|| perr(StatusCode::BAD_REQUEST, "bad_email", "that does not look like an email address"))?;
    let ip = client_ip(peer.map(|c| c.0), &h);
    let p = st.auth.portal;
    let allowed = st.portal.limits.lock().unwrap().allow(&address, &ip, p.email_per_address, p.email_per_ip, modgrad_obs::now_unix());
    if allowed {
        // a link asked for while signed in may later link the address to this account; one asked
        // for signed out only ever signs in (see email_consume)
        let token = st.auth.email_token(&address, session(&st, &h).map(|(a, _)| a).as_deref())?;
        let mail = sign_in_mail(&address, &format!("{}/login#email={token}", st.base_url(&h)), (p.email_ttl / 60.0).round() as u64);
        let mailer = st.portal.mailer.clone();
        // off the request: delivery time says nothing, and a slow relay holds nothing up
        tokio::task::spawn_blocking(move || {
            if let Err(e) = mailer.send(&mail) {
                tracing::warn!("sign-in mail to {} failed: {e}", mail.to);
            }
        });
    } else {
        tracing::debug!("sign-in mail to {address} from {ip}: rate limited");
    }
    Ok(json_status(StatusCode::ACCEPTED, json!({ "status": "if that address can receive mail, a sign-in link is on its way" })))
}

/// A sign-in link that is unknown, used or expired: one answer for all.
fn gone(e: AccountError) -> PortalError {
    match e {
        AccountError::BadToken => perr(StatusCode::GONE, "token_expired", "this sign-in link was used or has expired; ask for a new one"),
        e => e.into(),
    }
}

async fn email_consume(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap, b: Bytes) -> PResult {
    let v = body(&b)?;
    let token = field(&v, "token")?;
    let current = session(&st, &h);
    // linking needs the same account that asked for the link: someone else's link opened in a
    // signed-in browser must not add their address to this account (account takeover); it is
    // refused without being used up, so its owner can still sign out and use it
    if let Some((cur, _)) = &current
        && st.auth.email_token_requester(token).map_err(gone)?.as_deref() != Some(cur.as_str())
    {
        return Err(perr(StatusCode::CONFLICT, "link_other_session", "this sign-in link was not requested from this signed-in session, so it cannot add its address to this account; sign out first to use it to sign in"));
    }
    let address = st.auth.consume_email(token).map_err(gone)?;
    finish(&st, &h, peer, current, CredKind::Email { address })
}

async fn ssh_consume(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap, b: Bytes) -> PResult {
    let v = body(&b)?;
    let token = field(&v, "token")?;
    let current = session(&st, &h);
    // an `ssh login` link has no web session to bind to: opened while signed in it may only prove
    // a key this account already added on its account page (unconfirmed), never bring in a key of
    // its own, so a link someone else sent cannot attach their key here; not used up when refused
    if let Some((cur, _)) = &current {
        let fp = st.auth.ssh_token_fingerprint(token).map_err(gone)?;
        if !st.auth.has_unconfirmed_ssh(cur, &fp) {
            return Err(perr(StatusCode::CONFLICT, "paste_key_first", format!("to add the SSH key {fp} to this account, paste its public key on the account page first, then run `ssh … login` from it again; to sign in to the key's own account instead, sign out first")));
        }
    }
    let (fingerprint, line) = st.auth.consume_ssh_login(token).map_err(gone)?;
    finish(&st, &h, peer, current, CredKind::Ssh { fingerprint, public_key: Some(line), label: None, verified: true })
}

/// The bytes a zafu wallet signs.
pub fn zafu_challenge(origin: &str, nonce: &str, expires: u64) -> String {
    format!("modgrad-login-v1\n{origin}\n{nonce}\n{expires}")
}

/// Every route that puts a challenge in the table (passkey and zafu options, an external sign-in's
/// start) passes this: per address, then per network.
pub(crate) fn challenge_limit(st: &AppState, peer: Option<ConnectInfo<SocketAddr>>, h: &HeaderMap) -> Result<(), PortalError> {
    let now = modgrad_obs::now_unix();
    if st.portal.allow("challenge", &client_ip(peer.map(|c| c.0), h), CHALLENGES_PER_IP, now) && st.portal.allow("challenge-net", &client_net(peer.map(|c| c.0), h), CHALLENGES_PER_NET, now) {
        Ok(())
    } else {
        Err(perr(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many sign-in attempts from this address; wait a few minutes"))
    }
}

async fn zafu_challenge_route(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    challenge_limit(&st, peer, &h)?;
    let origin = origin(&st, &h);
    let nonce = B64.encode(crate::auth::Auth::challenge_bytes(32)?);
    let expires = (modgrad_obs::now_unix() + st.auth.portal.challenge_ttl).floor() as u64;
    let text = zafu_challenge(&origin, &nonce, expires);
    st.auth.put_challenge(text.as_bytes(), Challenge::Zafu { account: session(&st, &h).map(|(a, _)| a) })?;
    Ok(axum::Json(json!({ "challenge_hex": hex(text.as_bytes()), "statement": format!("Sign in to modgrad at {origin}"), "expires": expires })).into_response())
}

async fn zafu_verify(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap, b: Bytes) -> PResult {
    let v = body(&b)?;
    let msg = unhex(field(&v, "challenge_hex")?, "challenge_hex")?;
    let sig = unhex(field(&v, "signature")?, "signature")?;
    let pk = unhex(field(&v, "public_key")?, "public_key")?;
    if sig.len() != 64 || pk.len() != 32 {
        return Err(bad("signature is 64 bytes and public_key 32 bytes, hex"));
    }
    let invalid = |why: &str| perr(StatusCode::UNAUTHORIZED, "bad_token", format!("challenge refused: {why}"));
    let current = session(&st, &h);
    match st.auth.take_challenge(&msg) {
        Some(Challenge::Zafu { account }) if account == current.as_ref().map(|(a, _)| a.clone()) => {}
        Some(Challenge::Zafu { .. }) => return Err(perr(StatusCode::CONFLICT, "link_other_session", "this challenge was issued to another session; ask for a new one")),
        _ => return Err(invalid("unknown, used or expired; ask for a new one")),
    }
    let text = std::str::from_utf8(&msg).map_err(|_| invalid("not text"))?;
    let parts: Vec<&str> = text.split('\n').collect();
    let [tag, o, _nonce, expires] = parts[..] else { return Err(invalid("malformed")) };
    if tag != "modgrad-login-v1" || o != origin(&st, &h) {
        return Err(invalid("issued for another site"));
    }
    if expires.parse::<f64>().map_or(true, |e| e < modgrad_obs::now_unix()) {
        return Err(invalid("expired"));
    }
    if !crate::webauthn::ed25519_key_ok(&pk) {
        return Err(perr(StatusCode::BAD_REQUEST, "bad_key", "that is not a usable Ed25519 public key"));
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pk).verify(&msg, &sig).map_err(|_| perr(StatusCode::UNAUTHORIZED, "bad_signature", "the signature does not verify for this key and challenge"))?;
    finish(&st, &h, peer, session(&st, &h), CredKind::Zafu { public_key: hex(&pk) })
}

// ------------------------------------------------------------ passkeys

fn webauthn_err(e: crate::webauthn::WebauthnError) -> PortalError {
    match e {
        crate::webauthn::WebauthnError::Unsupported => perr(StatusCode::NOT_IMPLEMENTED, "passkey_unsupported", "passkeys are not available on this server yet"),
        crate::webauthn::WebauthnError::Invalid(m) => perr(StatusCode::BAD_REQUEST, "bad_passkey", m),
    }
}

/// The challenge inside a clientDataJSON (verified again by the verifier).
fn client_challenge(cdj: &[u8]) -> Result<Vec<u8>, PortalError> {
    let v: Value = serde_json::from_slice(cdj).map_err(|_| perr(StatusCode::BAD_REQUEST, "bad_passkey", "clientDataJSON is not JSON"))?;
    unb64(v["challenge"].as_str().ok_or_else(|| perr(StatusCode::BAD_REQUEST, "bad_passkey", "clientDataJSON has no challenge"))?, "challenge")
}

fn resp_field(v: &Value, k: &str) -> Result<Vec<u8>, PortalError> {
    unb64(v["response"][k].as_str().ok_or_else(|| bad(format!("response.{k} is required")))?, k)
}

async fn passkey_register_options(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    challenge_limit(&st, peer, &h)?;
    let me = session(&st, &h).map(|(a, _)| a);
    let challenge = crate::auth::Auth::challenge_bytes(32)?;
    let user = match &me {
        Some(a) => a.clone(),
        None => crate::auth::new_account_id().map_err(|e| AccountError::Store(e.to_string()))?,
    };
    let origin = origin(&st, &h);
    let (name, exclude) = match me.as_deref().and_then(|a| st.auth.account(a)) {
        Some(a) => (
            me_summary(&st, &a.id)["label"].as_str().unwrap_or(&a.id).to_string(),
            a.creds.iter().filter_map(|c| match &c.kind { CredKind::Passkey { cred_id, .. } => Some(json!({ "type": "public-key", "id": cred_id })), _ => None }).collect::<Vec<_>>(),
        ),
        None => ("modgrad account".to_string(), vec![]),
    };
    st.auth.put_challenge(&challenge, Challenge::PasskeyRegister { account: me, user: user.clone() })?;
    Ok(axum::Json(json!({
        "rp": { "id": rp_id(&origin), "name": "modgrad" },
        "user": { "id": B64.encode(user.as_bytes()), "name": name, "displayName": name },
        "challenge": B64.encode(&challenge),
        "pubKeyCredParams": [{ "type": "public-key", "alg": -8 }, { "type": "public-key", "alg": -7 }, { "type": "public-key", "alg": -257 }],
        "timeout": (st.auth.portal.challenge_ttl * 1000.0) as u64,
        "excludeCredentials": exclude,
        "authenticatorSelection": { "residentKey": "required", "requireResidentKey": true, "userVerification": "preferred" },
        "attestation": "none",
    }))
    .into_response())
}

async fn passkey_register_verify(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap, b: Bytes) -> PResult {
    let v = body(&b)?;
    let cdj = resp_field(&v, "clientDataJSON")?;
    let att = resp_field(&v, "attestationObject")?;
    let challenge = client_challenge(&cdj)?;
    let me = session(&st, &h);
    match st.auth.take_challenge(&challenge) {
        // only the session that started the registration completes it (signed out with signed out)
        Some(Challenge::PasskeyRegister { account, .. }) if account == me.as_ref().map(|(a, _)| a.clone()) => {}
        Some(Challenge::PasskeyRegister { .. }) => return Err(perr(StatusCode::FORBIDDEN, "forbidden", "this registration was started by another session")),
        _ => return Err(perr(StatusCode::UNAUTHORIZED, "bad_token", "unknown, used or expired passkey challenge")),
    }
    let origin = origin(&st, &h);
    let key = crate::webauthn::verify_registration(&cdj, &att, &challenge, &rp_id(&origin), &origin).map_err(webauthn_err)?;
    let label = v.get("label").and_then(Value::as_str).map(|l| l.chars().filter(|c| !c.is_control()).take(100).collect());
    let kind = CredKind::Passkey { cred_id: B64.encode(&key.cred_id), public_key: B64.encode(&key.public_key_cose), alg: key.alg, sign_count: key.sign_count, label };
    // a registration makes a new credential; one whose id is already registered (to anyone) is
    // refused, never treated as a sign-in to its holder (review r5: credential ids are not
    // secret, and the stored key was never compared, so this signed a stranger in to the owner)
    if st.auth.cred_registered(&kind) {
        return Err(perr(StatusCode::CONFLICT, "cred_taken", "this passkey is already registered; sign in with it instead"));
    }
    finish(&st, &h, peer, me, kind)
}

async fn passkey_login_options(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap) -> PResult {
    challenge_limit(&st, peer, &h)?;
    let challenge = crate::auth::Auth::challenge_bytes(32)?;
    st.auth.put_challenge(&challenge, Challenge::PasskeyLogin)?;
    Ok(axum::Json(json!({
        "challenge": B64.encode(&challenge),
        "rpId": rp_id(&origin(&st, &h)),
        "timeout": (st.auth.portal.challenge_ttl * 1000.0) as u64,
        "userVerification": "preferred",
        "allowCredentials": [],
    }))
    .into_response())
}

async fn passkey_login_verify(AxState(st): AxState<AppState>, peer: Option<ConnectInfo<SocketAddr>>, h: HeaderMap, b: Bytes) -> PResult {
    let v = body(&b)?;
    let cdj = resp_field(&v, "clientDataJSON")?;
    let ad = resp_field(&v, "authenticatorData")?;
    let sig = resp_field(&v, "signature")?;
    let raw = unb64(v.get("rawId").or(v.get("id")).and_then(Value::as_str).ok_or_else(|| bad("rawId is required"))?, "rawId")?;
    let challenge = client_challenge(&cdj)?;
    if st.auth.take_challenge(&challenge) != Some(Challenge::PasskeyLogin) {
        return Err(perr(StatusCode::UNAUTHORIZED, "bad_token", "unknown, used or expired passkey challenge"));
    }
    let cred_id = B64.encode(&raw);
    let (_, cose, alg, count) = st.auth.passkey(&cred_id).ok_or_else(|| perr(StatusCode::UNAUTHORIZED, "unknown_passkey", "this passkey is not registered here"))?;
    let origin = origin(&st, &h);
    let n = crate::webauthn::verify_assertion(&unb64(&cose, "key")?, alg, count, &cdj, &ad, &sig, &challenge, &rp_id(&origin), &origin).map_err(webauthn_err)?;
    finish(&st, &h, peer, session(&st, &h), CredKind::Passkey { cred_id, public_key: cose, alg, sign_count: n, label: None })
}

// ------------------------------------------------------------ me

/// Runs and the newest write of a project, from the current snapshot.
fn project_stats(st: &AppState, project: &str) -> (usize, Option<f64>) {
    let snap = st.read.snapshot();
    let prefix = format!("{project}/");
    let mut n = 0;
    let mut last: Option<f64> = None;
    for (_, c) in snap.runs.iter().filter(|(k, _)| k.starts_with(&prefix)) {
        n += 1;
        let t = ["metrics.jsonl", "config.json"].iter().filter_map(|f| std::fs::metadata(c.dir.join(f)).and_then(|m| m.modified()).ok()).map(crate::live::unix_of).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))));
        last = match (last, t) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    (n, last)
}

async fn me(AxState(st): AxState<AppState>, h: HeaderMap) -> PResult {
    let (account, c) = need_session(&st, &h)?;
    let a = st.auth.account(&account).ok_or_else(signed_out)?;
    let creds: Vec<Value> = a
        .creds
        .iter()
        .map(|c| {
            let mut v = json!({ "kind": c.kind.kind(), "id": c.kind.id(), "label": c.kind.label(), "added": c.added, "last_used": c.last_used });
            if let CredKind::Ssh { fingerprint, verified, .. } = &c.kind {
                v["fingerprint"] = json!(fingerprint);
                v["verified"] = json!(verified);
            }
            if let CredKind::External { issuer, .. } = &c.kind {
                v["issuer"] = json!(issuer.as_str());
            }
            v
        })
        .collect();
    let projects: Vec<Value> = st
        .auth
        .projects_of(&account)
        .into_iter()
        .map(|(name, o)| {
            let (runs, last) = project_stats(&st, &name);
            json!({ "name": name, "visibility": o.visibility.as_str(), "description": o.description, "runs": runs, "last_unix": last, "anon": name.starts_with(crate::auth::ANON_PREFIX), "expires": Value::Null, "created": o.created, "bytes": st.auth.quota.project_bytes(&name) })
        })
        .collect();
    let small = st.auth.quota.small_account(&a);
    let (used, limit) = st.auth.quota.usage(&st.auth, &crate::quota::Payer::Account { id: account.clone(), small });
    // an account without an email address is held to the anonymous allowance: say so, and how
    // to get the free tier
    let note = small.then_some("the small allowance until an email address is added to this account (then the free tier applies)");
    // the browser's copy of the cookie lasts `session_days` from when it was last sent: this read
    // sends the family's live cookie again at most once per `cookie_refresh`, never a retired one,
    // and never past the family's absolute end (review r23, R23-03; see `Auth::refresh_cookie`)
    let refresh = st.auth.refresh_cookie(&c);
    let mut r = axum::Json(json!({
        "account": { "id": a.id, "created": a.created, "handle": a.handle },
        "creds": creds,
        "notices": a.notices.iter().rev().map(|n| json!({ "at": n.at, "text": n.text })).collect::<Vec<_>>(),
        "projects": projects,
        "sessions": st.auth.sessions_json(&account, Some(&c)),
        // seconds this session may still add or remove a way in, mint a spending token or delete
        // the account without signing in again (0: confirm it's you first)
        "fresh_for": st.auth.fresh_for(&c).round() as u64,
        "tokens": st.auth.tokens_json(&account),
        // storage against the account's limit ([`crate::quota`]); limit null = unlimited
        "usage": { "bytes": used, "limit_bytes": limit, "note": note },
    }))
    .into_response();
    if let Some(age) = refresh {
        r.headers_mut().insert(header::SET_COOKIE, set_cookie(&st, &h, &c, age));
    }
    Ok(r)
}

/// `DELETE /api/v1/me {confirm: <account id>}`: the account, its sessions
/// and tokens, and its projects' data.
async fn delete_me(AxState(st): AxState<AppState>, h: HeaderMap, b: Bytes) -> PResult {
    let (account, _) = need_fresh(&st, &h)?;
    let v = body(&b)?;
    if v.get("confirm").and_then(Value::as_str) != Some(account.as_str()) {
        return Err(perr(StatusCode::BAD_REQUEST, "bad_confirm", "send {\"confirm\": \"<your account id>\"} to delete the account"));
    }
    // the data first, while the projects are still owned (so still private): if a delete fails
    // the account stays and the caller hears it, instead of the data outliving its owner and
    // reading as open (review r4b); runs, files, boards and W&B sweeps all go
    let root = st.read.snapshot().root.clone();
    // writers first: a job still logging with a project token must not recreate a run after its
    // data is deleted (review r5: one survived, readable by anyone once the project was unowned)
    for (p, _) in st.auth.projects_of(&account) {
        st.auth.revoke_project_writers(&p)?;
    }
    for (p, _) in st.auth.projects_of(&account) {
        use tower::ServiceExt;
        if let Err(e) = st.ingest.clone().oneshot(crate::ingest::IngestRequest::DeleteProject { project: p.clone() }).await {
            tracing::error!("deleting project {p}: {e}");
            return Err(perr(StatusCode::INTERNAL_SERVER_ERROR, "store", format!("could not delete project {p}; the account was kept, try again")));
        }
        for dir in [st.boards.as_ref().map(|d| d.join(&p)), Some(root.join(".wandb-sweeps").join(&p))].into_iter().flatten() {
            if let Err(e) = std::fs::remove_dir_all(&dir)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::error!("deleting {}: {e}", dir.display());
                return Err(perr(StatusCode::INTERNAL_SERVER_ERROR, "store", format!("could not delete the files of {p}; the account was kept, try again")));
            }
        }
    }
    st.auth.delete_account(&account)?;
    st.explore.clear();
    st.trials.clear();
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(header::SET_COOKIE, set_cookie(&st, &h, "", 0));
    Ok(r)
}

fn visibility(v: &Value, default: Visibility) -> Result<Visibility, PortalError> {
    match v.get("visibility") {
        None | Some(Value::Null) => Ok(default),
        Some(x) => x.as_str().and_then(Visibility::parse).ok_or_else(|| bad("visibility is \"private\" or \"public\"")),
    }
}

async fn create_project(AxState(st): AxState<AppState>, h: HeaderMap, b: Bytes) -> PResult {
    let (account, _) = need_session(&st, &h)?;
    // no new projects on a nearly full disk (review r17, R17-03)
    st.auth.quota.disk.check().map_err(|e| perr(StatusCode::INSUFFICIENT_STORAGE, "insufficient_storage", e.to_string()))?;
    let v = body(&b)?;
    let name = field(&v, "name")?;
    let vis = visibility(&v, Visibility::Private)?;
    let prefix = format!("{name}/");
    let in_use = st.read.snapshot().runs.keys().any(|r| r.starts_with(&prefix)) || st.boards.as_ref().is_some_and(|d| d.join(name).exists());
    st.auth.create_project(&account, name, vis, in_use)?;
    Ok(json_status(StatusCode::CREATED, json!({ "name": name, "visibility": vis.as_str() })))
}

/// `POST /api/v1/auth/link/peek {kind: "email"|"ssh", token}`: what a sign-in
/// link signs in as (the address, or the key's fingerprint), without using it
/// up, so the landing page can ask "sign in as …?" before it does: a link
/// someone else sent would otherwise sign this browser in to their account
/// unnoticed (login CSRF). Only the token's holder learns anything.
async fn link_peek(AxState(st): AxState<AppState>, b: Bytes) -> PResult {
    let v = body(&b)?;
    let token = field(&v, "token")?;
    let out = match v.get("kind").and_then(Value::as_str) {
        Some("email") => json!({ "kind": "email", "address": st.auth.email_token_address(token).map_err(gone)? }),
        Some("ssh") => json!({ "kind": "ssh", "fingerprint": st.auth.ssh_token_fingerprint(token).map_err(gone)? }),
        _ => return Err(bad("kind is \"email\" or \"ssh\"")),
    };
    Ok(axum::Json(out).into_response())
}

/// `PATCH /api/v1/me {handle: "<handle>" | null}`: the public profile handle.
async fn patch_me(AxState(st): AxState<AppState>, h: HeaderMap, b: Bytes) -> PResult {
    let (account, _) = need_fresh(&st, &h)?;
    let v = body(&b)?;
    let Some(x) = v.get("handle") else { return Err(bad("handle is required (a string, or null to remove the profile)")) };
    let handle = match x {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => return Err(bad("handle is a string or null")),
    };
    // a malformed handle is refused before it counts against the day's changes
    if let Some(x) = handle {
        crate::account::valid_handle(x)?;
    }
    if !st.portal.allow("handle", &account, HANDLE_CHANGES, modgrad_obs::now_unix()) {
        return Err(perr(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "the handle can change a few times a day; try again tomorrow"));
    }
    let set = st.auth.set_handle(&account, handle)?;
    // a record's author is its owner's handle
    st.trials.clear();
    Ok(axum::Json(json!({ "handle": set })).into_response())
}

/// `GET /api/v1/u/<handle>`: an account's public profile: its handle and
/// its public projects (name, runs, last write). Nothing private, no
/// credential or account id; an unknown handle and one with no public
/// projects look the same apart from the list.
async fn profile(AxState(st): AxState<AppState>, Path(handle): Path<String>) -> PResult {
    let a = st.auth.by_handle(&handle).ok_or_else(|| perr(StatusCode::NOT_FOUND, "not_found", "no profile with that handle"))?;
    let projects: Vec<Value> = st
        .auth
        .projects_of(&a.id)
        .into_iter()
        .filter(|(_, o)| o.visibility == Visibility::Public)
        .map(|(name, o)| {
            let (runs, last) = project_stats(&st, &name);
            json!({ "name": name, "description": o.description, "runs": runs, "last_unix": last, "created": o.created })
        })
        .collect();
    Ok(axum::Json(json!({ "handle": a.handle, "since": a.created, "projects": projects })).into_response())
}

async fn patch_project(AxState(st): AxState<AppState>, Path(name): Path<String>, h: HeaderMap, b: Bytes) -> PResult {
    // making a private project public is not for a stale cookie (review r8)
    let (account, _) = need_fresh(&st, &h)?;
    let v = body(&b)?;
    let (vis_in, desc_in) = (v.get("visibility"), v.get("description"));
    if vis_in.is_none() && desc_in.is_none() {
        return Err(bad("send visibility (\"private\" or \"public\") and/or description (a string, or null to remove it)"));
    }
    // both are checked before either is changed
    let desc = match desc_in {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(t)) => Some(Some(crate::account::valid_description(t).map_err(bad)?.unwrap_or_default())),
        Some(_) => return Err(bad("description is a string or null")),
    };
    let vis = vis_in.map(|_| visibility(&v, Visibility::Private)).transpose()?;
    if let Some(vis) = vis {
        st.auth.set_visibility(&account, &name, vis)?;
    }
    if let Some(d) = &desc {
        st.auth.set_description(&account, &name, d.as_deref())?;
    }
    // Explore and Trials show the change at once
    st.explore.clear();
    st.trials.clear();
    let o = st.auth.owned(&name).ok_or_else(|| perr(StatusCode::NOT_FOUND, "not_found", "project not found"))?;
    Ok(axum::Json(json!({ "name": name, "visibility": o.visibility.as_str(), "description": o.description })).into_response())
}

/// `POST /api/v1/claim/peek {token}`: the anonymous project a claim link's `obsc_…` token, or an
/// `anon-…` project's token, can claim, so the claim page and the account page's "Claim a project"
/// can name it before (and without) a session: `{project, claimed}`. The token travels in the body,
/// never in a URL the app requests. Anything that is not such a live token is the same 404, so only
/// the token's holder learns the name, as `GET /api/v1/claim/<c>` already tells the link's holder.
async fn claim_peek(AxState(st): AxState<AppState>, b: Bytes) -> PResult {
    let v = body(&b)?;
    let token = field(&v, "token")?.trim();
    let (project, claimed) = st.auth.claim_target(token).ok_or_else(|| perr(StatusCode::NOT_FOUND, "not_found", "that is not a live claim link or project token of an anonymous project"))?;
    Ok(axum::Json(json!({ "project": project, "claimed": claimed })).into_response())
}

/// `POST /api/v1/me/claim {project, token}`: a session only, as `POST /me/projects` (review r22: the
/// token is the proof; a stale cookie can at most give its account a project someone holds the token of).
async fn claim(AxState(st): AxState<AppState>, h: HeaderMap, b: Bytes) -> PResult {
    let (account, _) = need_session(&st, &h)?;
    let v = body(&b)?;
    let project = field(&v, "project")?;
    st.auth.claim(&account, project, field(&v, "token")?)?;
    Ok(axum::Json(json!({ "project": project, "visibility": "private" })).into_response())
}

async fn mint_token(AxState(st): AxState<AppState>, h: HeaderMap, b: Bytes) -> PResult {
    let (account, _) = need_session(&st, &h)?;
    let v = body(&b)?;
    let project = field(&v, "project")?;
    let label = v.get("label").and_then(Value::as_str).map(String::from);
    let days = match v.get("expires_days") {
        None | Some(Value::Null) => None,
        Some(d) => Some(d.as_f64().filter(|d| *d > 0.0).ok_or_else(|| bad("expires_days is a positive number"))?),
    };
    let spend = match v.get("spend") {
        None | Some(Value::Null) => false,
        Some(s) => s.as_bool().ok_or_else(|| bad("spend is true or false"))?,
    };
    // every token takes a recent sign-in and is revoked with the credential that minted it: a
    // stolen cookie must not leave a long-lived read/write token behind (reviews r7, r8)
    let cred = need_fresh(&st, &h)?.1;
    let (id, token) = st.auth.mint_token_with(&account, project, label, days, spend, cred)?;
    let base = st.base_url(&h);
    Ok(json_status(
        StatusCode::CREATED,
        json!({ "id": id, "token": token, "project": project, "note": "shown once; store it now", "use": format!("MODGRAD_TOKEN={token} modgrad run --server {base} -- python train.py") }),
    ))
}

async fn revoke_token(AxState(st): AxState<AppState>, Path(id): Path<String>, h: HeaderMap) -> PResult {
    let (account, _) = need_session(&st, &h)?;
    st.auth.revoke_token(&account, &id)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /api/v1/me/creds/ssh {public_key, label?}`: the key is added
/// unconfirmed (see [`crate::account`]) until `ssh <server> login`.
async fn add_ssh(AxState(st): AxState<AppState>, h: HeaderMap, b: Bytes) -> PResult {
    let (account, _) = need_fresh(&st, &h)?;
    let v = body(&b)?;
    let line = field(&v, "public_key")?.trim();
    let fp = ssh_fingerprint(line)?;
    let label = v.get("label").and_then(Value::as_str).map(String::from).or_else(|| line.split_whitespace().nth(2).map(String::from)).map(|l| l.chars().filter(|c| !c.is_control()).take(100).collect());
    let id = st.auth.add_ssh_key(&account, &fp, line, label)?;
    let confirm = st.portal.ssh_login.clone().unwrap_or_else(|| "ssh <server> login".into());
    Ok(json_status(StatusCode::CREATED, json!({ "id": id, "fingerprint": fp, "verified": false, "confirm": format!("{confirm}  (from this key, then open the link while signed in)") })))
}

/// The `SHA256:…` fingerprint of an openssh public key line, exactly as
/// the SSH door computes it ([`crate::ssh::fingerprint`]).
#[cfg(feature = "ssh")]
pub fn ssh_fingerprint(line: &str) -> Result<String, PortalError> {
    let k = russh::keys::PublicKey::from_openssh(line).map_err(|e| perr(StatusCode::BAD_REQUEST, "bad_key", format!("not an openssh public key line (\"ssh-ed25519 AAAA… comment\"): {e}")))?;
    Ok(crate::ssh::fingerprint(&k))
}

#[cfg(not(feature = "ssh"))]
pub fn ssh_fingerprint(_line: &str) -> Result<String, PortalError> {
    Err(perr(StatusCode::NOT_IMPLEMENTED, "ssh_unsupported", "this server was built without SSH"))
}

async fn remove_cred(AxState(st): AxState<AppState>, Path(id): Path<String>, h: HeaderMap) -> PResult {
    let (account, _) = need_fresh(&st, &h)?;
    let gone = st.auth.remove_cred(&account, &id)?;
    if let Some(a) = st.auth.account(&account) {
        cred_notice(&st, &h, &a, &gone.kind, false);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn end_session(AxState(st): AxState<AppState>, Path(id): Path<String>, h: HeaderMap) -> PResult {
    let (account, _) = need_session(&st, &h)?;
    st.auth.end_session_id(&account, &id)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The portal routes, CSRF-checked.
pub fn routes(st: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/methods", get(methods))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/whoami", get(whoami))
        .route("/api/v1/auth/email", post(email))
        .route("/api/v1/auth/email/consume", post(email_consume))
        .route("/api/v1/auth/ssh/consume", post(ssh_consume))
        .route("/api/v1/auth/zafu/challenge", post(zafu_challenge_route))
        .route("/api/v1/auth/zafu/verify", post(zafu_verify))
        .route("/api/v1/auth/passkey/register/options", post(passkey_register_options))
        .route("/api/v1/auth/passkey/register/verify", post(passkey_register_verify))
        .route("/api/v1/auth/passkey/login/options", post(passkey_login_options))
        .route("/api/v1/auth/passkey/login/verify", post(passkey_login_verify))
        .route("/api/v1/auth/ext/pending", get(crate::extroutes::pending).delete(crate::extroutes::cancel))
        .route("/api/v1/auth/ext/pending/claim", post(crate::extroutes::claim))
        .route("/api/v1/auth/ext/pending/continue", post(crate::extroutes::continue_token))
        .route("/api/v1/auth/ext/create", post(crate::extroutes::create))
        .route("/api/v1/auth/ext/link", post(crate::extroutes::link))
        .route("/api/v1/me", get(me).delete(delete_me).patch(patch_me))
        .route("/api/v1/u/:handle", get(profile))
        .route("/api/v1/auth/link/peek", post(link_peek))
        .route("/api/v1/me/projects", post(create_project))
        .route("/api/v1/me/projects/:name", patch(patch_project))
        .route("/api/v1/me/claim", post(claim))
        .route("/api/v1/claim/peek", post(claim_peek))
        .route("/api/v1/me/tokens", post(mint_token))
        .route("/api/v1/me/tokens/:id", delete(revoke_token))
        .route("/api/v1/me/creds/ssh", post(add_ssh))
        .route("/api/v1/me/creds/:id", delete(remove_cred))
        .route("/api/v1/me/sessions/:id", delete(end_session))
        .route_layer(axum::middleware::from_fn_with_state(st, csrf_layer))
        // the extractor refuses a longer body before buffering it
        .layer(axum::extract::DefaultBodyLimit::max(MAX_PORTAL_BODY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_and_cookies() {
        assert_eq!(origin_of("https://modgrad.com/x/y"), "https://modgrad.com");
        assert_eq!(origin_of("http://127.0.0.1:8790"), "http://127.0.0.1:8790");
        assert_eq!(rp_id("https://modgrad.com"), "modgrad.com");
        assert_eq!(rp_id("http://localhost:8790"), "localhost");
        assert_eq!(rp_id("http://[::1]:8790"), "::1");
        assert_eq!(path_of("https://modgrad.com/app/"), "/app");
        assert_eq!(path_of("https://modgrad.com/a/b"), "/a/b");
        assert_eq!(path_of("https://modgrad.com"), "/");
        assert_eq!(path_of("http://127.0.0.1:8790/"), "/");
        let v = "a".repeat(43);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_str(&format!("theme=dark; {COOKIE}={v}; x=1")).unwrap());
        assert_eq!(cookie(&h), Some(v));
        h.insert(header::COOKIE, HeaderValue::from_static("mg_session=short"));
        assert_eq!(cookie(&h), None);
    }

    #[test]
    fn email_rate_limits() {
        let mut l = Limits::default();
        let (pa, pi) = ((3, 900.0), (10, 3600.0));
        for _ in 0..3 {
            assert!(l.allow("a@x.org", "1.2.3.4", pa, pi, 0.0));
        }
        assert!(!l.allow("a@x.org", "5.6.7.8", pa, pi, 1.0), "per address");
        assert!(l.allow("a@x.org", "5.6.7.8", pa, pi, 901.0), "the window slides");
        for i in 0..7 {
            assert!(l.allow(&format!("b{i}@x.org"), "1.2.3.4", pa, pi, 2.0));
        }
        assert!(!l.allow("c@x.org", "1.2.3.4", pa, pi, 3.0), "per ip: 3 + 7 reached 10");
        assert!(l.allow("c@x.org", "9.9.9.9", pa, pi, 3.0));
    }

    #[test]
    fn client_ip_trusts_only_a_local_proxy() {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_static("6.6.6.6, 1.2.3.4"));
        assert_eq!(client_ip(Some("8.8.8.8:1".parse().unwrap()), &h), "8.8.8.8");
        assert_eq!(client_ip(Some("127.0.0.1:1".parse().unwrap()), &h), "1.2.3.4");
        // a private-network peer is believed only when --trust-proxy names its network
        assert!(in_cidr("10.89.0.7".parse().unwrap(), ("10.0.0.0".parse().unwrap(), 8)));
        assert!(!in_cidr("11.0.0.1".parse().unwrap(), ("10.0.0.0".parse().unwrap(), 8)));
        assert!(in_cidr("fd00::7".parse().unwrap(), ("fc00::".parse().unwrap(), 7)));
        assert_eq!(client_ip(Some("[2001:db8::1]:1".parse().unwrap()), &h), "2001:db8:0:0::/64", "IPv6 by /64");
        assert_eq!(client_ip(Some("[2001:db8::ffff:1]:1".parse().unwrap()), &h), client_ip(Some("[2001:db8::2]:1".parse().unwrap()), &h));
        assert_eq!(client_ip(None, &HeaderMap::new()), "unknown");
    }
}
