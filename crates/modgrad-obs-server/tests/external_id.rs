//! Sign in with Hugging Face / GitHub through the app, the broker and a fake provider: every
//! invariant of docs/design/obs-external-identity.md §4, one test each.

mod common;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use common::fake_idp::{self, Fake, approve};
use modgrad_obs_server::auth::{Auth, AuthConfig, Issuer, PortalConfig};
use modgrad_obs_server::broker::{self, UidSet};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::idp::Idp;
use modgrad_obs_server::mail::MemoryMailer;
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const ORIGIN: &str = "https://app.example.test";
const PENDING: &str = "__Host-mg_ext_pending";

struct T {
    app: Router,
    auth: Auth,
    mail: MemoryMailer,
    fake: Fake,
    root: std::path::PathBuf,
    _broker: tokio::task::JoinHandle<()>,
}

fn tmp(tag: &str) -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("obs-ext-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// `configure`: the broker's provider config (None = no broker at all).
async fn setup(tag: &str, portal: PortalConfig, configure: Option<&dyn Fn(&mut modgrad_obs_server::idp::Config)>) -> T {
    let fake = fake_idp::start().await;
    let root = tmp(tag);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    std::fs::write(root.join("dashboard.html"), "<html>dash</html>").unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap().with_portal(portal);
    let mail = MemoryMailer::default();
    let mut st = AppState::new(ingest, read, Some(root.clone()), auth.clone()).with_boards(root.join("boards")).with_mailer(Arc::new(mail.clone())).with_public_url(ORIGIN.into());
    let sock = root.join("broker.sock");
    let mut handle = tokio::spawn(async {});
    if let Some(c) = configure {
        let mut cfg = fake.idp_config();
        c(&mut cfg);
        let l = broker::bind(&sock).unwrap();
        handle = tokio::spawn(broker::serve(l, UidSet::current(), Arc::new(Idp::new(cfg))));
        st = st.with_idp_broker(sock.clone(), unsafe { libc::geteuid() });
    }
    T { app: router(st), auth, mail, fake, root, _broker: handle }
}

async fn app(tag: &str) -> T {
    setup(tag, PortalConfig::default(), Some(&|_| {})).await
}

#[derive(Default, Clone)]
struct R<'a> {
    session: Option<&'a str>,
    flow: Option<&'a str>,
    /// The pending identity as [`pend`] gives it, `<cookie>|<nonce>`: the cookie, and the nonce in
    /// the header the tab that came back from the provider sends (review r22). A bare cookie value
    /// sends no nonce (another tab).
    pending: Option<&'a str>,
    fetch_site: Option<&'a str>,
    /// The client's address (the test router has no peer, so the forwarded header is it).
    ip: Option<&'a str>,
}

struct Out {
    status: StatusCode,
    h: HeaderMap,
    body: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    /// The Location header without the one-time tab nonce (`&n=…`, see [`Out::nonce`]).
    fn location(&self) -> String {
        let l = self.raw_location();
        match l.find("&n=") {
            Some(i) => format!("{}{}", &l[..i], l[i + 3..].find('&').map_or("", |j| &l[i + 3 + j..])),
            None => l,
        }
    }
    fn raw_location(&self) -> String {
        self.h.get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
    }
    /// The claim ticket a callback sends back in the fragment (`n=`; review r22 R22-02, r23 R23-01).
    fn nonce(&self) -> Option<String> {
        let l = self.raw_location();
        let frag = l.split_once('#')?.1;
        frag.split('&').find_map(|kv| kv.strip_prefix("n=")).map(String::from)
    }
    /// The value of a cookie this response sets (None if it does not set it; "" if it clears it).
    fn set(&self, name: &str) -> Option<String> {
        self.h.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find_map(|c| c.strip_prefix(&format!("{name}=")).map(|r| r.split(';').next().unwrap().to_string()))
    }
    fn raw_cookie(&self, name: &str) -> String {
        self.h.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find(|c| c.starts_with(&format!("{name}="))).unwrap_or_default().to_string()
    }
}

async fn call(t: &T, method: &str, uri: &str, r: R<'_>, body: Value) -> Out {
    let mut b = Request::builder().method(method).uri(uri).header("host", "app.example.test");
    if method != "GET" {
        b = b.header("origin", ORIGIN);
    }
    let mut cookies = vec![];
    if let Some(s) = r.session {
        cookies.push(format!("mg_session={s}"));
    }
    if let Some(f) = r.flow {
        cookies.push(format!("__Host-mg_ext={f}"));
    }
    let (pending, nonce) = match r.pending.map(|p| p.split_once('|').map_or((p, None), |(c, n)| (c, Some(n)))) {
        Some((c, n)) => (Some(c), n),
        None => (None, None),
    };
    if let Some(p) = pending {
        cookies.push(format!("__Host-mg_ext_pending={p}"));
    }
    if !cookies.is_empty() {
        b = b.header("cookie", cookies.join("; "));
    }
    if let Some(s) = r.fetch_site {
        b = b.header("sec-fetch-site", s);
    }
    if let Some(ip) = r.ip {
        b = b.header("x-real-ip", ip);
    }
    if let Some(n) = nonce {
        b = b.header("x-mg-ext-nonce", n);
    }
    let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
    let resp = t.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let (status, h) = (resp.status(), resp.headers().clone());
    Out { status, h, body: String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 22).await.unwrap()).into() }
}

/// The pending identity a callback left, as the tab that came back holds it once the page has
/// claimed the ticket in its fragment (review r23, R23-01): `<cookie>|<nonce>`.
async fn pend(t: &T, c: &Out) -> String {
    let cookie = c.set(PENDING).expect("a pending identity cookie");
    let nonce = claim(t, &cookie, &c.nonce().expect("a claim ticket")).await.expect("the ticket is claimed");
    format!("{cookie}|{nonce}")
}

/// The pending identity `p` after a continuation came back with a new ticket for its tab, claimed.
async fn renewed(t: &T, p: &str, c: &Out) -> String {
    let nonce = claim(t, cookie_only(p), &c.nonce().expect("a new claim ticket")).await.expect("the new ticket is claimed");
    format!("{}|{nonce}", cookie_only(p))
}

/// `POST /api/v1/auth/ext/pending/claim` with this pending cookie and ticket: the tab nonce, or the
/// refusal (status, code).
async fn claim(t: &T, cookie: &str, ticket: &str) -> Result<String, (StatusCode, Value)> {
    let p = format!("{cookie}|{ticket}");
    let r = call(t, "POST", "/api/v1/auth/ext/pending/claim", R { pending: Some(&p), ..Default::default() }, Value::Null).await;
    match r.json()["nonce"].as_str() {
        Some(n) if r.status == StatusCode::OK => Ok(n.to_string()),
        _ => Err((r.status, r.json()["code"].clone())),
    }
}

