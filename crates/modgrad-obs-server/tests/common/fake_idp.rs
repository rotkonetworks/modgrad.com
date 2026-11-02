//! A fake Hugging Face (OIDC) and GitHub (OAuth) on loopback, with its own RSA key and JWKS, for
//! the external-identity tests (docs/design/obs-external-identity.md §4) and for
//! `examples/fake_idp.rs`, which drives a real browser through the same code. It checks what a
//! real provider checks (client secret, redirect URI, PKCE) and has a knob for each way a flow
//! can go wrong. Test support only.
#![allow(dead_code)]

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use ring::signature::RsaKeyPair;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;
pub const HF_ID: &str = "hf-client-id";
pub const HF_SECRET: &str = "hf-client-secret";
pub const GH_ID: &str = "gh-client-id";
pub const GH_SECRET: &str = "gh-client-secret";
pub const KID: &str = "fake-key-1";

/// What the fake does next; change it between steps of a test.
#[derive(Clone, Debug)]
pub struct Knobs {
    pub hf_sub: String,
    pub hf_name: String,
    pub hf_email: String,
    pub gh_id: u64,
    pub gh_login: String,
    /// The ID token carries this nonce instead of the flow's.
    pub token_nonce: Option<String>,
    pub token_aud: Option<String>,
    /// `aud` as a list (wins over `token_aud`), and an `azp` claim.
    pub token_aud_list: Option<Vec<String>>,
    pub token_azp: Option<String>,
    /// Sign with the other key under this `kid`, and publish that key in the JWKS (a rotation).
    pub rotated_kid: Option<String>,
    /// Name this `kid` in the token header (signed with the usual key), whatever the JWKS has.
    pub header_kid: Option<String>,
    /// Discovery answers 500.
    pub discovery_down: bool,
    /// The JWKS answers 500.
    pub jwks_down: bool,
    /// Discovery answers after this long.
    pub discovery_delay_ms: u64,
    pub token_iss: Option<String>,
    pub token_exp_offset: i64,
    /// Sign with a different key but the advertised `kid`.
    pub wrong_key: bool,
    /// The authorisation response carries `iss=` this value.
    pub send_iss: Option<String>,
    /// The user presses "deny".
    pub deny: bool,
}

impl Default for Knobs {
    fn default() -> Self {
        Knobs { hf_sub: "hf-sub-1".into(), hf_name: "alice".into(), hf_email: "alice@example.org".into(), gh_id: 4242, gh_login: "alice-gh".into(), token_nonce: None, token_aud: None, token_aud_list: None, token_azp: None, rotated_kid: None, header_kid: None, discovery_down: false, jwks_down: false, discovery_delay_ms: 0, token_iss: None, token_exp_offset: 3600, wrong_key: false, send_iss: None, deny: false }
    }
}

#[derive(Default)]
pub struct Seen {
    /// code -> (client, redirect_uri, code_challenge, nonce)
    codes: HashMap<String, (String, String, String, String)>,
    /// Every secret the fake handed out: tests grep the app's store for these.
    pub secrets: Vec<String>,
    pub token_calls: usize,
    pub discovery_calls: usize,
    pub jwks_calls: usize,
    pub authorize_requests: Vec<HashMap<String, String>>,
    n: u64,
}

pub struct Fake {
    pub base: String,
    pub knobs: Arc<Mutex<Knobs>>,
    pub seen: Arc<Mutex<Seen>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct S {
    base: String,
    knobs: Arc<Mutex<Knobs>>,
    seen: Arc<Mutex<Seen>>,
    key: Arc<RsaKeyPair>,
    other: Arc<RsaKeyPair>,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                o.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 3;
            }
            b'+' => {
                o.push(b' ');
                i += 1;
            }
            c => {
                o.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&o).into()
}

pub fn parse_pairs(s: &str) -> HashMap<String, String> {
    s.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (pct_decode(k), pct_decode(v))).collect()
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn mint(s: &S, tag: &str) -> String {
    let mut g = s.seen.lock().unwrap();
    g.n += 1;
    let v = format!("{tag}-{}-{}", g.n, std::process::id());
    g.secrets.push(v.clone());
    v
}

