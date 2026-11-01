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
    fn location(&self) -> String {
        self.h.get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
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
    if let Some(p) = r.pending {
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
    let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
    let resp = t.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let (status, h) = (resp.status(), resp.headers().clone());
    Out { status, h, body: String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 22).await.unwrap()).into() }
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
    assert_ne!(pf, f);
    // what the screen may show: the provider and the display name, nothing else
    let mut p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.json();
    assert!(p.as_object_mut().unwrap().remove("age").is_some_and(|a| a.as_u64().is_some()), "seconds since it was started (review r21)");
    assert_eq!(p, json!({ "issuer": "huggingface", "title": "Hugging Face", "display": "alice", "signed_in": false }));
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
    assert_eq!(again.status, StatusCode::GONE);
    let me = call(&t, "GET", "/api/v1/me", R { session: Some(&session), ..Default::default() }, Value::Null).await.json();
    assert_eq!((me["creds"][0]["kind"].as_str(), me["creds"][0]["label"].as_str(), me["creds"][0]["issuer"].as_str()), (Some("huggingface"), Some("alice"), Some("huggingface")));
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
    assert_eq!((me["account"]["id"].clone(), me["creds"][0]["label"].clone()), (json!(hf_acct), json!("alice2")));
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::GONE);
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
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
    assert_eq!(r.status, StatusCode::GONE);
}

#[tokio::test]
async fn sign_in_another_way_then_add_it() {
    // the create-or-link screen's second choice: nothing linked until an existing method is proven
    let t = app("another").await;
    let (_, acct) = email_session(&t, "me@example.org", None).await;
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = c.set("__Host-mg_ext_pending").unwrap();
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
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
        let pf = c.set("__Host-mg_ext_pending").unwrap();
        let r = call(&t, "POST", "/api/v1/auth/ext/create", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
        assert_eq!(r.status, StatusCode::OK, "{i}: {}", r.body);
    }
    t.fake.set(|k| k.hf_sub = "limit-5".into());
    let (f, query) = flow(&t, "hf", "", R::default()).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pf = c.set("__Host-mg_ext_pending").unwrap();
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
    let p = call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.json();
    assert_eq!((p["issuer"].clone(), p["display"].clone()), (json!("github"), json!("alice-gh")));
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
    let pf = c.set("__Host-mg_ext_pending").unwrap();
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

const PENDING: &str = "__Host-mg_ext_pending";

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
    let pf = c.set(PENDING).unwrap();
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!((r.status, r.json()["code"].clone()), (StatusCode::FORBIDDEN, json!("reauth")));
    // the owner, from the app's own page: an external login still makes the session fresh
    let (f, query) = flow(&t, "hf", "?next=account", R { session: Some(&s), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    assert!(c.location().starts_with("https://app.example.test/#view=account"), "{}", c.location());
    // in a new session (review r21, R21-01): the old cookie ended
    let n = c.set("mg_session").unwrap();
    assert!(t.auth.session_state(&n).unwrap().2 && t.auth.session_state(&s).is_none());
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
    let pf = c.set(PENDING).unwrap();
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
    let pf = c.set(PENDING).unwrap();
    t.auth.backdate_session(&s, modgrad_obs_server::account::REAUTH_SECS + 5.0);
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { pending: Some(&pf), session: Some(&s), ..Default::default() }, Value::Null).await;
    assert_eq!(r.json()["code"], json!("reauth"));
    // "Confirm with Hugging Face": a new flow while the GitHub identity waits in its own cookie
    let (f, query) = flow(&t, "hf", "?next=account", R { session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&s), pending: Some(&pf), ..Default::default() }).await;
    // back to the account page, told that something is waiting; the pending cookie is untouched;
    // the session is a new one (review r21, R21-01)
    assert_eq!(c.location(), "https://app.example.test/#view=account&ext=pending");
    assert!(c.set(PENDING).is_none(), "{:?}", c.h);
    let s = c.set("mg_session").unwrap();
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
    let pf = c.set(PENDING).unwrap();
    let x = call(&t, "DELETE", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await;
    assert_eq!((x.status, x.set(PENDING).as_deref()), (StatusCode::NO_CONTENT, Some("")));
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pf), ..Default::default() }, Value::Null).await.status, StatusCode::GONE);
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
    let pf = c.set(PENDING).unwrap();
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
    let pf = c.set(PENDING).unwrap();
    // the owner confirms with Hugging Face from the app's own page
    let (f, query) = flow(&t, "hf", "?next=account", R { session: Some(&old), pending: Some(&pf), ..Default::default() }).await;
    let c = cb(&t, "hf", &query, R { flow: Some(&f), session: Some(&old), pending: Some(&pf), ..Default::default() }).await;
    assert_eq!(c.location(), "https://app.example.test/#view=account&ext=pending");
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
    let pa = c.set(PENDING).unwrap();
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
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pa), ..Default::default() }, Value::Null).await.status, StatusCode::GONE);
    let (b, _) = email_session(&t, "b@example.org", None).await;
    let r = call(&t, "POST", "/api/v1/auth/ext/link", R { session: Some(&b), pending: Some(&pa), ..Default::default() }, Value::Null).await;
    assert_eq!(r.status, StatusCode::GONE, "{}", r.body);
    let r = cb(&t, "hf", "code=x&state=y", R { flow: Some(&f2), ..Default::default() }).await;
    assert!(r.location().ends_with("ext_error=ext_expired"), "{}", r.location());
    // a pending identity started signed out ends with the next sign-out in this browser too
    t.fake.set(|k| k.gh_id = 31337);
    let (f, query) = flow(&t, "github", "", R::default()).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), ..Default::default() }).await;
    let pm = c.set(PENDING).unwrap();
    let lo = call(&t, "POST", "/api/v1/auth/logout", R { session: Some(&b), pending: Some(&pm), ..Default::default() }, Value::Null).await;
    assert_eq!(lo.set(PENDING).as_deref(), Some(""));
    assert_eq!(call(&t, "GET", "/api/v1/auth/ext/pending", R { pending: Some(&pm), ..Default::default() }, Value::Null).await.status, StatusCode::GONE);
}

#[tokio::test]
async fn a_pending_identity_started_in_an_account_is_only_that_accounts() {
    // R21-02: the pending identity records the account its flow started from; another account signed
    // in in the same browser neither sees nor adds it, and a signed-out browser cannot create with it
    let t = app("r21-owner").await;
    let (a, acct_a) = sign_up_with_hf(&t).await;
    let (f, query) = flow(&t, "github", "?next=account", R { session: Some(&a), ..Default::default() }).await;
    let c = cb(&t, "github", &query, R { flow: Some(&f), session: Some(&a), ..Default::default() }).await;
    let pa = c.set(PENDING).unwrap();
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
    let pf = c.set(PENDING).unwrap();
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