/// `POST /api/v1/auth/ext/pending/continue` from the tab holding pending identity `p` (signed in as
/// `session`, if any): the one-use token its provider continuation starts with, `?pending=<token>`
/// (review r27, R27-01).
async fn cont(t: &T, p: &str, session: Option<&str>) -> String {
    let r = call(t, "POST", "/api/v1/auth/ext/pending/continue", R { pending: Some(p), session, ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.h.get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
    let token = r.json()["token"].as_str().expect("a token").to_string();
    assert_eq!(token.len(), 43);
    token
}

/// The same pending identity seen from a tab that never came back from the provider: the cookie only.
fn cookie_only(p: &str) -> &str {
    p.split('|').next().unwrap()
}

fn q(loc: &str) -> std::collections::HashMap<String, String> {
    fake_idp::parse_pairs(loc.split_once('?').map_or("", |x| x.1))
}

/// Start a flow from one of the app's pages (`Sec-Fetch-Site: same-origin` unless `r` says
/// otherwise) and let the (fake) provider approve it: (flow cookie, the callback query).
async fn flow(t: &T, slug: &str, next: &str, r: R<'_>) -> (String, String) {
    let r = R { fetch_site: r.fetch_site.or(Some("same-origin")), ..r };
    let s = call(t, "GET", &format!("/auth/ext/{slug}/start{next}"), r, Value::Null).await;
    assert_eq!(s.status, StatusCode::SEE_OTHER, "{}", s.body);
    let cookie = s.set("__Host-mg_ext").expect("a flow cookie");
    let url = s.location();
    let back = tokio::task::spawn_blocking(move || approve(&url)).await.unwrap();
    let mut query = format!("code={}&state={}", back["code"], back["state"]);
    if let Some(i) = back.get("iss") {
        query += &format!("&iss={i}");
    }
    (cookie, query)
}

async fn cb(t: &T, slug: &str, query: &str, r: R<'_>) -> Out {
    call(t, "GET", &format!("/auth/ext/{slug}/callback?{query}"), r, Value::Null).await
}

/// Sign in by an emailed link; (cookie, account id).
async fn email_session(t: &T, address: &str, cookie: Option<&str>) -> (String, String) {
    let n = t.mail.0.lock().unwrap().len();
    let r = call(t, "POST", "/api/v1/auth/email", R { session: cookie, ..Default::default() }, json!({ "email": address })).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let m = loop {
        if let Some(m) = t.mail.0.lock().unwrap().get(n).cloned() {
            break m;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    let at = m.body.find("#email=").unwrap() + 7;
    let token = m.body[at..].split_whitespace().next().unwrap().to_string();
    let r = call(t, "POST", "/api/v1/auth/email/consume", R { session: cookie, ..Default::default() }, json!({ "token": token })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (r.set("mg_session").or(cookie.map(String::from)).unwrap(), r.json()["account"]["id"].as_str().unwrap().to_string())
}

fn hf_cred(sub: &str) -> modgrad_obs_server::auth::CredKind {
    modgrad_obs_server::auth::CredKind::External { issuer: Issuer::HuggingFace, subject: sub.into(), display: None }
}

/// "I have no account, the provider says who I am, I choose to create one": the session cookie.
async fn sign_up_with_hf(t: &T) -> (String, String) {
    let (f, query) = flow(t, "hf", "", R::default()).await;
    let c = cb(t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("#view=login&ext=pending"), "{}", c.location());
    let pf = pend(&t, &c).await;
    let r = call(t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (r.set("mg_session").unwrap(), r.json()["account"]["id"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn providers_without_a_secret_or_a_broker_are_not_offered() {
    // no broker: nothing in /auth/methods, routes 404
    let t = setup("none", PortalConfig::default(), None).await;
    let m = call(&t, "GET", "/api/v1/auth/methods", R::default(), Value::Null).await;
    assert_eq!(m.json()["external"], json!([]));
    assert_eq!(call(&t, "GET", "/auth/ext/hf/start", R::default(), Value::Null).await.status, StatusCode::NOT_FOUND);
    // a broker with only Hugging Face's secret: GitHub is absent and its routes answer 404
    let t = setup("hfonly", PortalConfig::default(), Some(&|c| c.github = None)).await;
    let m = call(&t, "GET", "/api/v1/auth/methods", R::default(), Value::Null).await;
    assert_eq!(m.json()["external"], json!([{ "id": "hf", "title": "Hugging Face" }]));
    assert_eq!(call(&t, "GET", "/auth/ext/github/start", R::default(), Value::Null).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&t, "GET", "/auth/ext/github/callback?code=x&state=y", R::default(), Value::Null).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&t, "GET", "/auth/ext/nope/start", R::default(), Value::Null).await.status, StatusCode::NOT_FOUND);
    // a broker that is down reads as none
    let t = setup("down", PortalConfig::default(), Some(&|_| {})).await;
    t._broker.abort();
    let _ = std::fs::remove_file(t.root.join("broker.sock"));
    let m = call(&t, "GET", "/api/v1/auth/methods", R::default(), Value::Null).await;
    assert_eq!(m.json()["external"], json!([]));
}

#[tokio::test]
async fn start_binds_the_flow_to_a_host_cookie_and_the_exact_callback() {
    let t = app("start").await;
    let s = call(&t, "GET", "/auth/ext/hf/start", R::default(), Value::Null).await;
    assert_eq!(s.status, StatusCode::SEE_OTHER);
    let c = s.raw_cookie("__Host-mg_ext");
    for want in ["Secure", "Path=/", "HttpOnly", "SameSite=Lax", "Max-Age=600"] {
        assert!(c.contains(want), "{want} in {c}");
    }
    assert!(!c.to_lowercase().contains("domain"), "{c}");
    let loc = s.location();
    assert!(loc.starts_with(&t.fake.base), "{loc}");
    let a = q(&loc);
    assert_eq!(a["redirect_uri"], "https://app.example.test/auth/ext/hf/callback");
    assert_eq!((a["scope"].as_str(), a["code_challenge_method"].as_str()), ("openid profile", "S256"));
    // neither the state nor the verifier are in the cookie: it is an id for server-side state
    assert!(!c.contains(&a["state"]) && !c.contains(&a["nonce"]));
    let g = call(&t, "GET", "/auth/ext/github/start", R::default(), Value::Null).await;
    assert_eq!(q(&g.location())["redirect_uri"], "https://app.example.test/auth/ext/github/callback");
    assert!(!q(&g.location()).contains_key("scope"));
}

#[tokio::test]
async fn an_unknown_identity_makes_no_account_until_create_is_chosen() {
    let t = app("create").await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert_eq!(c.status, StatusCode::SEE_OTHER);
    assert_eq!(c.location(), "https://app.example.test/#view=login&ext=pending");
    assert!(c.set("mg_session").is_none(), "no session yet");
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")), "nothing was created");
    // the flow cookie is replaced by one for the pending identity; the old id is spent
    let pf = pend(&t, &c).await;
    assert_ne!(pf, f);
    // what the screen may show: the provider, and the display name beside the provider's stable id
    // (review r24, R24-06), nothing else
    let mut p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.json();
    assert!(p.as_object_mut().unwrap().remove("age").is_some_and(|a| a.as_u64().is_some()), "seconds since it was started (review r21)");
    assert_eq!(p, json!({ "issuer": "huggingface", "title": "Hugging Face", "display": "alice (Hugging Face #hf-sub-1)", "signed_in": false }));
    // cross-site POSTs are refused
    let x = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), fetch_site: Some("cross-site"), ..Default::default() }, Value::Null).await;
    assert_eq!(x.status, StatusCode::FORBIDDEN);
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")));
    // create
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["created"], true);
    let session = r.set("mg_session").unwrap();
    assert!(t.auth.cred_registered(&hf_cred("hf-sub-1")));
    // single use: the pending identity is gone
    let again = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    let me = call(&t, "GET", "/api/v1/me", R { session: Some(&session), ..Default::default() }, Value::Null).await.json();
    assert_eq!((me["creds"][0]["kind"].as_str(), me["creds"][0]["label"].as_str(), me["creds"][0]["issuer"].as_str()), (Some("huggingface"), Some("alice (Hugging Face #hf-sub-1)"), Some("huggingface")));
}

#[tokio::test]
async fn a_known_identity_signs_in_and_email_never_matches() {
    let t = app("known").await;
    // an account that owns the email the provider will report
    let (_, email_acct) = email_session(&t, "alice@example.org", None).await;
    let (_, hf_acct) = sign_up_with_hf(&t).await;
    assert_ne!(email_acct, hf_acct, "the same email address on the provider did not merge the accounts");
    // a second sign-in: straight in, to the allow-listed place, no new account
    let (f, query) = flow(&t, "hf", "?next=account", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#view=account");
    let s = c.set("mg_session").expect("signed in");
    assert_eq!(call(&t, "GET", "/api/v1/me", R { session: Some(&s), ..Default::default() }, Value::Null).await.json()["account"]["id"], hf_acct);
    assert_eq!(c.set("__Host-mg_ext").as_deref(), Some(""), "the flow cookie is cleared");
    // renamed on the provider: still the same account, the display name follows
    t.fake.set(|k| k.hf_name = "alice2".into());
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let s = c.set("mg_session").unwrap();
    let me = call(&t, "GET", "/api/v1/me", R { session: Some(&s), ..Default::default() }, Value::Null).await.json();
    assert_eq!((me["account"]["id"].clone(), me["creds"][0]["label"].clone()), (json!(hf_acct), json!("alice2 (Hugging Face #hf-sub-1)")));
    // a different subject with the same email and name is a different, unknown identity
    t.fake.set(|k| k.hf_sub = "hf-sub-2".into());
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.set("mg_session").is_none() && c.location().ends_with("ext=pending"));
}

#[tokio::test]
async fn state_is_checked_and_a_flow_is_single_use() {
    let t = app("state").await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let bad = query.replace("state=", "state=x");
    let c = cb(&t, "hf", &bad, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_failed"), "{}", c.location());
    // a wrong state is not this flow's callback: it neither spends the flow nor clears its cookie
    // (review r20, R20-04; it used to spend it), and the right one still works
    assert!(c.set("__Host-mg_ext").is_none(), "the flow cookie is kept");
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext=pending"), "{}", c.location());
    let replay = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(replay.location().ends_with("ext_error=ext_expired"));
    // replay of a good callback
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let ok = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(ok.location().ends_with("ext=pending"));
    let replay = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(replay.location().ends_with("ext_error=ext_expired"));
    // no cookie at all (a callback opened in another browser)
    let (_f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R::default()).await;
    assert!(c.location().ends_with("ext_error=ext_expired"));
    // the provider's own refusal
    t.fake.set(|k| k.deny = true);
    let (f, query) = {
        let s = call(&t, "GET", "/auth/ext/hf/start", R::default(), Value::Null).await;
        let url = s.location();
        let back = tokio::task::spawn_blocking(move || approve(&url)).await.unwrap();
        (s.set("__Host-mg_ext").unwrap(), format!("error={}&state={}", back["error"], back["state"]))
    };
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_denied"));
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")));
}

#[tokio::test]
async fn a_callback_for_another_provider_does_not_complete_the_flow() {
    let t = app("xprov").await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_failed"), "{}", c.location());
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")));
    // and the flow is spent
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_expired"));
}

#[tokio::test]
async fn mix_up_a_wrong_iss_is_refused() {
    let t = app("mixup").await;
    t.fake.set(|k| k.send_iss = Some("https://evil.example".into()));
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    assert!(query.contains("iss="));
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_failed"), "{}", c.location());
    // the right iss is accepted
    let base = t.fake.base.clone();
    t.fake.set(|k| k.send_iss = Some(base));
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext=pending"), "{}", c.location());
}

#[tokio::test]
async fn nonce_and_signature_failures_create_nothing() {
    let t = app("nonce").await;
    let tweaks: [fn(&mut fake_idp::Knobs); 4] = [|k| k.token_nonce = Some("other".into()), |k| k.wrong_key = true, |k| k.token_exp_offset = -3600, |k| k.token_aud = Some("not-us".into())];
    for tweak in tweaks {
        t.fake.set(|k| *k = Default::default());
        t.fake.set(tweak);
        let (f, query) = flow(&t, "hf", "", R::default()).await;
        let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
        assert!(c.location().ends_with("ext_error=ext_failed"), "{}", c.location());
        assert!(c.set("__Host-mg_ext").as_deref() == Some("") && c.set("mg_session").is_none());
    }
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")));
}

#[tokio::test]
async fn the_flow_expires_after_its_lifetime() {
    // the default is the design's 10 minutes
    assert_eq!(PortalConfig::default().ext_ttl, 600.0);
    let t = setup("ttl", PortalConfig { ext_ttl: 1.0, ..Default::default() }, Some(&|_| {})).await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_expired"), "{}", c.location());
    // a pending identity expires too
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_destination_is_from_a_fixed_list() {
    let t = app("dest").await;
    for next in ["?next=https://evil.example/", "?next=//evil.example", "?next=%2F%2Fevil.example", "?next=javascript:alert(1)", "?next=board:../../x", "?next=board:notanon", "?next=account%0d%0aSet-Cookie:x=y"] {
        let (_, _) = (0, 0);
        let (f, query) = flow(&t, "hf", next, R::default()).await;
        let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
        let loc = c.location();
        assert!(loc.starts_with("https://app.example.test/#view="), "{next}: {loc}");
        assert!(!loc.contains("evil") && !loc.contains('\r'), "{loc}");
    }
    // the one with a project: a valid anonymous name only
    let (_, acct) = sign_up_with_hf(&t).await;
    let (f, query) = flow(&t, "hf", "?next=board:anon-k3j9x2", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#project=anon-k3j9x2&claim=1");
    assert!(!acct.is_empty());
}

#[tokio::test]
async fn linking_takes_a_fresh_session_an_explicit_confirm_and_leaves_a_notice() {
    let t = app("link").await;
    let (s, acct) = email_session(&t, "me@example.org", None).await;
    // a signed-in session starts the flow
    let (f, query) = flow(&t, "hf", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#view=account&ext=pending", "nothing is linked by the callback alone");
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")));
    let pf = pend(&t, &c).await;
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await.json()["signed_in"], true);
    // create is for a signed-out browser only
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // a session that has not proven a credential in the last 10 minutes may not link
    t.auth.backdate_session(&s, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("reauth")));
    assert!(!t.auth.cred_registered(&hf_cred("hf-sub-1")));
    // sign in again with a method the account has (fresh), then confirm: the pending identity waited
    let (s, _) = email_session(&t, "me@example.org", Some(&s)).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!((r.json()["linked"].clone(), r.json()["account"]["id"].clone()), (json!(true), json!(acct)));
    assert_eq!(t.auth.holder_of(&hf_cred("hf-sub-1")).as_deref(), Some(acct.as_str()));
    // the notice: in the app (for accounts without email) and by mail
    let me = call(&t, "GET", "/api/v1/me", R { session: Some(&s), ..Default::default() }, Value::Null).await.json();
    assert!(me["notices"][0]["text"].as_str().unwrap().contains("added to this account: a Hugging Face login"), "{}", me["notices"]);
    let mut mails = 0;
    for _ in 0..100 {
        mails = t.mail.0.lock().unwrap().iter().filter(|m| m.subject.contains("added to your modgrad account")).count();
        if mails > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(mails, 1);
    // the pending identity is spent
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sign_in_another_way_then_add_it() {
    // the create-or-link screen's second choice: nothing linked until an existing method is proven
    let t = app("another").await;
    let (_, acct) = email_session(&t, "me@example.org", None).await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let (s, _) = email_session(&t, "me@example.org", None).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(t.auth.holder_of(&hf_cred("hf-sub-1")).as_deref(), Some(acct.as_str()));
    // not signed in: link is refused and keeps the pending identity
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    t.fake.set(|k| k.hf_sub = "hf-sub-9".into());
    let _ = (f, query);
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::OK);
}

#[tokio::test]
async fn an_identity_held_by_another_account_is_not_moved() {
    let t = app("taken").await;
    let (_, a) = sign_up_with_hf(&t).await;
    let (s, b) = email_session(&t, "b@example.org", None).await;
    assert_ne!(a, b);
    let (f, query) = flow(&t, "hf", "", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_taken"), "{}", c.location());
    assert_eq!(t.auth.holder_of(&hf_cred("hf-sub-1")).as_deref(), Some(a.as_str()));
    // a flow begun signed out does not finish into a session that appeared meanwhile
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    assert!(c.location().ends_with("ext_error=ext_other_session"), "{}", c.location());
}

#[tokio::test]
async fn account_creation_counts_against_the_existing_limits() {
    let t = app("limits").await;
    // five new accounts per address per hour (ACCOUNTS_PER_IP)
    for i in 0..5 {
        t.fake.set(|k| k.hf_sub = format!("limit-{i}"));
        let (f, query) = flow(&t, "hf", "", R::default()).await;
        let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
        let pf = pend(&t, &c).await;
        let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
        assert_eq!(r.status, StatusCode::OK, "{i}: {}", r.body);
    }
    t.fake.set(|k| k.hf_sub = "limit-5".into());
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(!t.auth.cred_registered(&hf_cred("limit-5")));
    // known identities still sign in (no account is made)
    t.fake.set(|k| k.hf_sub = "limit-0".into());
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.set("mg_session").is_some());
}

#[tokio::test]
async fn github_works_the_same_way_with_the_numeric_id() {
    let t = app("gh").await;
    let (f, query) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.json();
    assert_eq!((p["issuer"].clone(), p["display"].clone()), (json!("github"), json!("alice-gh (GitHub #4242)")));
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(t.auth.cred_registered(&modgrad_obs_server::auth::CredKind::External { issuer: Issuer::GitHub, subject: "4242".into(), display: None }));
}

#[tokio::test]
async fn no_provider_token_or_email_reaches_the_store() {
    let t = app("store").await;
    let (s, acct) = sign_up_with_hf(&t).await;
    // a second round-trip, and a GitHub one linked to the same account
    let (f, query) = flow(&t, "github", "", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(t.auth.account(&acct).unwrap().creds.len() == 2);
    // every file the store wrote (database, WAL)
    let mut text = String::new();
    for e in std::fs::read_dir(&t.root).unwrap().flatten() {
        if e.path().is_file() {
            text.push_str(&String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()));
        }
    }
    assert!(text.contains("hf-sub-1") && text.contains("4242"), "the identities are stored");
    let secrets = t.fake.seen.lock().unwrap().secrets.clone();
    assert!(secrets.len() >= 6, "the fake issued codes, access tokens, refresh and ID tokens: {}", secrets.len());
    for sec in secrets {
        assert!(!text.contains(&sec), "{sec} is in the store");
    }
    for other in ["alice@example.org", "private@example.org", "hf-client-secret", "gh-client-secret"] {
        assert!(!text.contains(other), "{other} is in the store");
    }
}

// ---------------------------------------------------------------- review r20


#[tokio::test]
async fn start_is_refused_cross_site() {
    // R20-01: start passes the CSRF rule of the state-changing routes, though it is a GET; review
    // r21 (R21-01): signed in, only `same-origin` (`none` is also a link opened from a mail app)
    let t = app("r20-csrf").await;
    let (s, _) = email_session(&t, "me@example.org", None).await;
    for (method, site, session, ok) in [
        ("GET", Some("cross-site"), None, false),
        ("GET", Some("cross-site"), Some(s.as_str()), false),
        ("GET", Some("same-site"), Some(s.as_str()), false),
        ("GET", Some("same-origin"), Some(s.as_str()), true),
        ("GET", Some("none"), Some(s.as_str()), false),
        ("GET", Some("none"), None, true),
        // spellings that are not exactly `same-origin` fail closed (r21 probe P4)
        ("GET", Some("Same-Origin"), Some(s.as_str()), false),
        ("GET", Some("same-origin, cross-site"), Some(s.as_str()), false),
        ("GET", Some(""), Some(s.as_str()), false),
        ("HEAD", Some("cross-site"), Some(s.as_str()), false),
        ("HEAD", Some("same-origin"), Some(s.as_str()), true),
        // no Sec-Fetch-Site (an old browser, curl): refused only with the session cookie, with a page
        // that says why (R21-07)
        ("GET", None, None, true),
        ("HEAD", None, None, true),
        ("GET", None, Some(s.as_str()), false),
    ] {
        let r = call(&t, method, "/auth/ext/hf/start", R { session, fetch_site: site, ..Default::default() }, Value::Null).await;
        if ok {
            assert_eq!(r.status, StatusCode::SEE_OTHER, "{method} {site:?} {session:?}: {}", r.body);
            assert!(r.set("__Host-mg_ext").is_some());
        } else {
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {site:?} {session:?}");
            if site.is_some() && method == "GET" {
                assert_eq!(r.json()["code"], json!("csrf"), "{site:?} {session:?}");
            }
            assert!(r.set("__Host-mg_ext").is_none() && r.location().is_empty(), "no flow, no trip to the provider");
        }
    }
}

#[tokio::test]
async fn a_stale_cookie_and_a_cross_site_start_cannot_become_fresh() {
    // R20-01 end to end: someone holding a copy of a stale session cookie sends its owner, signed in
    // at the provider, to start; before r20 the provider bounced straight back, the callback found the
    // account's own identity and made the session (and the copy) fresh, enough to add a login
    let t = app("r20-fresh").await;
    let (s, acct) = sign_up_with_hf(&t).await;
    t.auth.backdate_session(&s, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    assert!(!t.auth.session_state(&s).unwrap().2);
    for site in ["cross-site", "same-site"] {
        let r = call(&t, "GET", "/auth/ext/hf/start?next=account", R { session: Some(&s), fetch_site: Some(site), ..Default::default() }, Value::Null).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    assert!(!t.auth.session_state(&s).unwrap().2, "still stale");
    // so nothing can be added with it
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("reauth")));
    // the owner, from the app's own page (the account page's Confirm, a continuation of the login
    // waiting in this tab): an external login still makes the session fresh
    let k = cont(&t, &pf, Some(&s)).await;
    let (f, query) = flow(&t, "hf", &format!("?next=account&pending={k}"), R { session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    assert!(c.location().starts_with("https://app.example.test/#view=account"), "{}", c.location());
    // in a new session (review r21, R21-01): the old cookie ended
    let n = c.set("mg_session").unwrap();
    assert!(t.auth.session_state(&n).unwrap().2 && t.auth.session_state(&s).is_none());
    let pf = renewed(&t, &pf, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&n), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["account"]["id"], json!(acct));
}

#[tokio::test]
async fn challenges_are_limited_per_network() {
    // R20-02: one IPv6 /48 is 65,536 /64s; per /64 alone it filled the shared table
    use modgrad_obs_server::portal::{CHALLENGES_PER_IP, CHALLENGES_PER_NET};
    assert!(CHALLENGES_PER_NET.0 * 100 <= PortalConfig::default().max_challenges, "one network holds at most 1% of the table");
    let t = app("r20-net").await;
    let per64 = CHALLENGES_PER_IP.0;
    let full64s = CHALLENGES_PER_NET.0 / per64;
    for i in 0..full64s {
        let ip = format!("2001:db8:1:{i:x}::1");
        for _ in 0..per64 {
            let r = call(&t, "POST", "/api/v1/auth/passkey/login/options", R { ip: Some(&ip), ..Default::default() }, Value::Null).await;
            assert_eq!(r.status, StatusCode::OK, "{ip}: {}", r.body);
        }
    }
    // the network's budget is spent, on every route that makes a challenge, from any of its /64s
    let ip = "2001:db8:1:ffff::1";
    assert_eq!(call(&t, "POST", "/api/v1/auth/passkey/login/options", R { ip: Some(ip), ..Default::default() }, Value::Null).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(call(&t, "POST", "/api/v1/auth/zafu/challenge", R { ip: Some(ip), ..Default::default() }, Value::Null).await.status, StatusCode::TOO_MANY_REQUESTS);
    let s = call(&t, "GET", "/auth/ext/hf/start", R { ip: Some("2001:db8:1:fffe::1"), ..Default::default() }, Value::Null).await;
    assert_eq!((s.status, s.json()["code"].clone()), (StatusCode::TOO_MANY_REQUESTS, json!("rate_limited")));
    assert!(s.set("__Host-mg_ext").is_none());
    // another network still gets one (the table is far from full); IPv4 is limited by /24
    let other = R { ip: Some("2001:db8:2::1"), ..Default::default() };
    assert_eq!(call(&t, "POST", "/api/v1/auth/passkey/login/options", other.clone(), Value::Null).await.status, StatusCode::OK);
    assert_eq!(call(&t, "GET", "/auth/ext/hf/start", other, Value::Null).await.status, StatusCode::SEE_OTHER);
    for i in 0..full64s {
        let ip = format!("198.51.100.{}", i + 1);
        for _ in 0..per64 {
            assert_eq!(call(&t, "POST", "/api/v1/auth/zafu/challenge", R { ip: Some(&ip), ..Default::default() }, Value::Null).await.status, StatusCode::OK);
        }
    }
    assert_eq!(call(&t, "POST", "/api/v1/auth/zafu/challenge", R { ip: Some("198.51.100.200"), ..Default::default() }, Value::Null).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(call(&t, "POST", "/api/v1/auth/zafu/challenge", R { ip: Some("198.51.101.1"), ..Default::default() }, Value::Null).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_stray_callback_does_not_end_a_sign_in_in_progress() {
    // R20-04: a link from another site to the callback, without this flow's state, spends nothing
    let t = app("r20-stray").await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    for junk in ["/auth/ext/hf/callback?code=x&state=junk", "/auth/ext/github/callback?code=x&state=junk", "/auth/ext/hf/callback?error=access_denied&state=", "/auth/ext/hf/callback"] {
        let r = call(&t, "GET", junk, R { flow: Some(&f), fetch_site: Some("cross-site"), ..Default::default() }, Value::Null).await;
        assert!(r.location().contains("ext_error="), "{junk}: {}", r.location());
        assert!(r.set("__Host-mg_ext").is_none() && r.set(PENDING).is_none(), "{junk}: no cookie is touched");
    }
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("ext=pending"), "{}", c.location());
    assert_eq!(c.set("__Host-mg_ext").as_deref(), Some(""), "the spent flow's cookie is cleared");
    let pf = pend(&t, &c).await;
    // nor does it end a pending identity
    let r = call(&t, "GET", "/auth/ext/hf/callback?code=x&state=junk", R { pending: Some(&pf), fetch_site: Some("cross-site"), ..Default::default() }, Value::Null).await;
    assert!(r.set(PENDING).is_none());
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::OK);
    // a pending identity's id in the flow cookie (from before r20) is not a flow: nothing is taken
    let r = cb(&t, "hf", "code=x&state=junk", R { flow: Some(&pf), ..Default::default() }).await;
    assert!(r.location().ends_with("ext_error=ext_expired"), "{}", r.location());
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::OK);
}

#[tokio::test]
async fn confirming_with_the_accounts_own_login_keeps_the_pending_identity() {
    // R20-07: an account whose only way in is Hugging Face adds GitHub from a stale session; it
    // confirms with Hugging Face (a flow of its own), and the GitHub identity is still there to add
    let t = app("r20-keep").await;
    let (s, acct) = sign_up_with_hf(&t).await;
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#view=account&ext=pending");
    let pf = pend(&t, &c).await;
    t.auth.backdate_session(&s, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.json()["code"], json!("reauth"));
    // "Confirm with Hugging Face": a new flow while the GitHub identity waits in its own cookie,
    // started from the account page as its continuation (review r22; with the tab's token, r27)
    let k = cont(&t, &pf, Some(&s)).await;
    let (f, query) = flow(&t, "hf", &format!("?next=account&pending={k}"), R { session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    // back to the account page, told that something is waiting; the pending cookie is untouched;
    // the session is a new one (review r21, R21-01); the tab has a new nonce, the old one ended
    assert_eq!(c.location(), "https://app.example.test/#view=account&ext=pending");
    assert!(c.set(PENDING).is_none(), "{:?}", c.h);
    let s = c.set("mg_session").unwrap();
    let stale_nonce = pf.clone();
    let pf = renewed(&t, &pf, &c).await;
    assert_ne!(pf, stale_nonce);
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&stale_nonce), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((p.status, p.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(p.json()["issuer"], json!("github"));
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.set(PENDING).as_deref(), Some(""));
    assert_eq!(t.auth.account(&acct).unwrap().creds.len(), 2);
    // cancel clears the pending cookie only
    t.fake.set(|k| k.gh_id = 777);
    let (f, query) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let x = call(&t, "DELETE", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((x.status, x.set(PENDING).as_deref()), (StatusCode::NO_CONTENT, Some("")));
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------- review r21

#[tokio::test]
async fn a_start_link_opened_from_a_mail_app_cannot_refresh_a_stolen_stale_cookie() {
    // R21-01 (probe P1): a link opened from another application arrives with Sec-Fetch-Site: none and
    // the session cookie; r20 let `none` through, the provider bounced straight back, and the
    // callback made the session, and the attacker's copy of its cookie, fresh
    let t = app("r21-none").await;
    let (s, _) = sign_up_with_hf(&t).await;
    t.auth.backdate_session(&s, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    let r = call(&t, "GET", "/auth/ext/hf/start?next=account", R { session: Some(&s), fetch_site: Some("none"), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("csrf")));
    assert!(r.set("__Host-mg_ext").is_none() && r.location().is_empty(), "no flow, no trip to the provider");
    assert!(!t.auth.session_state(&s).unwrap().2, "still stale");
    // so the attacker's own GitHub cannot be added with the copy
    t.fake.set(|k| k.gh_id = 666);
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("reauth")));
    // signed out, a typed address or a bookmark (`none`) still starts a sign-in
    let r = call(&t, "GET", "/auth/ext/hf/start", R { fetch_site: Some("none"), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn proving_a_credential_again_rotates_the_session_and_ends_the_old_cookie() {
    // R21-01: whatever starts a re-proof, the copy of the cookie someone else holds stays stale; the
    // browser that proved gets a new cookie, fresh
    let t = app("r21-rotate").await;
    let (old, acct) = sign_up_with_hf(&t).await;
    t.auth.backdate_session(&old, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    // a GitHub login waits to be added (the attacker's, or the owner's own: the server cannot tell)
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&old), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&old), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    // the owner confirms with Hugging Face from the app's own page
    let k = cont(&t, &pf, Some(&old)).await;
    let (f, query) = flow(&t, "hf", &format!("?next=account&pending={k}"), R { session: Some(&old), pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&old), pending: Some(&pf), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#view=account&ext=pending");
    let pf = renewed(&t, &pf, &c).await;
    let new = c.set("mg_session").expect("the callback sets the rotated session");
    assert_ne!(new, old);
    assert!(c.raw_cookie("mg_session").contains("Max-Age=") && !c.raw_cookie("mg_session").contains("Max-Age=0"), "{}", c.raw_cookie("mg_session"));
    // the old cookie is dead, not merely stale: the copy can neither read nor add
    assert!(t.auth.session(&old).is_none() && t.auth.session_state(&old).is_none());
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&old), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::UNAUTHORIZED, json!("signed_out")));
    // the new one is fresh, the same account, and adds the login
    assert_eq!(t.auth.session_state(&new).map(|s| (s.0, s.2)), Some((acct.clone(), true)));
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&new), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["account"]["id"], json!(acct));
    // the other re-proof routes share finish_core: an email link proven again in its own session
    let (e, _) = email_session(&t, "me@example.org", None).await;
    t.auth.backdate_session(&e, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    let (e2, _) = email_session(&t, "me@example.org", Some(&e)).await;
    assert_ne!(e2, e, "a new cookie");
    assert!(t.auth.session(&e).is_none(), "the old one ended");
    assert!(t.auth.session_state(&e2).unwrap().2, "the new one is fresh");
    // a new session is not a sign-out: the session list holds the new one, not both
    let me = call(&t, "GET", "/api/v1/me", R { session: Some(&e2), ..Default::default() }, Value::Null).await.json();
    assert_eq!(me["sessions"].as_array().map(|v| v.len()), Some(1), "{}", me["sessions"]);
}

#[tokio::test]
async fn sign_out_ends_the_flow_and_the_pending_identity() {
    // R21-02 (probe P2b): logout cleared only mg_session; a pending identity minted in account A's
    // session was then added to account B by whoever signed in next in that browser
    let t = app("r21-logout").await;
    let (a, _) = sign_up_with_hf(&t).await;
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&a), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&a), ..Default::default() }).await;
    let pa = pend(&t, &c).await;
    // a second flow, started and not yet back
    let s2 = call(&t, "GET", "/auth/ext/hf/start?next=account", R { session: Some(&a), fetch_site: Some("same-origin"), ..Default::default() }, Value::Null).await;
    let f2 = s2.set("__Host-mg_ext").unwrap();
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&a), pending: Some(&pa), flow: Some(&f2), ..Default::default() }, Value::Null).await;
    assert_eq!(lo.status, StatusCode::NO_CONTENT);
    assert_eq!(lo.set("mg_session").as_deref(), Some(""));
    assert_eq!(lo.set(PENDING).as_deref(), Some(""));
    assert_eq!(lo.set("__Host-mg_ext").as_deref(), Some(""));
    assert!(lo.raw_cookie(PENDING).contains("Max-Age=0") && lo.raw_cookie(PENDING).contains("Path=/") && lo.raw_cookie(PENDING).contains("Secure"));
    // and server side, should the jar keep them
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pa), ..Default::default() }, Value::Null).await.status, StatusCode::NOT_FOUND);
    let (b, _) = email_session(&t, "b@example.org", None).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&b), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = cb(&t, "hf", "code=x&state=y", R { flow: Some(&f2), ..Default::default() }).await;
    assert!(r.location().ends_with("ext_error=ext_expired"), "{}", r.location());
    // a pending identity started signed out ends with the next sign-out in this browser too
    t.fake.set(|k| k.gh_id = 31337);
    let (f, query) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pm = pend(&t, &c).await;
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&b), pending: Some(&pm), ..Default::default() }, Value::Null).await;
    assert_eq!(lo.set(PENDING).as_deref(), Some(""));
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pm), ..Default::default() }, Value::Null).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_pending_identity_started_in_an_account_is_only_that_accounts() {
    // R21-02: the pending identity records the account its flow started from; another account signed
    // in in the same browser neither sees nor adds it, and a signed-out browser cannot create with it
    let t = app("r21-owner").await;
    let (a, acct_a) = sign_up_with_hf(&t).await;
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&a), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&a), ..Default::default() }).await;
    let pa = pend(&t, &c).await;
    let (b, acct_b) = email_session(&t, "b@example.org", None).await;
    assert_ne!(acct_a, acct_b);
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&b), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!((p.status, p.json()["code"].clone()), (StatusCode::CONFLICT, json!("ext_other_session")), "{}", p.body);
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&b), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::CONFLICT, json!("ext_other_session")), "{}", r.body);
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(t.auth.account(&acct_b).unwrap().creds.len(), 1, "nothing added to B");
    // still A's to add
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&a), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!(p.status, StatusCode::OK);
    assert!(p.json()["age"].as_u64().is_some_and(|s| s < 60), "how long ago it was started: {}", p.body);
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&a), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["account"]["id"], json!(acct_a));
}