fn jwk(key: &RsaKeyPair, kid: &str) -> Value {
    let p = ring::rsa::PublicKeyComponents::<Vec<u8>>::from(key.public());
    let strip = |v: &[u8]| B64.encode(&v[v.iter().position(|b| *b != 0).unwrap_or(0)..]);
    json!({ "kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid, "n": strip(&p.n), "e": strip(&p.e) })
}

fn sign(key: &RsaKeyPair, kid: &str, claims: &Value) -> String {
    let head = B64.encode(json!({ "alg": "RS256", "typ": "JWT", "kid": kid }).to_string());
    let body = B64.encode(claims.to_string());
    let msg = format!("{head}.{body}");
    let mut sig = vec![0u8; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), msg.as_bytes(), &mut sig).unwrap();
    format!("{msg}.{}", B64.encode(sig))
}

async fn discovery(State(s): State<S>) -> Response {
    s.seen.lock().unwrap().discovery_calls += 1;
    let k = s.knobs.lock().unwrap().clone();
    if k.discovery_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(k.discovery_delay_ms)).await;
    }
    if k.discovery_down {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let b = &s.base;
    axum::Json(json!({
        "issuer": b, "authorization_endpoint": format!("{b}/oauth/authorize"), "token_endpoint": format!("{b}/oauth/token"),
        "jwks_uri": format!("{b}/oauth/jwks"), "userinfo_endpoint": format!("{b}/oauth/userinfo"),
        "response_types_supported": ["code"], "id_token_signing_alg_values_supported": ["RS256"], "code_challenge_methods_supported": ["S256"],
    }))
    .into_response()
}

async fn jwks(State(s): State<S>) -> Response {
    s.seen.lock().unwrap().jwks_calls += 1;
    if s.knobs.lock().unwrap().jwks_down {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let mut keys = vec![jwk(&s.key, KID)];
    if let Some(kid) = s.knobs.lock().unwrap().rotated_kid.clone() {
        keys.push(jwk(&s.other, &kid));
    }
    axum::Json(json!({ "keys": keys })).into_response()
}

/// The user approves (or denies) at once and the browser is sent back with a code.
async fn authorize_any(s: &S, uri: &axum::http::Uri, client: &str) -> Response {
    let q = parse_pairs(uri.query().unwrap_or(""));
    s.seen.lock().unwrap().authorize_requests.push(q.clone());
    let get = |k: &str| q.get(k).cloned().unwrap_or_default();
    if get("client_id") != client || get("response_type") != "code" || get("code_challenge_method") != "S256" || get("code_challenge").is_empty() || get("state").is_empty() {
        return (StatusCode::BAD_REQUEST, "bad authorisation request").into_response();
    }
    let k = s.knobs.lock().unwrap().clone();
    let redirect = get("redirect_uri");
    let mut loc = format!("{redirect}?state={}", enc(&get("state")));
    if k.deny {
        loc.push_str("&error=access_denied");
    } else {
        let code = mint(s, "code");
        s.seen.lock().unwrap().codes.insert(code.clone(), (client.into(), redirect, get("code_challenge"), get("nonce")));
        loc.push_str(&format!("&code={}", enc(&code)));
    }
    if let Some(i) = k.send_iss {
        loc.push_str(&format!("&iss={}", enc(&i)));
    }
    (StatusCode::FOUND, [(header::LOCATION, loc)]).into_response()
}

async fn hf_authorize(State(s): State<S>, uri: axum::http::Uri) -> Response {
    authorize_any(&s, &uri, HF_ID).await
}

async fn gh_authorize(State(s): State<S>, uri: axum::http::Uri) -> Response {
    authorize_any(&s, &uri, GH_ID).await
}

/// Check the code: single use, same client, same redirect URI, PKCE verifier.
fn redeem(s: &S, f: &HashMap<String, String>, client: &str) -> Result<(String, String), Response> {
    let bad = |m: &str| Err((StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant", "error_description": m }))).into_response());
    let rec = s.seen.lock().unwrap().codes.remove(f.get("code").map_or("", |c| c.as_str()));
    let Some((c, redirect, challenge, nonce)) = rec else { return bad("unknown or used code") };
    if c != client || f.get("redirect_uri") != Some(&redirect) {
        return bad("client or redirect_uri differs");
    }
    use sha2::Digest;
    if B64.encode(sha2::Sha256::digest(f.get("code_verifier").map_or("", |v| v.as_str()))) != challenge {
        return bad("PKCE verifier does not match");
    }
    Ok((nonce, mint(s, "access")))
}

async fn hf_token(State(s): State<S>, h: HeaderMap, body: String) -> Response {
    s.seen.lock().unwrap().token_calls += 1;
    let want = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{HF_ID}:{HF_SECRET}")));
    if h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) != Some(want.as_str()) {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "invalid_client" }))).into_response();
    }
    let (nonce, access) = match redeem(&s, &parse_pairs(&body), HF_ID) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let k = s.knobs.lock().unwrap().clone();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let aud = match k.token_aud_list {
        Some(l) => json!(l),
        None => json!(k.token_aud.unwrap_or_else(|| HF_ID.into())),
    };
    let mut claims = json!({
        "iss": k.token_iss.unwrap_or_else(|| s.base.clone()), "aud": aud, "sub": k.hf_sub,
        "exp": now + k.token_exp_offset, "iat": now, "nonce": k.token_nonce.unwrap_or(nonce),
        "preferred_username": k.hf_name, "email": k.hf_email,
    });
    if let Some(z) = k.token_azp {
        claims["azp"] = json!(z);
    }
    let id_token = match (&k.rotated_kid, &k.header_kid) {
        (_, Some(kid)) => sign(&s.key, kid, &claims),
        (Some(kid), None) => sign(&s.other, kid, &claims),
        (None, None) => sign(if k.wrong_key { &s.other } else { &s.key }, KID, &claims),
    };
    s.seen.lock().unwrap().secrets.push(id_token.clone());
    axum::Json(json!({ "access_token": access, "token_type": "Bearer", "expires_in": 28800, "id_token": id_token, "refresh_token": mint(&s, "refresh") })).into_response()
}