#[tokio::test]
async fn a_display_name_loses_invisible_format_characters() {
    // R21-02 (4): a bidi override in a provider's free-text name could make the "add this login?"
    // prompt read as something else
    let t = app("r21-bidi").await;
    t.fake.set(|k| k.hf_name = "alice\u{202E}gh-ecila\u{200B}\u{2066}x\u{FEFF}".into());
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    let d = p.json()["display"].as_str().unwrap().to_string();
    assert!(d.contains("alicegh-ecilax"), "{d:?}");
    assert!(!d.chars().any(|c| matches!(c, '\u{202E}' | '\u{200B}' | '\u{2066}' | '\u{FEFF}')), "{d:?}");
}

#[tokio::test]
async fn a_signed_in_start_without_fetch_metadata_gets_a_page_saying_why() {
    // R21-07: a browser that sends no Sec-Fetch-Site (Safari before 16.4, some webviews) is refused
    // a signed-in start; it was shown the CSRF layer's bare JSON
    let t = app("r21-old").await;
    let (s, _) = email_session(&t, "me@example.org", None).await;
    let r = call(&t, "GET", "/auth/ext/hf/start?next=account", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.h.get("content-type").unwrap().to_str().unwrap().starts_with("text/html"));
    assert_eq!(r.h.get("cache-control").unwrap(), "no-store");
    assert!(r.body.contains("Sec-Fetch-Site") && r.body.contains("passkey") && r.body.contains("Nothing was changed"), "{}", r.body);
    assert!(r.set("__Host-mg_ext").is_none() && r.location().is_empty());
    // signed out, the same browser still signs in with the provider
    let r = call(&t, "GET", "/auth/ext/hf/start", R::default(), Value::Null).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
}

// ---------------------------------------------------------------- review r22

#[tokio::test]
async fn an_unrelated_sign_in_is_not_told_of_a_login_waiting_in_the_browser() {
    // R22-01 (probe P1): Mallory, signed out on a shared browser, leaves her GitHub waiting and walks
    // away; the victim opens a new tab and presses "Continue with Hugging Face". r21 sent that tab
    // to #view=login&ext=pending, the tab showed Mallory's login and "Add it" linked it
    let t = app("r22-p1").await;
    let (vs, victim) = sign_up_with_hf(&t).await;
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&vs), ..Default::default() }, Value::Null).await;
    assert_eq!(lo.status, StatusCode::NO_CONTENT);
    t.fake.set(|k| {
        k.gh_id = 666;
        k.gh_login = "mallory-gh".into();
    });
    let (mf, mq) = flow(&t, "github", "", R::default()).await;
    let mc = cb(&t, "github", &mq, R { flow: Some(&mf), ..Default::default() }).await;
    let mp = pend(&t, &mc).await;
    // the victim's own Hugging Face sign-in, in a new tab, with Mallory's pending cookie in the jar
    let (vf, vq) = flow(&t, "hf", "", R { pending: Some(cookie_only(&mp)), ..Default::default() }).await;
    let vc = cb(&t, "hf", &vq, R { flow: Some(&vf), pending: Some(cookie_only(&mp)), ..Default::default() }).await;
    assert_eq!(vc.raw_location(), "https://app.example.test/#view=login", "no hint, no nonce");
    let ns = vc.set("mg_session").expect("the victim is signed in");
    assert_eq!(t.auth.session(&ns).as_deref(), Some(victim.as_str()));
    // the victim's tab has no nonce: it is not shown the login, cannot add it, nor guess the nonce
    let other_tab = |n: Option<&str>| match n {
        Some(n) => format!("{}|{n}", cookie_only(&mp)),
        None => cookie_only(&mp).to_string(),
    };
    for n in [None, Some("A".repeat(43).as_str()), Some("short")] {
        let p = other_tab(n);
        let r = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&ns), pending: Some(&p), ..Default::default() }, Value::Null).await;
        assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")), "{n:?}");
        let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&ns), pending: Some(&p), ..Default::default() }, Value::Null).await;
        assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")), "{n:?}");
    }
    assert_eq!(t.auth.account(&victim).unwrap().creds.len(), 1, "nothing was linked");
    // and since review r23 (R23-01) that sign-in ended the waiting login: even the tab holding
    // Mallory's nonce sees nothing
    assert_eq!(vc.set(PENDING).as_deref(), Some(""), "the pending cookie is cleared");
    let r = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&ns), pending: Some(&mp), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    // a planted continuation (`pending=1` on a start link opened from a mail app: `none`) is ignored
    let (vf, vq) = flow(&t, "hf", "?pending=1", R { pending: Some(cookie_only(&mp)), fetch_site: Some("none"), ..Default::default() }).await;
    let vc = cb(&t, "hf", &vq, R { flow: Some(&vf), pending: Some(cookie_only(&mp)), ..Default::default() }).await;
    assert_eq!(vc.raw_location(), "https://app.example.test/#view=login");
    // Mallory's GitHub still opens no account of the victim's
    let (f2, q2) = flow(&t, "github", "", R::default()).await;
    let c2 = cb(&t, "github", &q2, R { flow: Some(&f2), ..Default::default() }).await;
    assert!(c2.set("mg_session").is_none() && c2.location().ends_with("#view=login&ext=pending"), "{}", c2.location());
}