async fn gh_token(State(s): State<S>, body: String) -> Response {
    s.seen.lock().unwrap().token_calls += 1;
    let f = parse_pairs(&body);
    if f.get("client_id").map(String::as_str) != Some(GH_ID) || f.get("client_secret").map(String::as_str) != Some(GH_SECRET) {
        return axum::Json(json!({ "error": "incorrect_client_credentials" })).into_response();
    }
    match redeem(&s, &f, GH_ID) {
        Ok((_, access)) => axum::Json(json!({ "access_token": access, "token_type": "bearer", "scope": "" })).into_response(),
        Err(r) => r,
    }
}

async fn gh_user(State(s): State<S>, h: HeaderMap) -> Response {
    let ok = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("Bearer access-")) && h.contains_key(header::USER_AGENT);
    if !ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let k = s.knobs.lock().unwrap().clone();
    axum::Json(json!({ "login": k.gh_login, "id": k.gh_id, "email": "private@example.org", "name": "Alice" })).into_response()
}

pub fn router_on(base: String) -> (Router, Arc<Mutex<Knobs>>, Arc<Mutex<Seen>>) {
    let load = |f: &str| Arc::new(RsaKeyPair::from_pkcs8(&std::fs::read(format!("{}/tests/fixtures/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap());
    let (knobs, seen) = (Arc::new(Mutex::new(Knobs::default())), Arc::new(Mutex::new(Seen::default())));
    let s = S { base, knobs: knobs.clone(), seen: seen.clone(), key: load("webauthn_rsa2048.pk8.der"), other: load("webauthn_rsa2048_b.pk8.der") };
    let r = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/oauth/jwks", get(jwks))
        .route("/oauth/authorize", get(hf_authorize))
        .route("/oauth/token", post(hf_token))
        .route("/gh/authorize", get(gh_authorize))
        .route("/gh/token", post(gh_token))
        .route("/gh/api/user", get(gh_user))
        .with_state(s);
    (r, knobs, seen)
}

/// Serve on `127.0.0.1:port` (0 = any).
pub async fn start_on(port: u16) -> Fake {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (r, knobs, seen) = router_on(base.clone());
    let task = tokio::spawn(async move {
        axum::serve(l, r).await.unwrap();
    });
    Fake { base, knobs, seen, task }
}

pub async fn start() -> Fake {
    start_on(0).await
}

impl Fake {
    pub fn set(&self, f: impl FnOnce(&mut Knobs)) {
        f(&mut self.knobs.lock().unwrap());
    }
    /// The broker's provider config pointed at this fake.
    pub fn idp_config(&self) -> modgrad_obs_server::idp::Config {
        use modgrad_obs_server::idp::{Client, Config};
        Config {
            hf: Some(Client { id: HF_ID.into(), secret: HF_SECRET.into() }),
            github: Some(Client { id: GH_ID.into(), secret: GH_SECRET.into() }),
            hf_issuer: self.base.clone(),
            github_authorize: format!("{}/gh/authorize", self.base),
            github_token: format!("{}/gh/token", self.base),
            github_api: format!("{}/gh/api", self.base),
        }
    }
}

/// What the browser does after the provider's page: follow the authorise URL (the fake approves
/// at once) and read where it sends the user back. Blocking.
pub fn approve(url: &str) -> HashMap<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().max_redirects(0).http_status_as_error(false).build().into();
    let r = agent.get(url).call().expect("the fake answers");
    assert_eq!(r.status().as_u16(), 302, "the fake redirects back");
    let loc = r.headers().get("location").unwrap().to_str().unwrap().to_string();
    let mut q = parse_pairs(loc.split_once('?').map_or("", |x| x.1));
    q.insert("_location".into(), loc);
    q
}