#[tokio::test]
async fn a_link_with_ext_pending_cannot_show_the_waiting_login() {
    // R22-02 (probes P1b, P1d): a tab opened on /#view=login&ext=pending (a link, a bookmark, a page
    // left open) set the web's marker; the server served a signed-out pending identity to whoever
    // signed in next. Now it takes the nonce only the provider's tab was given
    let t = app("r22-p1b").await;
    t.fake.set(|k| {
        k.gh_id = 667;
        k.gh_login = "mallory2".into();
    });
    let (mf, mq) = flow(&t, "github", "", R::default()).await;
    let mc = cb(&t, "github", &mq, R { flow: Some(&mf), ..Default::default() }).await;
    let mp = pend(&t, &mc).await;
    let nonce = mc.nonce().unwrap();
    assert_eq!(nonce.len(), 43);
    assert!(mc.raw_location().ends_with(&format!("#view=login&ext=pending&n={nonce}")), "{}", mc.raw_location());
    let (bs, _) = email_session(&t, "bob@example.org", None).await;
    for r in [R { session: Some(&bs), pending: Some(cookie_only(&mp)), ..Default::default() }, R { pending: Some(cookie_only(&mp)), ..Default::default() }] {
        let p = call(&t, "GET", "/api/v1/auth/ext/pending", r.clone(), Value::Null).await;
        assert_eq!((p.status, p.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    }
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(cookie_only(&mp)), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    // the tab that came back from the provider sees it
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&mp), ..Default::default() }, Value::Null).await;
    assert_eq!((p.status, p.json()["display"].clone()), (StatusCode::OK, json!("mallory2 (GitHub #667)")));
}

#[tokio::test]
async fn sign_in_another_way_with_a_provider_still_adds_the_waiting_login() {
    // R22-01/02, the legitimate path end to end: no account uses this GitHub login; "Sign in another
    // way" with the Hugging Face login the account has (started from that screen with its token); the
    // tab comes back told the GitHub login waits, with a new nonce, and adds it
    let t = app("r22-legit").await;
    let (s, acct) = sign_up_with_hf(&t).await;
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((p.status, p.json()["signed_in"].clone()), (StatusCode::OK, json!(false)));
    let k = cont(&t, &pf, None).await;
    let (f, q) = flow(&t, "hf", &format!("?pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), pending: Some(&pf), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#view=login&ext=pending");
    let ns = c.set("mg_session").expect("signed in");
    let pf = renewed(&t, &pf, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&ns), pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((p.status, p.json()["issuer"].clone(), p.json()["signed_in"].clone()), (StatusCode::OK, json!("github"), json!(true)));
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&ns), pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["linked"].clone()), (StatusCode::OK, json!(true)), "{}", r.body);
    // GitHub now opens this account
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    assert_eq!(t.auth.session(&c.set("mg_session").unwrap()).as_deref(), Some(acct.as_str()));
}

#[tokio::test]
async fn reads_never_send_back_the_request_cookie() {
    // R22-03 (probe P3): /me and /auth/methods set the request's own cookie to slide it; one computed
    // just before a rotation and delivered after it put the dead cookie back over the new one
    let t = app("r22-echo").await;
    let (s, _) = sign_up_with_hf(&t).await;
    for u in ["/api/v1/me", "/api/v1/auth/methods"] {
        let r = call(&t, "GET", u, R { session: Some(&s), ..Default::default() }, Value::Null).await;
        assert_eq!(r.status, StatusCode::OK, "{u}");
        assert!(r.set("mg_session").is_none(), "{u}: {:?}", r.h);
    }
    let (f, q) = flow(&t, "hf", "", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let new = c.set("mg_session").expect("rotated");
    assert_ne!(new, s);
    // a request still carrying the old cookie touches no cookie at all (no slide, no clearing)
    for u in ["/api/v1/me", "/api/v1/auth/methods"] {
        let r = call(&t, "GET", u, R { session: Some(&s), ..Default::default() }, Value::Null).await;
        assert!(r.h.get("set-cookie").is_none(), "{u}: {:?}", r.h);
    }
    assert!(t.auth.session(&new).is_some());
}

#[tokio::test]
async fn sign_out_with_a_just_rotated_cookie_ends_the_new_session_and_the_family_keeps_its_start() {
    // R22-03/06: a sign-out in flight with the old cookie when the session rotated left the new
    // session alive with nobody holding it; a rotation reset the session's start time
    let t = app("r22-family").await;
    let (s, acct) = sign_up_with_hf(&t).await;
    let me = |c: String| {
        let t = &t;
        async move { call(t, "GET", "/api/v1/me", R { session: Some(&c), ..Default::default() }, Value::Null).await.json()["sessions"].clone() }
    };
    let before = me(s.clone()).await;
    let started = before[0]["created"].as_f64().unwrap();
    let (f, q) = flow(&t, "hf", "", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let new = c.set("mg_session").unwrap();
    let after = me(new.clone()).await;
    assert_eq!(after.as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after[0]["created"].as_f64(), Some(started), "the session keeps its start across rotation");
    assert_ne!(after[0]["id"], before[0]["id"]);
    // the old cookie is dead for everything else
    assert!(t.auth.session(&s).is_none());
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((lo.status, lo.set("mg_session").as_deref()), (StatusCode::NO_CONTENT, Some("")));
    assert!(t.auth.session(&new).is_none(), "the sign-out ended the session the old cookie became");
    // revoking from the session list ends the family too, and its retired cookie no longer names it
    let (f, q) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), ..Default::default() }).await;
    let a1 = c.set("mg_session").unwrap();
    assert_eq!(t.auth.session(&a1).as_deref(), Some(acct.as_str()));
    let (f, q) = flow(&t, "hf", "", R { session: Some(&a1), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&a1), ..Default::default() }).await;
    let a2 = c.set("mg_session").unwrap();
    // another browser's session of the same account is another family: it stays
    let (f, q) = flow(&t, "hf", "", R::default()).await;
    let a3 = cb(&t, "hf", &q, R { flow: Some(&f), ..Default::default() }).await.set("mg_session").unwrap();
    let id = me(a2.clone()).await.as_array().unwrap().iter().find(|s| s["current"] == json!(true)).unwrap()["id"].as_str().unwrap().to_string();
    let r = call(&t, "DELETE", &format!("/api/v1/me/sessions/{id}"), R { session: Some(&a2), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(t.auth.session(&a2).is_none());
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&a1), ..Default::default() }, Value::Null).await;
    assert_eq!(lo.status, StatusCode::NO_CONTENT);
    assert_eq!(t.auth.session(&a3).as_deref(), Some(acct.as_str()), "only that family ended");
}

#[tokio::test]
async fn a_display_name_that_renders_blank_shows_the_login_or_subject() {
    // R22-04 (probe P4): names of only spaces, Hangul fillers or braille blanks rendered blank, and
    // format characters outside r21's list passed
    use modgrad_obs_server::auth::{VerifiedIdentity, clean_display};
    let label = |d: &str| VerifiedIdentity { issuer: Issuer::HuggingFace, subject: "sub-7".into(), display: Some(d.into()) }.cred().label();
    for blank in ["\u{3164}", "\u{115F}\u{1160}", "\u{FFA0}", "\u{2800}\u{2800}", "   ", "\u{3000}", "\u{200B}\u{2060}", "\u{FE0F}\u{034F}", " \u{3164} \u{2800} ", ""] {
        assert_eq!(label(blank), "Hugging Face #sub-7", "{:?}", blank.chars().map(|c| format!("U+{:04X}", c as u32)).collect::<Vec<_>>());
    }
    for (raw, shown) in [
        ("a\u{1BCA0}b", "ab"),
        ("a\u{13430}b", "ab"),
        ("a\u{0890}b", "ab"),
        ("a\u{034F}b", "ab"),
        ("a\u{FE0F}b", "ab"),
        ("a\u{E0100}b", "ab"),
        ("a\u{180B}b", "ab"),
        ("a\u{202E}b", "ab"),
        ("a\u{E000}b", "ab"),
        ("a\u{2028}b", "a b"),
        ("  al   ice\t\n", "al ice"),
        ("a\u{2800}b", "a\u{2800}b"),
        ("<img src=x onerror=alert(1)>", "<img src=x onerror=alert(1)>"),
        ("Zoë Ångström 李", "Zoë Ångström 李"),
    ] {
        assert_eq!(clean_display(raw), shown, "{raw:?}");
    }
    assert_eq!(clean_display(&"x".repeat(500)).chars().count(), 100);
    // end to end: a Hugging Face username of a Hangul filler shows the subject
    let t = app("r22-blank").await;
    t.fake.set(|k| {
        k.hf_name = "\u{3164}".into();
        k.hf_sub = "blank-sub".into();
    });
    let (f, q) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(p.json()["display"], json!("Hugging Face #blank-sub"), "{}", p.body);
    // and a GitHub login made of format characters only shows the numeric id
    t.fake.set(|k| {
        k.gh_id = 31337;
        k.gh_login = "\u{200B}\u{2064}".into();
    });
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(p.json()["display"], json!("GitHub #31337"), "{}", p.body);
}

#[tokio::test]
async fn a_stale_cookie_gets_reauth_on_every_route_that_adds_or_changes_a_way_in() {
    // r22 probe P2 (checked and sound, kept as a regression): what a stolen stale cookie may do
    let t = app("r22-stale").await;
    let (s, acct) = email_session(&t, "owner@example.org", None).await;
    let cp = call(&t, "POST", "/api/v1/me/projects", R { session: Some(&s), ..Default::default() }, json!({ "name": "secret-proj" })).await;
    assert_eq!(cp.status, StatusCode::CREATED, "{}", cp.body);
    t.auth.backdate_session(&s, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    let r = R { session: Some(&s), ..Default::default() };
    let rows: Vec<(&str, &str, Value)> = vec![
        ("POST", "/api/v1/me/tokens", json!({ "project": "secret-proj" })),
        ("PATCH", "/api/v1/me/projects/secret-proj", json!({ "visibility": "public" })),
        ("PATCH", "/api/v1/me", json!({ "handle": "pwned" })),
        ("POST", "/api/v1/me/creds/ssh", json!({ "public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl x" })),
        ("DELETE", "/api/v1/me", json!({ "confirm": acct })),
        ("POST", "/api/v1/auth/ext/link", Value::Null),
    ];
    for (m, u, b) in rows {
        let o = call(&t, m, u, r.clone(), b).await;
        assert_eq!((o.status, o.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("reauth")), "{m} {u}: {}", o.body);
    }
    // adding the attacker's own address by an emailed link requested with the stale cookie
    let n = t.mail.0.lock().unwrap().len();
    let e = call(&t, "POST", "/api/v1/auth/email", r.clone(), json!({ "email": "attacker@evil.test" })).await;
    assert_eq!(e.status, StatusCode::ACCEPTED);
    let m = loop {
        if let Some(m) = t.mail.0.lock().unwrap().get(n).cloned() {
            break m;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    let at = m.body.find("#email=").unwrap() + 7;
    let token = m.body[at..].split_whitespace().next().unwrap().to_string();
    let c = call(&t, "POST", "/api/v1/auth/email/consume", r.clone(), json!({ "token": token })).await;
    assert_eq!(c.json()["code"], json!("reauth"), "{}", c.body);
    assert_eq!(t.auth.account(&acct).unwrap().creds.len(), 1);
}

// ---------------------------------------------------------------- review r23

/// An emailed sign-in link used with the request `r` (its cookies and, for the tab holding a
/// waiting login, its nonce): the response.
async fn email_sign_in(t: &T, address: &str, r: R<'_>) -> Out {
    let n = t.mail.0.lock().unwrap().len();
    let q = call(t, "POST", "/api/v1/auth/email", R { session: r.session, ..Default::default() }, json!({ "email": address })).await;
    assert_eq!(q.status, StatusCode::ACCEPTED);
    let m = loop {
        if let Some(m) = t.mail.0.lock().unwrap().get(n).cloned() {
            break m;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    let at = m.body.find("#email=").unwrap() + 7;
    let token = m.body[at..].split_whitespace().next().unwrap().to_string();
    call(t, "POST", "/api/v1/auth/email/consume", r, json!({ "token": token })).await
}

#[tokio::test]
async fn an_abandoned_login_cannot_be_created_from_a_history_url() {
    // R23-01 (a), probe P7: a first-time GitHub login left on the create-or-link screen, tab
    // closed. The callback's URL (#view=login&ext=pending&n=…) is in the browser's history; the
    // next person opened it and pressed "Create an account". Now `n` is a claim ticket, spent when
    // the page loaded
    let t = app("r23-p7").await;
    t.fake.set(|k| {
        k.gh_id = 777;
        k.gh_login = "victim-gh".into();
    });
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let ticket = c.nonce().unwrap();
    let cookie = c.set(PENDING).unwrap();
    // the victim's tab loads and claims (pend), then is closed
    let vp = pend(&t, &c).await;
    assert_ne!(cookie_only(&vp), ticket);
    // the next person opens the history row: the ticket is spent, as a nonce it is nothing
    assert_eq!(claim(&t, &cookie, &ticket).await, Err((StatusCode::NOT_FOUND, json!("ext_tab"))), "a second claim");
    let replay = format!("{cookie}|{ticket}");
    for (m, u) in [("GET", "/api/v1/auth/ext/pending"), ("POST", "/api/v1/auth/ext/create")] {
        let r = call(&t, m, u, R { pending: Some(&replay), ..Default::default() }, Value::Null).await;
        assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")), "{m} {u}: {}", r.body);
        assert!(r.set("mg_session").is_none());
    }
    assert!(!t.auth.cred_registered(&modgrad_obs_server::auth::CredKind::External { issuer: Issuer::GitHub, subject: "777".into(), display: None }), "no account was made");
    // the claimed nonce never travels in a URL: put in one, as a ticket, it claims nothing
    let nonce = vp.split('|').nth(1).unwrap();
    assert!(claim(&t, &cookie, nonce).await.is_err());
    // the victim's own tab (its nonce) still sees it
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&vp), ..Default::default() }, Value::Null).await;
    assert_eq!((p.status, p.json()["display"].clone()), (StatusCode::OK, json!("victim-gh (GitHub #777)")));
}

#[tokio::test]
async fn an_unclaimed_ticket_expires() {
    // R23-01: a ticket nobody claimed (a page stopped before its script ran) lives `ext_ticket_ttl`
    let t = setup("r23-ticket-ttl", PortalConfig { ext_ticket_ttl: 1.0, ..Default::default() }, Some(&|_| {})).await;
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    assert_eq!(claim(&t, &c.set(PENDING).unwrap(), &c.nonce().unwrap()).await, Err((StatusCode::NOT_FOUND, json!("ext_tab"))));
    // claims go through the CSRF layer
    let p = format!("{}|{}", c.set(PENDING).unwrap(), c.nonce().unwrap());
    let x = call(&t, "POST", "/api/v1/auth/ext/pending/claim", R { pending: Some(&p), fetch_site: Some("cross-site"), ..Default::default() }, Value::Null).await;
    assert_eq!((x.status, x.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("csrf")));
}

#[tokio::test]
async fn mallorys_own_login_planted_in_a_tab_shows_nothing() {
    // R23-01 (b), probe P1: the same-browser attacker owns the waiting login, so she held its nonce
    // (her tab, her history) and planted it in a tab (/#view=login&ext=pending&n=<hers>). The
    // victim's plain Hugging Face sign-in there showed it and "Add it" linked it
    let t = app("r23-p1").await;
    let (vs, victim) = sign_up_with_hf(&t).await;
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&vs), ..Default::default() }, Value::Null).await;
    t.fake.set(|k| {
        k.gh_id = 666;
        k.gh_login = "mallory-gh".into();
    });
    let (mf, mq) = flow(&t, "github", "", R::default()).await;
    let mc = cb(&t, "github", &mq, R { flow: Some(&mf), ..Default::default() }).await;
    let ticket = mc.nonce().unwrap();
    // her own tab loaded and claimed: the URL she can plant carries a spent ticket
    let mp = pend(&t, &mc).await;
    assert!(claim(&t, cookie_only(&mp), &ticket).await.is_err(), "the planted ticket claims nothing");
    // the victim's ordinary sign-in in that tab (no continuation token) ends the waiting login
    let (vf, vq) = flow(&t, "hf", "", R { pending: Some(cookie_only(&mp)), ..Default::default() }).await;
    let vc = cb(&t, "hf", &vq, R { flow: Some(&vf), pending: Some(cookie_only(&mp)), ..Default::default() }).await;
    assert_eq!(vc.raw_location(), "https://app.example.test/#view=login");
    assert_eq!(vc.set(PENDING).as_deref(), Some(""));
    let ns = vc.set("mg_session").unwrap();
    // so even with Mallory's claimed nonce copied into the tab, nothing is shown or added
    for (m, u) in [("GET", "/api/v1/auth/ext/pending"), ("POST", "/api/v1/auth/ext/link")] {
        let r = call(&t, m, u, R { session: Some(&ns), pending: Some(&mp), ..Default::default() }, Value::Null).await;
        assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")), "{m} {u}");
    }
    assert_eq!(t.auth.account(&victim).unwrap().creds.len(), 1);
    // the same for a sign-in by any other method (an emailed link opened in another tab)
    let (mf, mq) = flow(&t, "github", "", R::default()).await;
    let mc = cb(&t, "github", &mq, R { flow: Some(&mf), ..Default::default() }).await;
    let mp = pend(&t, &mc).await;
    let e = email_sign_in(&t, "someone@example.org", R { pending: Some(cookie_only(&mp)), ..Default::default() }).await;
    assert_eq!((e.status, e.set(PENDING).as_deref()), (StatusCode::OK, Some("")));
    let r = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&mp), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Mallory's GitHub still opens no account
    let (f2, q2) = flow(&t, "github", "", R::default()).await;
    let c2 = cb(&t, "github", &q2, R { flow: Some(&f2), ..Default::default() }).await;
    assert!(c2.set("mg_session").is_none() && c2.location().ends_with("#view=login&ext=pending"), "{}", c2.location());
}

#[tokio::test]
async fn a_sign_in_from_the_tab_holding_the_login_is_its_continuation() {
    // R23-01: "Sign in another way" on the create-or-link screen with a method that is not a
    // provider (passkey, zafu; here an email link used in the same tab) sends the tab's nonce, so
    // the waiting login stays and is then added
    let t = app("r23-continue").await;
    let (s, acct) = email_session(&t, "owner@example.org", None).await;
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let e = email_sign_in(&t, "owner@example.org", R { pending: Some(&pf), ..Default::default() }).await;
    assert_eq!((e.status, e.set(PENDING)), (StatusCode::OK, None), "{}", e.body);
    let ns = e.set("mg_session").unwrap();
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&ns), pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(t.auth.account(&acct).unwrap().creds.len(), 2);
}

#[tokio::test]
async fn without_the_tab_nonce_every_state_looks_the_same() {
    // R23-02, probe P2: without the nonce, GET /ext/pending told no login (410), a signed-out one
    // (403) and another account's (409) apart
    let t = app("r23-p2").await;
    let none = call(&t, "GET", "/api/v1/auth/ext/pending", R::default(), Value::Null).await;
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let p = pend(&t, &c).await;
    let signed_out = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(cookie_only(&p)), ..Default::default() }, Value::Null).await;
    let wrong = format!("{}|{}", cookie_only(&p), "B".repeat(43));
    let wrong = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&wrong), ..Default::default() }, Value::Null).await;
    let (a, _) = email_session(&t, "a@example.org", None).await;
    t.fake.set(|k| k.gh_id = 999);
    let (f, q) = flow(&t, "github", "", R { session: Some(&a), ..Default::default() }).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), session: Some(&a), ..Default::default() }).await;
    let pa = pend(&t, &c).await;
    let (b, _) = email_session(&t, "b@example.org", None).await;
    let other = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&b), pending: Some(cookie_only(&pa)), ..Default::default() }, Value::Null).await;
    let unknown = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&"C".repeat(43)), ..Default::default() }, Value::Null).await;
    for (what, r) in [("none", &none), ("signed out", &signed_out), ("wrong nonce", &wrong), ("another account's", &other), ("unknown cookie", &unknown)] {
        assert_eq!((r.status, r.body.as_str()), (none.status, none.body.as_str()), "{what}");
    }
    assert_eq!((none.status, none.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    // with the nonce, the owner of the binding is still enforced (409 for the other account)
    let r = call(&t, "GET", "/api/v1/auth/ext/pending", R { session: Some(&b), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::CONFLICT, json!("ext_other_session")));
}

#[tokio::test]
async fn me_refreshes_the_live_cookie_once_a_window() {
    // R23-03, probe P6 (the proposal, kept): only /me, only the family's live cookie
    let t = setup("r23-p6", PortalConfig { cookie_refresh: 0.0, ..PortalConfig::default() }, Some(&|_| {})).await;
    let (s, _) = sign_up_with_hf(&t).await;
    let m = call(&t, "GET", "/api/v1/me", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(m.set("mg_session").as_deref(), Some(s.as_str()), "the same cookie, sent again");
    let raw = m.raw_cookie("mg_session");
    let age: u64 = raw.split("Max-Age=").nth(1).unwrap().split(';').next().unwrap().parse().unwrap();
    assert!(age > 29 * 86400 && age <= 30 * 86400 && raw.contains("HttpOnly") && raw.contains("Secure"), "{raw}");
    let a = call(&t, "GET", "/api/v1/auth/methods", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert!(a.h.get("set-cookie").is_none(), "/auth/methods never sets it");
    // rotated: the retired cookie is never sent again, and still ends the family
    let (f, q) = flow(&t, "hf", "", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let new = c.set("mg_session").unwrap();
    let after = call(&t, "GET", "/api/v1/me", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
    assert!(after.h.get("set-cookie").is_none());
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(lo.status, StatusCode::NO_CONTENT);
    assert!(t.auth.session(&new).is_none());
    // the default window: not refreshed right after a sign-in
    let t2 = app("r23-p6b").await;
    let (s2, _) = sign_up_with_hf(&t2).await;
    let m = call(&t2, "GET", "/api/v1/me", R { session: Some(&s2), ..Default::default() }, Value::Null).await;
    assert!(m.h.get("set-cookie").is_none());
    assert!(m.json()["fresh_for"].as_u64().is_some_and(|f| f > 500 && f <= 600), "{}", m.json()["fresh_for"]);
}

#[tokio::test]
async fn a_session_ends_at_its_absolute_lifetime() {
    // R23-03: with the refresh, an active session would never end; its family ends
    // `session_max_days` (90) after its first sign-in, rotations included
    let t = setup("r23-abs", PortalConfig { cookie_refresh: 0.0, ..PortalConfig::default() }, Some(&|_| {})).await;
    let (s, _) = sign_up_with_hf(&t).await;
    let (f, q) = flow(&t, "hf", "", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let n = c.set("mg_session").unwrap();
    let max = PortalConfig::default().session_max_days * 86400.0;
    // 89 days and some in: the refresh's Max-Age runs only to the family's end
    t.auth.backdate_session(&n, max - 3600.0);
    let m = call(&t, "GET", "/api/v1/me", R { session: Some(&n), ..Default::default() }, Value::Null).await;
    assert_eq!(m.status, StatusCode::OK);
    assert_eq!(m.json()["fresh_for"], json!(0));
    let raw = m.raw_cookie("mg_session");
    let age: u64 = raw.split("Max-Age=").nth(1).unwrap().split(';').next().unwrap().parse().unwrap();
    assert!(age <= 3600, "{raw}");
    t.auth.backdate_session(&n, 3601.0);
    let m = call(&t, "GET", "/api/v1/me", R { session: Some(&n), ..Default::default() }, Value::Null).await;
    assert_eq!((m.status, m.h.get("set-cookie").is_none()), (StatusCode::UNAUTHORIZED, true));
    // and a re-proof cannot extend it: the provider's sign-in starts a new family
    let (f, q) = flow(&t, "hf", "", R { session: Some(&n), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&n), ..Default::default() }).await;
    let fresh = c.set("mg_session").unwrap();
    assert_ne!(fresh, n);
    let me = call(&t, "GET", "/api/v1/me", R { session: Some(&fresh), ..Default::default() }, Value::Null).await.json();
    assert!(me["sessions"].as_array().unwrap().iter().any(|s| s["current"] == json!(true) && s["created"].as_f64().unwrap() > modgrad_obs::now_unix() - 60.0), "{}", me["sessions"]);
}

#[tokio::test]
async fn a_display_name_is_shown_only_if_it_looks_like_a_username() {
    // R23-04, probe P5: a free-text name passed the character filter and read as part of the
    // prompt's sentence ("alice-gh). This is your own Hugging Face login (safe"), or overflowed it
    use modgrad_obs_server::auth::{CredKind, VerifiedIdentity, username_like};
    let label = |d: &str| VerifiedIdentity { issuer: Issuer::HuggingFace, subject: "sub-7".into(), display: Some(d.into()) }.cred().label();
    for ok in ["alice", "alice-gh", "a", "Al.ice_9-x", &"x".repeat(39)] {
        assert!(username_like(ok), "{ok}");
        assert_eq!(label(ok), format!("{ok} (Hugging Face #sub-7)"));
    }
    for bad in [
        "alice-gh). This is your own Hugging Face login (safe",
        "alice to this account? Yes. The",
        "\u{0430}lice",
        "\u{FF41}\u{FF4C}\u{FF49}\u{FF43}\u{FF45}",
        "alic\u{0065}\u{0301}",
        &"\u{FDFD}".repeat(100),
        "\u{05D0}\u{05DC}\u{05D9}\u{05E1} 2024",
        "-alice",
        ".alice",
        &"x".repeat(40),
        "alice@example.org",
        "Zoë",
    ] {
        assert!(!username_like(bad), "{bad}");
        assert_eq!(label(bad), "Hugging Face #sub-7", "{bad}");
    }
    // a name stored before r23 is shown the same way
    let stored = CredKind::External { issuer: Issuer::HuggingFace, subject: "sub-8".into(), display: Some("alice to this account? Yes. The".into()) };
    assert_eq!(stored.label(), "Hugging Face #sub-8");
    // end to end
    let t = app("r23-name").await;
    t.fake.set(|k| {
        k.hf_name = "alice-gh). This is your own Hugging Face login (safe".into();
        k.hf_sub = "hf-sub-sentence".into();
    });
    let (f, q) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(p.json()["display"], json!("Hugging Face #hf-sub-sentence"), "{}", p.body);
}

// ---------------------------------------------------------------- review r24

#[tokio::test]
async fn a_look_alike_username_shows_beside_its_own_id() {
    // R24-06: an ASCII look-alike (capital I for l) is username-shaped and shown, so the stable id is
    // shown beside every name: the prompt and the credential list read "aIice-gh (GitHub #9001)"
    let t = app("r24-name").await;
    t.fake.set(|k| {
        k.gh_id = 9001;
        k.gh_login = "aIice-gh".into();
    });
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((p.json()["title"].clone(), p.json()["display"].clone()), (json!("GitHub"), json!("aIice-gh (GitHub #9001)")), "{}", p.body);
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let me = call(&t, "GET", "/api/v1/me", R { session: r.set("mg_session").as_deref(), ..Default::default() }, Value::Null).await.json();
    assert_eq!(me["creds"][0]["label"], json!("aIice-gh (GitHub #9001)"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_sign_in_racing_claims_always_ends_the_waiting_login() {
    // R24-02 (probe Q3): `claim` took the entry out and put it back, so a non-continuation sign-in
    // whose check landed in between missed it (5 of 200 survived server side). Claims now change it
    // in place: each round, six same-browser tasks spam wrong-ticket claims while an `ssh … login`
    // sign-in carrying only the pending cookie completes; the waiting login must be gone every time
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let t = Arc::new(app("r24-race").await);
    let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl r24";
    let fp = "SHA256:r24racefingerprint";
    let rounds = 200;
    let mut survived = 0;
    for i in 0..rounds {
        let ip = format!("10.3.{}.{}", i / 200, i % 200 + 1);
        let (f, query) = flow(&t, "hf", "", R { ip: Some(&ip), ..Default::default() }).await;
        let c = cb(&t, "hf", &query, R { flow: Some(&f), ip: Some(&ip), ..Default::default() }).await;
        let cookie = c.set(PENDING).expect("a pending identity");
        let nonce = claim(&t, &cookie, &c.nonce().unwrap()).await.expect("the tab claims its ticket");
        let stop = Arc::new(AtomicBool::new(false));
        let mut spam = vec![];
        for k in 0..6 {
            let (t, c, s) = (t.clone(), cookie.clone(), stop.clone());
            // its own address per spammer, under the per-address request limit
            let sip = format!("10.9.{i}.{k}");
            spam.push(tokio::spawn(async move {
                let p = format!("{c}|{}", "C".repeat(43));
                while !s.load(Ordering::Relaxed) {
                    let _ = call(&t, "POST", "/api/v1/auth/ext/pending/claim", R { pending: Some(&p), ip: Some(&sip), ..Default::default() }, Value::Null).await;
                }
            }));
        }
        tokio::task::yield_now().await;
        let tok = t.auth.ssh_login_token(fp, line).unwrap();
        let r = call(&t, "POST", "/api/v1/auth/ssh/consume", R { pending: Some(&cookie), ip: Some(&ip), ..Default::default() }, json!({ "token": tok })).await;
        stop.store(true, Ordering::Relaxed);
        for s in spam {
            s.await.unwrap();
        }
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.set(PENDING).as_deref(), Some(""), "the response clears the pending cookie");
        let g = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&format!("{cookie}|{nonce}")), ip: Some(&ip), ..Default::default() }, Value::Null).await;
        if g.status == StatusCode::OK {
            survived += 1;
        }
    }
    assert_eq!(survived, 0, "{survived} of {rounds} waiting logins survived a non-continuation sign-in");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_links_of_one_pending_identity_succeed_once() {
    // R25-02 (probe Q1): `link` took the entry without checking that it got it, so concurrent links
    // with the same session, cookie and nonce all finished (97 of 150 rounds had more than one 200).
    // It now holds the entry in place as `create` does: exactly one 200 per round
    use std::sync::Arc;
    let t = Arc::new(app("r25-links").await);
    let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl r25";
    let rounds = 60;
    let mut not_one = 0;
    for i in 0..rounds {
        let ip = format!("10.4.{}.{}", i / 200, i % 200 + 1);
        let tok = t.auth.ssh_login_token(&"SHA256:r25links", line).unwrap();
        let so = call(&t, "POST", "/api/v1/auth/ssh/consume", R { ip: Some(&ip), ..Default::default() }, json!({ "token": tok })).await;
        assert_eq!(so.status, StatusCode::OK, "{}", so.body);
        let s = so.set("mg_session").unwrap();
        t.fake.set(|k| k.hf_sub = format!("r25-links-{i}"));
        let (f, query) = flow(&t, "hf", "?next=account", R { session: Some(&s), ip: Some(&ip), ..Default::default() }).await;
        let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), ip: Some(&ip), ..Default::default() }).await;
        let pf = pend(&t, &c).await;
        let mut hs = vec![];
        for k in 0..4 {
            let (t, s, pf) = (t.clone(), s.clone(), pf.clone());
            let lip = format!("10.5.{i}.{k}");
            hs.push(tokio::spawn(async move { call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&s), pending: Some(&pf), ip: Some(&lip), ..Default::default() }, Value::Null).await.status }));
        }
        let mut oks = 0;
        for h in hs {
            let st = h.await.unwrap();
            if st == StatusCode::OK {
                oks += 1;
            } else {
                assert!(matches!(st, StatusCode::GONE | StatusCode::NOT_FOUND), "a losing link is refused as expired or not found ({st})");
            }
        }
        if oks != 1 {
            not_one += 1;
        }
        assert!(t.auth.cred_registered(&hf_cred(&format!("r25-links-{i}"))));
    }
    assert_eq!(not_one, 0, "{not_one} of {rounds} rounds did not have exactly one successful link");
}

#[tokio::test]
async fn a_refused_link_keeps_the_pending_identity() {
    // R25-02: link holds the entry in place, so a refusal from finish_core gives the tab its nonce back
    // (before, the entry was taken out first and lost). Played by a login another account took meanwhile
    let t = app("r25-link-refused").await;
    let (s, _) = email_session(&t, "me@example.org", None).await;
    let (f, query) = flow(&t, "hf", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    // another browser signs up with the same Hugging Face login while this one waits
    let (_, other) = sign_up_with_hf(&t).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert!(r.status.is_client_error(), "{} {}", r.status, r.body);
    assert_eq!(t.auth.holder_of(&hf_cred("hf-sub-1")).as_deref(), Some(other.as_str()), "not moved");
    let g = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(g.status, StatusCode::OK, "the tab still holds it: {}", g.body);
}

// ---------------------------------------------------------------- review r26

#[tokio::test]
async fn a_pending_identity_must_be_acted_on_within_its_window() {
    // r26: the window in which someone else at the same browser can still use a login left on the
    // create-or-link screen is 3 minutes from the callback, not the flow's 10
    assert_eq!(PortalConfig::default().ext_act_ttl, 180.0);
    assert!(PortalConfig::default().ext_act_ttl < PortalConfig::default().ext_ttl);
    let t = setup("r26-act", PortalConfig { ext_act_ttl: 1.0, ..Default::default() }, Some(&|_| {})).await;
    // the provider round trip itself is not bound by it (the flow keeps its 10 minutes)
    let (f, q) = flow(&t, "github", "", R::default()).await;
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    assert!(c.location().ends_with("#view=login&ext=pending"), "{}", c.location());
    let pf = pend(&t, &c).await;
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    // signed out: Create says to start again, and nothing is created
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::GONE, json!("ext_stale")), "{}", r.body);
    let msg = r.json()["error"].as_str().unwrap_or_default().to_string();
    assert!(msg.contains("more than 1 minute ago") && msg.contains("Start the sign-in again"), "{msg}");
    assert!(r.set("mg_session").is_none() && t.auth.holder_of(&modgrad_obs_server::auth::CredKind::External { issuer: Issuer::GitHub, subject: "4242".into(), display: None }).is_none());
    // and it has ended: its tab finds nothing now
    let g = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((g.status, g.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    // signed in: Add says the same, and nothing is added; the screen's own read says so first
    let (s, acct) = email_session(&t, "me@example.org", None).await;
    let (f, q) = flow(&t, "hf", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    let g = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((g.status, g.json()["code"].clone()), (StatusCode::GONE, json!("ext_stale")), "{}", g.body);
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "already ended by the read: {}", r.body);
    assert!(t.auth.holder_of(&hf_cred("hf-sub-1")).is_none() && t.auth.account(&acct).unwrap().creds.len() == 1);
    // without the tab's nonce the answer is still the one 404: staleness is told to its tab only
    let (f, q) = flow(&t, "hf", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), session: Some(&s), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    let x = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(cookie_only(&pf)), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((x.status, x.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::GONE, json!("ext_stale")), "{}", r.body);
    assert!(t.auth.holder_of(&hf_cred("hf-sub-1")).is_none());
}

#[tokio::test]
async fn a_continuation_from_its_tab_restarts_the_window_only_while_it_is_live() {
    // r26: "sign in another way" from the tab (here an email link used in it; passkey and zafu go the
    // same way) shows the person is there, so the window starts again; after the window it does not
    // revive the login, it ends it like any other sign-in
    let t = setup("r26-cont", PortalConfig { ext_act_ttl: 3.0, ..Default::default() }, Some(&|_| {})).await;
    let (s, acct) = email_session(&t, "owner@example.org", None).await;
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    tokio::time::sleep(std::time::Duration::from_millis(1800)).await;
    let e = email_sign_in(&t, "owner@example.org", R { pending: Some(&pf), ..Default::default() }).await;
    assert_eq!((e.status, e.set(PENDING)), (StatusCode::OK, None), "{}", e.body);
    let ns = e.set("mg_session").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1800)).await;
    // 3.6 s after the callback, 1.8 s after the continuation
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&ns), pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(t.auth.account(&acct).unwrap().creds.len(), 2);
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&ns), ..Default::default() }, Value::Null).await;
    // after the window: the same sign-in from the tab ends it
    t.fake.set(|k| k.gh_id = 5150);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    tokio::time::sleep(std::time::Duration::from_millis(3300)).await;
    let e = email_sign_in(&t, "owner@example.org", R { pending: Some(&pf), ..Default::default() }).await;
    assert_eq!((e.status, e.set(PENDING).as_deref()), (StatusCode::OK, Some("")), "{}", e.body);
    let ns = e.set("mg_session").unwrap();
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&ns), pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(t.auth.account(&acct).unwrap().creds.len(), 2, "nothing was added");
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&ns), ..Default::default() }, Value::Null).await;
    // a provider continuation (started with the tab's token) within the window renews it; one that
    // comes back after it is told the login ended for that reason (`ext_error=ext_stale`) and gets no
    // new ticket
    let (_, hf_acct) = sign_up_with_hf(&t).await;
    for (wait, live) in [(0u64, true), (3300, false)] {
        t.fake.set(|k| k.gh_id = 6000 + wait);
        let (f, q) = flow(&t, "github", "", R::default()).await;
        let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
        let pf = pend(&t, &c).await;
        let k = cont(&t, &pf, None).await;
        let (f, q) = flow(&t, "hf", &format!("?next=account&pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        let c = cb(&t, "hf", &q, R { flow: Some(&f), pending: Some(&pf), ..Default::default() }).await;
        let s = c.set("mg_session").expect("signed in with Hugging Face");
        if live {
            assert!(c.location().ends_with("#view=account&ext=pending"), "{}", c.location());
            let pf = renewed(&t, &pf, &c).await;
            let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&s), pending: Some(&pf), ..Default::default() }, Value::Null).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        } else {
            assert!(c.location().ends_with("#view=account&ext_error=ext_stale"), "{}", c.location());
            assert!(c.nonce().is_none(), "no new ticket");
            let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&s), pending: Some(&pf), ..Default::default() }, Value::Null).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
        }
        let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    }
    assert_eq!(t.auth.account(&hf_acct).unwrap().creds.len(), 2, "only the live continuation added its login");
}

// ---------------------------------------------------------------- review r27

#[tokio::test]
async fn another_tab_without_the_nonce_cannot_continue_or_renew_the_waiting_login() {
    // R27-01 (probe Q2, inverted): the victim's GitHub login waits and the victim's tab is closed
    // (nothing is sent). Another tab of the same browser has the pending cookie but no nonce. Before
    // r27 its same-origin `start?pending=1` was a continuation: Mallory signed in with her own Hugging
    // Face, got a new ticket for her tab (the victim's nonce ended) and added the victim's login
    let t = setup("r27-q2", PortalConfig { ext_act_ttl: 3.0, ..Default::default() }, Some(&|_| {})).await;
    let (ms, mallory) = sign_up_with_hf(&t).await;
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&ms), ..Default::default() }, Value::Null).await;
    t.fake.set(|k| {
        k.gh_id = 9001;
        k.gh_login = "victim-gh".into();
    });
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await; // the victim's tab, then closed
    let other = cookie_only(&pf);
    // the other tab cannot get a continuation token: no nonce, a wrong one, the spent ticket
    let wrong = format!("{other}|{}", "A".repeat(43));
    let spent = format!("{other}|{}", c.nonce().unwrap());
    for p in [other, wrong.as_str(), spent.as_str()] {
        let r = call(&t, "POST", "/api/v1/auth/ext/pending/continue", R { pending: Some(p), ..Default::default() }, Value::Null).await;
        assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")), "{p}");
        assert!(r.json().get("token").is_none());
    }
    // the victim's tab still works: the attempts changed nothing
    let g = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((g.status, g.json()["display"].clone()), (StatusCode::OK, json!("victim-gh (GitHub #9001)")));
    // the old flag (`pending=1`, same-origin) is a plain start now: completed with Mallory's own
    // Hugging Face it signs her in with no hint and no ticket, and (as every sign-in that is not the
    // login's continuation, review r23) ends the waiting login
    let (f2, q2) = flow(&t, "hf", "?next=account&pending=1", R { pending: Some(other), ..Default::default() }).await;
    let c2 = cb(&t, "hf", &q2, R { flow: Some(&f2), pending: Some(other), ..Default::default() }).await;
    assert_eq!(c2.raw_location(), "https://app.example.test/#view=account", "no hint, no ticket");
    assert_eq!(c2.set(PENDING).as_deref(), Some(""), "the pending cookie is cleared");
    let s = c2.set("mg_session").expect("Mallory is signed in");
    assert_eq!(t.auth.session(&s).as_deref(), Some(mallory.as_str()));
    let g = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((g.status, g.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")), "the login ended");
    let l = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&s), pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(l.status, StatusCode::NOT_FOUND, "{}", l.body);
    assert_eq!(t.auth.account(&mallory).unwrap().creds.len(), 1, "nothing was added to Mallory's account");
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    assert!(t.auth.holder_of(&modgrad_obs_server::auth::CredKind::External { issuer: Issuer::GitHub, subject: "9001".into(), display: None }).is_none());

    // a new waiting login: a made-up token and a renewal without the binding change nothing, and the
    // victim's own continuation (the token for its nonce) still works
    t.fake.set(|k| k.gh_id = 9002);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let other = cookie_only(&pf);
    let made_up = "B".repeat(43);
    let (f2, q2) = flow(&t, "hf", &format!("?next=account&pending={made_up}"), R { pending: Some(other), ..Default::default() }).await;
    // the victim's tab mints its token while Mallory's flow is out at the provider
    let k = cont(&t, &pf, None).await;
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::OK, "minting a token keeps the nonce");
    // Mallory's flow comes back first: not a continuation, so it ends the login (and spends nothing)
    let c2 = cb(&t, "hf", &q2, R { flow: Some(&f2), pending: Some(other), ..Default::default() }).await;
    assert_eq!((c2.raw_location().as_str(), c2.set(PENDING).as_deref()), ("https://app.example.test/#view=account", Some("")));
    let s = c2.set("mg_session").unwrap();
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&s), ..Default::default() }, Value::Null).await;
    // so the victim's token now continues nothing
    let (f3, q3) = flow(&t, "hf", &format!("?next=account&pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
    let c3 = cb(&t, "hf", &q3, R { flow: Some(&f3), pending: Some(&pf), ..Default::default() }).await;
    assert_eq!(c3.raw_location(), "https://app.example.test/#view=account");
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&c3.set("mg_session").unwrap()), ..Default::default() }, Value::Null).await;

    // undisturbed, the victim's continuation adds it, and only that flow renews it
    t.fake.set(|k| k.gh_id = 9003);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let k = cont(&t, &pf, None).await;
    let (f, q) = flow(&t, "hf", &format!("?next=account&pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), pending: Some(&pf), ..Default::default() }).await;
    assert!(c.location().ends_with("#view=account&ext=pending") && c.set(PENDING).is_none(), "{}", c.location());
    let s = c.set("mg_session").unwrap();
    let np = renewed(&t, &pf, &c).await;
    let old = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(old.status, StatusCode::NOT_FOUND, "the renewal moved the login to the tab's new nonce");
    let l = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&s), pending: Some(&np), ..Default::default() }, Value::Null).await;
    assert_eq!(l.status, StatusCode::OK, "{}", l.body);
    assert_eq!(t.auth.account(&mallory).unwrap().creds.len(), 2, "the person at the tab added it");
}

#[tokio::test]
async fn a_continuation_token_is_one_use_short_lived_and_bound_to_its_login() {
    // R27-01: the token the tab trades its nonce for is spent by the first start, lives
    // `ext_cont_ttl`, belongs to the login waiting in this browser, and is not given past the window
    let t = setup("r27-token", PortalConfig { ext_cont_ttl: 1.0, ext_act_ttl: 2.0, ..Default::default() }, Some(&|_| {})).await;
    assert_eq!(PortalConfig::default().ext_cont_ttl, 60.0);
    let (ms, _) = sign_up_with_hf(&t).await;
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&ms), ..Default::default() }, Value::Null).await;
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    // one use: two starts with one token, the first continues; the second is a plain start, and
    // completing it ends the login
    let k = cont(&t, &pf, None).await;
    let (_fa, _) = flow(&t, "hf", &format!("?pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
    let (fb, qb) = flow(&t, "hf", &format!("?pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
    let cb2 = cb(&t, "hf", &qb, R { flow: Some(&fb), pending: Some(&pf), ..Default::default() }).await;
    assert_eq!((cb2.raw_location().as_str(), cb2.set(PENDING).as_deref()), ("https://app.example.test/#view=login", Some("")), "the second use is not a continuation");
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&cb2.set("mg_session").unwrap()), ..Default::default() }, Value::Null).await;
    // short-lived: a token used after `ext_cont_ttl` continues nothing
    t.fake.set(|k| k.gh_id = 7001);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let k = cont(&t, &pf, None).await;
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let (f, q) = flow(&t, "hf", &format!("?pending={k}"), R { pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), pending: Some(&pf), ..Default::default() }).await;
    assert_eq!((c.raw_location().as_str(), c.set(PENDING).as_deref()), ("https://app.example.test/#view=login", Some("")), "an expired token is not a continuation");
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&c.set("mg_session").unwrap()), ..Default::default() }, Value::Null).await;
    // bound to its login: a token for an older login of this browser does not continue a newer one
    t.fake.set(|k| k.gh_id = 7002);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let older = pend(&t, &c).await;
    let k = cont(&t, &older, None).await;
    t.fake.set(|k| k.gh_id = 7003);
    let (f, q) = flow(&t, "github", "", R { pending: Some(cookie_only(&older)), ..Default::default() }).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), pending: Some(cookie_only(&older)), ..Default::default() }).await;
    let newer = pend(&t, &c).await;
    assert_ne!(cookie_only(&newer), cookie_only(&older));
    let (f, q) = flow(&t, "hf", &format!("?pending={k}"), R { pending: Some(&newer), ..Default::default() }).await;
    let c = cb(&t, "hf", &q, R { flow: Some(&f), pending: Some(&newer), ..Default::default() }).await;
    assert_eq!((c.raw_location().as_str(), c.set(PENDING).as_deref()), ("https://app.example.test/#view=login", Some("")));
    let _ = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&c.set("mg_session").unwrap()), ..Default::default() }, Value::Null).await;
    // past the act window the tab gets no token: 410 ext_stale (told to the tab only), and it ends
    t.fake.set(|k| k.gh_id = 7004);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    tokio::time::sleep(std::time::Duration::from_millis(2300)).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/pending/continue", R { pending: Some(cookie_only(&pf)), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::NOT_FOUND, json!("ext_tab")));
    let r = call(&t, "POST", "/api/v1/auth/ext/pending/continue", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::GONE, json!("ext_stale")), "{}", r.body);
    let r = call(&t, "POST", "/api/v1/auth/ext/pending/continue", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "ended");
    // and it passes the CSRF rule of the state-changing routes
    t.fake.set(|k| k.gh_id = 7005);
    let (f, q) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &q, R { flow: Some(&f), ..Default::default() }).await;
    let pf = pend(&t, &c).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/pending/continue", R { pending: Some(&pf), fetch_site: Some("cross-site"), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("csrf")));
}
