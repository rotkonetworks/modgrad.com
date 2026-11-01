//! The sign-in portal over the router (tower `oneshot`, no sockets, no
//! mail leaves the process: a [`MemoryMailer`] catches it).

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use modgrad_obs_server::auth::{Auth, AuthConfig, PortalConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::mail::MemoryMailer;
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const ORIGIN: &str = "http://obs.test";

struct T {
    app: Router,
    mail: MemoryMailer,
    auth: Auth,
    root: PathBuf,
}

fn tmp(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("obs-portal-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn app_with(tag: &str, p: PortalConfig) -> T {
    app_full(tag, p, None)
}

/// `public_url`: as `modgrad-server --public-url`, e.g. a server mounted
/// under a path by the reverse proxy in front of it.
fn app_full(tag: &str, p: PortalConfig, public_url: Option<&str>) -> T {
    app_static(tag, p, public_url, None)
}

/// `app_dir`: serve a built app from there (as `--static obs/web/dist`) instead of the store root.
fn app_static(tag: &str, p: PortalConfig, public_url: Option<&str>, app_dir: Option<PathBuf>) -> T {
    let root = tmp(tag);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    std::fs::write(root.join("dashboard.html"), "<html>dash</html>").unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap().with_portal(p);
    let mail = MemoryMailer::default();
    let mut st = AppState::new(ingest, read, Some(app_dir.unwrap_or_else(|| root.clone())), auth.clone()).with_boards(root.join("boards")).with_mailer(Arc::new(mail.clone()));
    if let Some(u) = public_url {
        st = st.with_public_url(u.into());
    }
    T { app: router(st), mail, auth, root }
}

fn app(tag: &str) -> T {
    app_with(tag, PortalConfig::default())
}

/// A request as a same-origin browser page sends it (Origin set), with an
/// optional session cookie and bearer token.
#[derive(Default, Clone)]
struct Req<'a> {
    cookie: Option<&'a str>,
    token: Option<&'a str>,
    origin: Option<&'a str>,
    fetch_site: Option<&'a str>,
    host: Option<&'a str>,
    no_origin: bool,
    accept: Option<&'a str>,
}

async fn call(t: &T, method: &str, uri: &str, r: Req<'_>, body: Value) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", r.host.unwrap_or("obs.test"));
    if !r.no_origin && method != "GET" {
        b = b.header("origin", r.origin.unwrap_or(ORIGIN));
    }
    if let Some(c) = r.cookie {
        b = b.header("cookie", format!("mg_session={c}"));
    }
    if let Some(tk) = r.token {
        b = b.header("authorization", format!("Bearer {tk}"));
    }
    if let Some(s) = r.fetch_site {
        b = b.header("sec-fetch-site", s);
    }
    if let Some(a) = r.accept {
        b = b.header("accept", a);
    }
    let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
    let resp = t.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let (code, h) = (resp.status(), resp.headers().clone());
    let bytes = to_bytes(resp.into_body(), 1 << 24).await.unwrap();
    (code, h, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
}

fn as_cookie(c: Option<&str>) -> Req<'_> {
    Req { cookie: c, ..Default::default() }
}

/// The `mg_session` value a response set.
fn set_cookie(h: &HeaderMap) -> Option<String> {
    let v = h.get("set-cookie")?.to_str().ok()?;
    let c = v.strip_prefix("mg_session=")?.split(';').next()?.to_string();
    (!c.is_empty()).then_some(c)
}

/// Wait for the `n`-th mail (sending runs off the request).
async fn nth_mail(t: &T, n: usize) -> modgrad_obs_server::mail::Mail {
    for _ in 0..200 {
        if let Some(m) = t.mail.0.lock().unwrap().get(n).cloned() {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no mail #{n}");
}

/// Wait for the first sign-in mail to `to` at or after index `from`. A sign-in method added a moment
/// before sends a notice mail off the request, which may land after `from` was read: matching by
/// position alone could take that notice (review r24, R24-03).
async fn sign_in_mail(t: &T, from: usize, to: &str) -> modgrad_obs_server::mail::Mail {
    let to = to.trim().to_lowercase();
    for _ in 0..200 {
        let found = t.mail.0.lock().unwrap().iter().skip(from).find(|m| m.to == to && m.body.contains("#email=")).cloned();
        if let Some(m) = found {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no sign-in mail to {to} from #{from}");
}

fn link_token(m: &modgrad_obs_server::mail::Mail, kind: &str) -> String {
    let at = m.body.find(&format!("#{kind}=")).expect("link in the body") + kind.len() + 2;
    m.body[at..].split_whitespace().next().unwrap().to_string()
}

/// Sign in with a fresh address; returns (cookie, account id).
async fn email_sign_in(t: &T, address: &str, cookie: Option<&str>) -> (StatusCode, Option<String>, Value) {
    let before = t.mail.0.lock().unwrap().len();
    // asked for from the same browser (signed in or not) that then opens the link
    let (c, _, v) = call(t, "POST", "/api/v1/auth/email", as_cookie(cookie), json!({ "email": address })).await;
    assert_eq!(c, StatusCode::ACCEPTED, "{v}");
    let m = sign_in_mail(t, before, address).await;
    let (c, h, v) = call(t, "POST", "/api/v1/auth/email/consume", as_cookie(cookie), json!({ "token": link_token(&m, "email") })).await;
    (c, set_cookie(&h), v)
}

/// [`signed_in`], with the `Set-Cookie` the sign-in answered with (the only kind of response that
/// sets the session cookie: review r22, R22-03).
async fn signed_in_raw(t: &T, address: &str) -> (String, String, String) {
    let before = t.mail.0.lock().unwrap().len();
    let (c, _, v) = call(t, "POST", "/api/v1/auth/email", as_cookie(None), json!({ "email": address })).await;
    assert_eq!(c, StatusCode::ACCEPTED, "{v}");
    let m = sign_in_mail(t, before, address).await;
    let (c, h, v) = call(t, "POST", "/api/v1/auth/email/consume", as_cookie(None), json!({ "token": link_token(&m, "email") })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    (set_cookie(&h).expect("a session cookie"), v["account"]["id"].as_str().unwrap().to_string(), h.get("set-cookie").unwrap().to_str().unwrap().to_string())
}

async fn signed_in(t: &T, address: &str) -> (String, String) {
    let (c, cookie, v) = email_sign_in(t, address, None).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    (cookie.expect("a session cookie"), v["account"]["id"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn email_magic_link() {
    let t = app("email");
    let (c, cookie, v) = email_sign_in(&t, "  Me@Example.org ", None).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!((v["created"].as_bool(), v["linked"].as_bool()), (Some(true), Some(false)));
    assert!(v["account"]["id"].as_str().unwrap().starts_with("acct_") && v["account"]["created"].is_f64());
    let m = t.mail.0.lock().unwrap()[0].clone();
    assert_eq!(m.subject, "Sign in to modgrad");
    assert!(m.body.contains("http://obs.test/login#email=") && m.body.contains("expires in 15 minutes") && m.body.contains("didn't ask"));
    let cookie = cookie.unwrap();
    let (c, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{me}");
    assert_eq!(me["creds"][0]["kind"], "email");
    assert_eq!(me["creds"][0]["label"], "me@example.org");
    assert_eq!(me["sessions"][0]["current"], true);
    // the same address again: same account
    let (_, _, again) = email_sign_in(&t, "me@example.org", None).await;
    assert_eq!((again["account"]["id"].clone(), again["created"].as_bool()), (v["account"]["id"].clone(), Some(false)));
    // a used link: 410, as an unknown one
    let tok = link_token(&m, "email");
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/email/consume", Req::default(), json!({ "token": tok })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::GONE, Some("token_expired")));
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/email/consume", Req::default(), json!({ "token": "nope" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::GONE, Some("token_expired")));
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/email", Req::default(), json!({ "email": "not an address" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_email")));
    // nothing secret on disk (the metadata store and its WAL)
    let mut store = String::new();
    for f in [".obs-meta.sqlite", ".obs-meta.sqlite-wal"] {
        store.push_str(&String::from_utf8_lossy(&std::fs::read(t.root.join(f)).unwrap_or_default()));
    }
    assert!(store.contains("me@example.org"), "the store holds the account");
    assert!(!store.contains(&cookie) && !store.contains(&tok));
}

#[tokio::test]
async fn email_rate_limit_is_silent() {
    let t = app("ratelimit");
    for _ in 0..5 {
        let (c, _, _) = call(&t, "POST", "/api/v1/auth/email", Req::default(), json!({ "email": "x@y.org" })).await;
        assert_eq!(c, StatusCode::ACCEPTED, "the same answer whether sent or not");
    }
    nth_mail(&t, 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(t.mail.0.lock().unwrap().len(), 3, "3 per address per 15 minutes");
}

#[tokio::test]
async fn expired_email_link() {
    let t = app_with("email-exp", PortalConfig { email_ttl: 1e-9, ..Default::default() });
    call(&t, "POST", "/api/v1/auth/email", Req::default(), json!({ "email": "x@y.org" })).await;
    let m = nth_mail(&t, 0).await;
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/email/consume", Req::default(), json!({ "token": link_token(&m, "email") })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::GONE, Some("token_expired")));
}

fn zafu_sign(key: &ring::signature::Ed25519KeyPair, challenge_hex: &str) -> Value {
    use ring::signature::KeyPair;
    let msg: Vec<u8> = (0..challenge_hex.len()).step_by(2).map(|i| u8::from_str_radix(&challenge_hex[i..i + 2], 16).unwrap()).collect();
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    json!({ "challenge_hex": challenge_hex, "signature": hex(key.sign(&msg).as_ref()), "public_key": hex(key.public_key().as_ref()) })
}

fn zafu_key() -> ring::signature::Ed25519KeyPair {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

#[tokio::test]
async fn zafu_sign_in() {
    let t = app("zafu");
    let key = zafu_key();
    let (c, _, ch) = call(&t, "POST", "/api/v1/auth/zafu/challenge", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{ch}");
    let hexs = ch["challenge_hex"].as_str().unwrap();
    let text = String::from_utf8((0..hexs.len()).step_by(2).map(|i| u8::from_str_radix(&hexs[i..i + 2], 16).unwrap()).collect()).unwrap();
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!((lines.len(), lines[0], lines[1]), (4, "modgrad-login-v1", ORIGIN));
    assert_eq!(lines[3], ch["expires"].as_u64().unwrap().to_string());
    assert!(text.starts_with('m') && text.len() <= 1024);
    let signed = zafu_sign(&key, hexs);
    let (c, h, v) = call(&t, "POST", "/api/v1/auth/zafu/verify", Req::default(), signed.clone()).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert!(v["created"] == true && set_cookie(&h).is_some());
    // replay
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/zafu/verify", Req::default(), signed).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("bad_token")));
    // a wrong signature (another key over the right challenge) burns the challenge
    let (_, _, ch) = call(&t, "POST", "/api/v1/auth/zafu/challenge", Req::default(), Value::Null).await;
    let mut forged = zafu_sign(&zafu_key(), ch["challenge_hex"].as_str().unwrap());
    forged["public_key"] = zafu_sign(&key, ch["challenge_hex"].as_str().unwrap())["public_key"].clone();
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/zafu/verify", Req::default(), forged).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("bad_signature")));
    // a challenge issued for another origin (host a.test) does not sign in on b.test
    let a = Req { host: Some("a.test"), origin: Some("http://a.test"), ..Default::default() };
    let b = Req { host: Some("b.test"), origin: Some("http://b.test"), ..Default::default() };
    let (_, _, ch) = call(&t, "POST", "/api/v1/auth/zafu/challenge", a, Value::Null).await;
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/zafu/verify", b, zafu_sign(&key, ch["challenge_hex"].as_str().unwrap())).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED, "{e}");
    assert!(e["error"].as_str().unwrap().contains("another site"), "{e}");
}

#[tokio::test]
async fn zafu_challenge_expires() {
    let t = app_with("zafu-exp", PortalConfig { challenge_ttl: 1e-9, ..Default::default() });
    let (_, _, ch) = call(&t, "POST", "/api/v1/auth/zafu/challenge", Req::default(), Value::Null).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/zafu/verify", Req::default(), zafu_sign(&zafu_key(), ch["challenge_hex"].as_str().unwrap())).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("bad_token")));
}

#[tokio::test]
async fn linking_rule_and_last_cred() {
    let t = app("link");
    let (cookie, me) = signed_in(&t, "me@x.org").await;
    // a zafu key linked while signed in
    let key = zafu_key();
    let (_, _, ch) = call(&t, "POST", "/api/v1/auth/zafu/challenge", as_cookie(Some(&cookie)), Value::Null).await;
    let (c, h, v) = call(&t, "POST", "/api/v1/auth/zafu/verify", as_cookie(Some(&cookie)), zafu_sign(&key, ch["challenge_hex"].as_str().unwrap())).await;
    assert_eq!((c, v["linked"].as_bool(), v["account"]["id"].as_str()), (StatusCode::OK, Some(true), Some(me.as_str())), "{v}");
    assert!(set_cookie(&h).is_none(), "linking keeps the session");
    // another account's address: 409, nothing merged
    let (other_cookie, other) = signed_in(&t, "you@x.org").await;
    let (c, _, v) = email_sign_in(&t, "me@x.org", Some(&other_cookie)).await;
    assert_eq!((c, v["code"].as_str()), (StatusCode::CONFLICT, Some("cred_taken")));
    let (_, _, them) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&other_cookie)), Value::Null).await;
    assert_eq!((them["account"]["id"].as_str(), them["creds"].as_array().unwrap().len()), (Some(other.as_str()), 1));
    // the last credential cannot go; one of two can
    let id = them["creds"][0]["id"].as_str().unwrap().to_string();
    let (c, _, v) = call(&t, "DELETE", &format!("/api/v1/me/creds/{id}"), as_cookie(Some(&other_cookie)), Value::Null).await;
    assert_eq!((c, v["code"].as_str()), (StatusCode::CONFLICT, Some("last_cred")));
    let (_, _, mine) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    let zid = mine["creds"].as_array().unwrap().iter().find(|c| c["kind"] == "zafu").unwrap()["id"].as_str().unwrap().to_string();
    let (c, _, _) = call(&t, "DELETE", &format!("/api/v1/me/creds/{zid}"), as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(c, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn ssh_login_link() {
    let t = app("ssh");
    // what the door does: first connect, then `ssh <server> login`
    let (project, _) = t.auth.ssh_key_project_with("SHA256:abc", Some("ssh-ed25519 AAAA abc")).unwrap();
    let tok = t.auth.ssh_login_token("SHA256:abc", "ssh-ed25519 AAAA abc").unwrap();
    let (c, h, v) = call(&t, "POST", "/api/v1/auth/ssh/consume", Req::default(), json!({ "token": tok })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let cookie = set_cookie(&h).unwrap();
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(me["projects"][0]["name"], project.as_str());
    assert_eq!((me["projects"][0]["anon"].as_bool(), me["projects"][0]["visibility"].as_str()), (Some(true), Some("public")));
    assert!(me["projects"][0]["last_unix"].is_null());
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/ssh/consume", Req::default(), json!({ "token": tok })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::GONE, Some("token_expired")), "single use");
    // signed in, an ssh link may only prove a key this account pasted on its page (review r3):
    // a key the account never added is refused, and the link is not used up
    let (cookie2, acct2) = signed_in(&t, "me@x.org").await;
    let (_p2, _) = t.auth.ssh_key_project_with("SHA256:def", Some("ssh-ed25519 AAAA def")).unwrap();
    let tok = t.auth.ssh_login_token("SHA256:def", "ssh-ed25519 AAAA def").unwrap();
    let (c, _, v) = call(&t, "POST", "/api/v1/auth/ssh/consume", as_cookie(Some(&cookie2)), json!({ "token": tok })).await;
    assert_eq!((c, v["code"].as_str()), (StatusCode::CONFLICT, Some("paste_key_first")), "{v}");
    let (c, _, v) = call(&t, "POST", "/api/v1/auth/ssh/consume", Req::default(), json!({ "token": tok })).await;
    assert_eq!(c, StatusCode::OK, "still usable signed out, for the key's own account: {v}");
    assert_ne!(v["account"]["id"].as_str(), Some(acct2.as_str()));
    // a key pasted on the account page first is proven by its link and joins the account
    t.auth.add_ssh_key(&acct2, "SHA256:ghi", "ssh-ed25519 AAAA ghi", None).unwrap();
    let tok = t.auth.ssh_login_token("SHA256:ghi", "ssh-ed25519 AAAA ghi").unwrap();
    let (c, _, v) = call(&t, "POST", "/api/v1/auth/ssh/consume", as_cookie(Some(&cookie2)), json!({ "token": tok })).await;
    assert_eq!((c, v["linked"].as_bool(), v["account"]["id"].as_str()), (StatusCode::OK, Some(true), Some(acct2.as_str())), "{v}");
}

#[cfg(feature = "ssh")]
#[tokio::test]
async fn pasted_ssh_key_has_the_doors_fingerprint() {
    use russh::keys::{PrivateKey, ssh_key};
    let t = app("sshfp");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    let key = PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(&[7u8; 32]));
    let line = format!("{} me@laptop", key.public_key().to_openssh().unwrap());
    let (c, _, v) = call(&t, "POST", "/api/v1/me/creds/ssh", as_cookie(Some(&cookie)), json!({ "public_key": line })).await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
    assert_eq!(v["fingerprint"].as_str().unwrap(), modgrad_obs_server::ssh::fingerprint(key.public_key()));
    assert_eq!(v["verified"], false);
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    let ssh = me["creds"].as_array().unwrap().iter().find(|c| c["kind"] == "ssh").unwrap().clone();
    assert_eq!((ssh["label"].as_str(), ssh["verified"].as_bool()), (Some("me@laptop"), Some(false)));
    let (c, _, e) = call(&t, "POST", "/api/v1/me/creds/ssh", as_cookie(Some(&cookie)), json!({ "public_key": "ssh-ed25519 notbase64" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_key")));
}

#[tokio::test]
async fn private_projects_and_tokens() {
    let t = app("private");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    let (c, _, v) = call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": "secret-lab" })).await;
    assert_eq!((c, v["visibility"].as_str()), (StatusCode::CREATED, Some("private")), "{v}");
    for (name, code) in [("secret-lab", "name_taken"), ("anon-x", "bad_name"), ("api", "bad_name"), ("No", "bad_name")] {
        let (_, _, e) = call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": name })).await;
        assert_eq!(e["code"], code, "{name}");
    }
    // a token, shown once, writes as a bearer
    let (c, _, tk) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "secret-lab", "label": "ci" })).await;
    assert_eq!(c, StatusCode::CREATED, "{tk}");
    let token = tk["token"].as_str().unwrap().to_string();
    let (c, _, v) = call(&t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, json!({ "loss": 0.5 })).await;
    assert_eq!((c, v["run"].as_str()), (StatusCode::OK, Some("secret-lab/r1")), "{v}");
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert!(!me.to_string().contains(&token), "listing never shows a token");
    assert_eq!((me["tokens"][0]["label"].as_str(), me["projects"][0]["runs"].as_u64()), (Some("ci"), Some(1)));
    assert!(me["tokens"][0]["expires"].is_null() && me["projects"][0]["last_unix"].is_f64());
    // reads: refused without the cookie or token, allowed with either
    let reads = ["/api/v1/runs/secret-lab/r1/history", "/api/v1/runs/secret-lab/r1/config", "/api/v1/runs/secret-lab/r1/samples", "/api/runs/secret-lab%2Fr1/metrics/loss", "/api/index?project=secret-lab"];
    let (other, _) = signed_in(&t, "you@x.org").await;
    for uri in reads {
        let (c, _, e) = call(&t, "GET", uri, Req::default(), Value::Null).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("signed_out")), "{uri}: {e}");
        let (c, _, _) = call(&t, "GET", uri, as_cookie(Some(&other)), Value::Null).await;
        assert_eq!(c, StatusCode::FORBIDDEN, "{uri}");
        let (c, _, _) = call(&t, "GET", uri, as_cookie(Some(&cookie)), Value::Null).await;
        assert_eq!(c, StatusCode::OK, "{uri}");
        let (c, _, _) = call(&t, "GET", uri, Req { token: Some(&token), ..Default::default() }, Value::Null).await;
        assert_eq!(c, StatusCode::OK, "{uri}");
    }
    // a run that does not exist is refused the same way (no probing names)
    let (c, _, _) = call(&t, "GET", "/api/v1/runs/secret-lab/nope/history", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
    let (c, _, _) = call(&t, "GET", "/api/v1/runs/secret-lab/r1/stream", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
    // the store's own files are not a way around it
    let (c, _, _) = call(&t, "GET", "/runs/secret-lab/r1/metrics.jsonl", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    // the unfiltered index lists it for the owner only
    let ids = |v: &Value| v["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(ids(&call(&t, "GET", "/api/index", Req::default(), Value::Null).await.2).is_empty());
    assert_eq!(ids(&call(&t, "GET", "/api/index", as_cookie(Some(&cookie)), Value::Null).await.2), vec!["secret-lab/r1"]);
    // public: today's behaviour
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me/projects/secret-lab", as_cookie(Some(&cookie)), json!({ "visibility": "public" })).await;
    assert_eq!(c, StatusCode::OK);
    let (c, _, _) = call(&t, "GET", reads[0], Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::OK);
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me/projects/secret-lab", as_cookie(Some(&other)), json!({ "visibility": "private" })).await;
    assert_eq!(c, StatusCode::NOT_FOUND, "not yours");
    // revoked: the token stops working
    let (c, _, _) = call(&t, "DELETE", &format!("/api/v1/me/tokens/{}", tk["id"].as_str().unwrap()), as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(c, StatusCode::NO_CONTENT);
    let (c, _, _) = call(&t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, json!({ "loss": 0.4 })).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn claim_an_anonymous_project() {
    let t = app("claim");
    let (_, _, p) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await;
    let (project, token) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    call(&t, "POST", "/api/v1/runs/r/log", Req { token: Some(&token), ..Default::default() }, json!({ "loss": 1 })).await;
    let uri = format!("/api/v1/runs/{project}/r/history");
    assert_eq!(call(&t, "GET", &uri, Req::default(), Value::Null).await.0, StatusCode::OK, "anonymous: readable by id");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&cookie)), json!({ "project": project, "token": "obsp_wrong" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")));
    let (c, _, v) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&cookie)), json!({ "project": project, "token": token })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(call(&t, "GET", &uri, Req::default(), Value::Null).await.0, StatusCode::UNAUTHORIZED, "now private");
    assert_eq!(call(&t, "GET", &uri, Req { token: Some(&token), ..Default::default() }, Value::Null).await.0, StatusCode::OK);
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!((me["projects"][0]["name"].as_str(), me["projects"][0]["anon"].as_bool()), (Some(project.as_str()), Some(true)));
    // the project is the account's now (it never expires); the token handed out while it was
    // anonymous keeps its expiry and is listed for the owner (review r3b)
    assert!(!me["tokens"][0]["expires"].is_null(), "a pre-claim token keeps its expiry");
    let (other, _) = signed_in(&t, "you@x.org").await;
    let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&other)), json!({ "project": project, "token": token })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::CONFLICT, Some("already_owned")));
}

/// A project started from the command line (`POST /api/v1/projects`, as curl, wandb or the SSH door's
/// `token` make them) is claimed from a browser: the printed claim link leads a browser to the app's
/// claim page with the token in a fragment; the page (and the account page's "Claim a project") names
/// the project through `POST /api/v1/claim/peek` and claims it with `POST /api/v1/me/claim`, by the
/// claim token or the project token, from a session, CSRF-checked. A wrong token learns nothing.
#[tokio::test]
async fn claim_a_command_line_project_from_the_browser() {
    // a built app (obs/web/dist ships it as index.html and dashboard.html)
    let dist = tmp("claimweb-dist");
    std::fs::create_dir_all(&dist).unwrap();
    for f in ["index.html", "dashboard.html"] {
        std::fs::write(dist.join(f), "<html>app</html>").unwrap();
    }
    let t = app_static("claimweb", PortalConfig::default(), None, Some(dist));
    // a store root served as files has no claim page: the JSON
    let s = app("claimweb-root");
    let q = call(&s, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await.2;
    let qc = q["claim"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let (c, _, v) = call(&s, "GET", &format!("/api/v1/claim/{qc}"), Req { accept: Some("text/html"), ..Default::default() }, Value::Null).await;
    assert_eq!((c, v["project"].as_str()), (StatusCode::OK, q["project"].as_str()), "{v}");
    let new = || async { call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await.2 };
    let p = new().await;
    let (project, claim_url) = (p["project"].as_str().unwrap().to_string(), p["claim"].as_str().unwrap().to_string());
    let claim = claim_url.rsplit('/').next().unwrap().to_string();
    let path = format!("/api/v1/claim/{claim}");
    // curl and agents: the JSON as before
    let (c, _, v) = call(&t, "GET", &path, Req { accept: Some("*/*"), ..Default::default() }, Value::Null).await;
    assert_eq!((c, v["project"].as_str(), v["claimed"].as_bool()), (StatusCode::OK, Some(project.as_str()), Some(false)), "{v}");
    // a browser: the app's claim page, the token in a fragment, relative, not cached
    let html = Req { accept: Some("text/html,application/xhtml+xml,*/*;q=0.8"), ..Default::default() };
    let (c, h, _) = call(&t, "GET", &path, html.clone(), Value::Null).await;
    assert_eq!(c, StatusCode::SEE_OTHER);
    assert_eq!(h["location"].to_str().unwrap(), format!("../../../claim#{claim}"));
    assert_eq!((h["vary"].to_str().unwrap(), h["cache-control"].to_str().unwrap()), ("Accept", "no-store"));
    // the same for a well-formed token nobody issued (no oracle); garbage is the JSON 404
    let (c, _, _) = call(&t, "GET", &format!("/api/v1/claim/obsc_{}", "0".repeat(48)), html.clone(), Value::Null).await;
    assert_eq!(c, StatusCode::SEE_OTHER);
    let (c, _, _) = call(&t, "GET", "/api/v1/claim/x", html.clone(), Value::Null).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    // the page it lands on is the app
    let (c, _, v) = call(&t, "GET", "/claim", html.clone(), Value::Null).await;
    assert_eq!((c, v.as_str()), (StatusCode::OK, Some("<html>app</html>")));
    // peek: the claim token and the project token name the project; anything else is one 404
    for tk in [claim.as_str(), p["token"].as_str().unwrap()] {
        let (c, _, v) = call(&t, "POST", "/api/v1/claim/peek", Req::default(), json!({ "token": tk })).await;
        assert_eq!((c, v["project"].as_str(), v["claimed"].as_bool()), (StatusCode::OK, Some(project.as_str()), Some(false)), "{v}");
    }
    for tk in ["obsc_wrong", "obsp_wrong", "", "anon-x"] {
        let (c, _, v) = call(&t, "POST", "/api/v1/claim/peek", Req::default(), json!({ "token": tk })).await;
        assert_eq!((c, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{tk}: {v}");
        assert!(!v.to_string().contains(&project), "a wrong token learns no project name: {v}");
    }
    let (c, _, e) = call(&t, "POST", "/api/v1/claim/peek", Req { origin: Some("https://evil.example"), ..Default::default() }, json!({ "token": claim })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("csrf")), "peek is CSRF-checked");
    // claiming: refused without a session, and cross-site with one
    let body = json!({ "project": project, "token": claim });
    let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", Req::default(), body.clone()).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("signed_out")), "{e}");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    for r in [
        Req { cookie: Some(&cookie), origin: Some("https://evil.example"), ..Default::default() },
        Req { cookie: Some(&cookie), fetch_site: Some("cross-site"), ..Default::default() },
        Req { cookie: Some(&cookie), no_origin: true, ..Default::default() },
    ] {
        let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", r, body.clone()).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("csrf")));
    }
    // a wrong token: the same refusal whether or not the project exists
    for pr in [project.as_str(), "anon-nosuch-0123456789abcdef"] {
        let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&cookie)), json!({ "project": pr, "token": format!("obsc_{}", "0".repeat(48)) })).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{pr}: {e}");
    }
    assert!(t.auth.owned(&project).is_none(), "nothing claimed yet");
    // by the claim link's token, from a session
    let (c, _, v) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&cookie)), body.clone()).await;
    assert_eq!((c, v["project"].as_str()), (StatusCode::OK, Some(project.as_str())), "{v}");
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert!(me["projects"].as_array().unwrap().iter().any(|x| x["name"] == project.as_str()), "{me}");
    // already claimed: the claim link is spent (peek and claim as for any wrong token); the JSON says claimed
    let (c, _, _) = call(&t, "POST", "/api/v1/claim/peek", Req::default(), json!({ "token": claim })).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    let (other, other_id) = signed_in(&t, "you@x.org").await;
    let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&other)), body.clone()).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{e}");
    // its project token still names it, says it is claimed, and cannot take it to another account
    let (c, _, v) = call(&t, "POST", "/api/v1/claim/peek", Req::default(), json!({ "token": p["token"] })).await;
    assert_eq!((c, v["claimed"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    let (c, _, e) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&other)), json!({ "project": project, "token": p["token"] })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::CONFLICT, Some("already_owned")), "{e}");
    // and by the project token (what the SSH door's `token` and wandb's API key are)
    let q = new().await;
    let (c, _, v) = call(&t, "POST", "/api/v1/claim/peek", Req::default(), json!({ "token": q["token"] })).await;
    assert_eq!((c, v["project"].as_str()), (StatusCode::OK, q["project"].as_str()), "{v}");
    let (c, _, v) = call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&other)), json!({ "project": q["project"], "token": q["token"] })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(t.auth.owned(q["project"].as_str().unwrap()).map(|o| o.owner.clone()), Some(other_id));
}

#[tokio::test]
async fn csrf_logout_and_sessions() {
    let t = app("csrf");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    let new = json!({ "name": "proj-a" });
    let cross = [
        Req { cookie: Some(&cookie), origin: Some("https://evil.example"), ..Default::default() },
        Req { cookie: Some(&cookie), fetch_site: Some("cross-site"), ..Default::default() },
        Req { cookie: Some(&cookie), fetch_site: Some("same-site"), ..Default::default() },
        Req { cookie: Some(&cookie), no_origin: true, ..Default::default() },
    ];
    for r in cross {
        let (c, _, e) = call(&t, "POST", "/api/v1/me/projects", r, new.clone()).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("csrf")));
    }
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/email", Req { origin: Some("https://evil.example"), ..Default::default() }, json!({ "email": "x@y.org" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("csrf")), "login CSRF too");
    let ok = Req { cookie: Some(&cookie), fetch_site: Some("same-origin"), no_origin: true, ..Default::default() };
    assert_eq!(call(&t, "POST", "/api/v1/me/projects", ok, new).await.0, StatusCode::CREATED);
    // bearer writes are not cookie requests
    let (_, _, p) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await;
    assert_eq!(call(&t, "POST", "/api/v1/runs/r/log", Req { token: p["token"].as_str(), no_origin: true, ..Default::default() }, json!({ "x": 1 })).await.0, StatusCode::OK);
    // a second session, revoked from the first
    email_sign_in(&t, "me@x.org", None).await;
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    let sessions = me["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{me}");
    let other = sessions.iter().find(|s| s["current"] == false).unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(call(&t, "DELETE", &format!("/api/v1/me/sessions/{other}"), as_cookie(Some(&cookie)), Value::Null).await.0, StatusCode::NO_CONTENT);
    // logout clears the cookie and the session
    let (c, h, _) = call(&t, "POST", "/api/v1/auth/logout", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(c, StatusCode::NO_CONTENT);
    let sc = h.get("set-cookie").unwrap().to_str().unwrap();
    assert!(sc.starts_with("mg_session=;") && sc.contains("Max-Age=0"), "{sc}");
    let (c, _, e) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("signed_out")));
}

#[tokio::test]
async fn methods_passkeys_and_app_paths() {
    let t = app("methods");
    let (c, _, m) = call(&t, "GET", "/api/v1/auth/methods", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::OK);
    assert_eq!((m["email"].as_bool(), m["zafu"].as_bool(), m["passkey"].as_bool()), (Some(true), Some(true), Some(true)));
    assert!(m["ssh"].is_null() && m["account"].is_null());
    let (cookie, id, sc) = signed_in_raw(&t, "me@x.org").await;
    let (_, h, m) = call(&t, "GET", "/api/v1/auth/methods", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(m["account"]["id"].as_str(), Some(id.as_str()));
    assert!(h.get("set-cookie").is_none(), "a read never sends the request's cookie back (review r22, R22-03)");
    assert!(sc.contains("HttpOnly") && sc.contains("SameSite=Lax") && sc.contains("Path=/") && sc.contains("Max-Age=2592000") && !sc.contains("Secure"), "{sc}");
    // passkey options: the bare WebAuthn options objects
    let (c, _, o) = call(&t, "POST", "/api/v1/auth/passkey/register/options", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(c, StatusCode::OK);
    assert_eq!((o["rp"]["id"].as_str(), o["authenticatorSelection"]["residentKey"].as_str(), o["attestation"].as_str()), (Some("obs.test"), Some("required"), Some("none")));
    assert_eq!(o["pubKeyCredParams"].as_array().unwrap().iter().map(|p| p["alg"].as_i64().unwrap()).collect::<Vec<_>>(), vec![-8, -7, -257]);
    let (_, _, l) = call(&t, "POST", "/api/v1/auth/passkey/login/options", Req::default(), Value::Null).await;
    assert_eq!((l["rpId"].as_str(), l["allowCredentials"].as_array().map(Vec::len)), (Some("obs.test"), Some(0)));
    // a garbage attestation is refused after the challenge checks, which spends the challenge
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let cdj = json!({ "type": "webauthn.create", "challenge": o["challenge"], "origin": ORIGIN }).to_string();
    let reg = json!({ "id": "x", "rawId": "x", "response": { "clientDataJSON": b64(cdj.as_bytes()), "attestationObject": b64(b"att") } });
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/passkey/register/verify", as_cookie(Some(&cookie)), reg.clone()).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_passkey")));
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/passkey/register/verify", as_cookie(Some(&cookie)), reg).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("bad_token")), "challenges are single use");
    // the app answers at /login and /account
    for p in ["/login", "/account"] {
        let (c, _, body) = call(&t, "GET", p, Req::default(), Value::Null).await;
        assert_eq!((c, body.as_str()), (StatusCode::OK, Some("<html>dash</html>")), "{p}");
    }
}

#[tokio::test]
async fn delete_account_removes_its_projects() {
    let t = app("delete");
    let (cookie, id) = signed_in(&t, "me@x.org").await;
    call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": "gone-soon" })).await;
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "gone-soon" })).await;
    let token = tk["token"].as_str().unwrap().to_string();
    call(&t, "POST", "/api/v1/runs/r/log", Req { token: Some(&token), ..Default::default() }, json!({ "loss": 1 })).await;
    assert!(t.root.join("runs/gone-soon/r").is_dir());
    let (c, _, e) = call(&t, "DELETE", "/api/v1/me", as_cookie(Some(&cookie)), json!({ "confirm": "acct_wrong" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_confirm")));
    let (c, _, _) = call(&t, "DELETE", "/api/v1/me", as_cookie(Some(&cookie)), json!({ "confirm": id })).await;
    assert_eq!(c, StatusCode::NO_CONTENT);
    assert!(!t.root.join("runs/gone-soon").exists());
    assert_eq!(call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&t, "POST", "/api/v1/runs/r/log", Req { token: Some(&token), ..Default::default() }, json!({ "loss": 1 })).await.0, StatusCode::UNAUTHORIZED);
    assert!(call(&t, "GET", "/api/index", Req::default(), Value::Null).await.2["runs"].as_array().unwrap().is_empty());
}

/// A software Ed25519 passkey through the four routes: signed out it makes an
/// account, then signs in to it; challenges are single use, counts must rise.
#[tokio::test]
async fn passkey_registers_and_signs_in_over_http() {
    use base64::Engine;
    use ciborium::value::Value as C;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha256};
    let b64e = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let cbor = |v: &C| {
        let mut out = Vec::new();
        ciborium::ser::into_writer(v, &mut out).unwrap();
        out
    };
    let t = app("pk-http");
    let rng = ring::rand::SystemRandom::new();
    let kp = Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&rng).unwrap().as_ref()).unwrap();
    let cred_id = vec![0x5a; 16];
    let auth_data = |count: u32, attested: bool| {
        let mut d = Sha256::digest(b"obs.test").to_vec();
        d.push(0x05 | if attested { 0x40 } else { 0 });
        d.extend_from_slice(&count.to_be_bytes());
        if attested {
            d.extend_from_slice(&[0; 16]);
            d.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
            d.extend_from_slice(&cred_id);
            let i = |k: i64| C::Integer(k.into());
            d.extend_from_slice(&cbor(&C::Map(vec![(i(1), i(1)), (i(3), i(-8)), (i(-1), i(6)), (i(-2), C::Bytes(kp.public_key().as_ref().to_vec()))])));
        }
        d
    };
    let cd = |ty: &str, ch: &Value| json!({ "type": ty, "challenge": ch, "origin": ORIGIN }).to_string().into_bytes();

    // register, signed out: a new account and a session
    let (_, _, o) = call(&t, "POST", "/api/v1/auth/passkey/register/options", Req::default(), Value::Null).await;
    let att = cbor(&C::Map(vec![("fmt".into(), "none".into()), ("attStmt".into(), C::Map(vec![])), ("authData".into(), C::Bytes(auth_data(0, true)))]));
    let reg = json!({ "id": b64e(&cred_id), "rawId": b64e(&cred_id), "label": "soft key", "response": { "clientDataJSON": b64e(&cd("webauthn.create", &o["challenge"])), "attestationObject": b64e(&att) } });
    let (c, h, r) = call(&t, "POST", "/api/v1/auth/passkey/register/verify", Req::default(), reg).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    assert_eq!(r["created"], true);
    let id = r["account"]["id"].as_str().unwrap().to_string();
    assert!(set_cookie(&h).is_some());
    // the same credential id registered again (here by a stranger, signed out, with their own key
    // material) is refused, never a sign-in to its owner (review r5)
    let (_, _, o2) = call(&t, "POST", "/api/v1/auth/passkey/register/options", Req::default(), Value::Null).await;
    let reg2 = json!({ "id": b64e(&cred_id), "rawId": b64e(&cred_id), "response": { "clientDataJSON": b64e(&cd("webauthn.create", &o2["challenge"])), "attestationObject": b64e(&att) } });
    let (c, h2, r2) = call(&t, "POST", "/api/v1/auth/passkey/register/verify", Req::default(), reg2).await;
    assert_eq!((c, r2["code"].as_str()), (StatusCode::CONFLICT, Some("cred_taken")), "{r2}");
    assert!(set_cookie(&h2).is_none(), "no session for the owner's account");

    let login = |count: u32, ch: Value| {
        let cdj = cd("webauthn.get", &ch);
        let ad = auth_data(count, false);
        let mut msg = ad.clone();
        msg.extend_from_slice(&Sha256::digest(&cdj));
        let sig = kp.sign(&msg);
        json!({ "id": b64e(&cred_id), "rawId": b64e(&cred_id), "response": { "clientDataJSON": b64e(&cdj), "authenticatorData": b64e(&ad), "signature": b64e(sig.as_ref()), "userHandle": null } })
    };
    // sign in to the same account
    let (_, _, l) = call(&t, "POST", "/api/v1/auth/passkey/login/options", Req::default(), Value::Null).await;
    let body = login(1, l["challenge"].clone());
    let (c, h, r) = call(&t, "POST", "/api/v1/auth/passkey/login/verify", Req::default(), body.clone()).await;
    assert_eq!((c, r["account"]["id"].as_str()), (StatusCode::OK, Some(id.as_str())), "{r}");
    let cookie = set_cookie(&h).unwrap();
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(me["creds"][0]["kind"], "passkey");
    assert_eq!(me["creds"][0]["label"], "soft key", "signing in keeps the label");
    // the same assertion again: its challenge is spent
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/passkey/login/verify", Req::default(), body).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("bad_token")));
    // a fresh challenge but a count that did not rise: a cloned authenticator
    let (_, _, l) = call(&t, "POST", "/api/v1/auth/passkey/login/options", Req::default(), Value::Null).await;
    let (c, _, e) = call(&t, "POST", "/api/v1/auth/passkey/login/verify", Req::default(), login(1, l["challenge"].clone())).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_passkey")));
    let _ = std::fs::remove_dir_all(&t.root);
}

#[tokio::test]
async fn whoami_for_services_next_to_the_server() {
    let t = app("whoami");
    let bearer = |tk: &str| -> Req<'static> { Req { token: Some(Box::leak(tk.to_string().into_boxed_str())), ..Default::default() } };
    // nothing: signed out
    let (c, _, e) = call(&t, "GET", "/api/v1/auth/whoami", Req::default(), Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("signed_out")), "{e}");
    // a session
    let (cookie, id) = signed_in(&t, "me@x.org").await;
    let (c, h, v) = call(&t, "GET", "/api/v1/auth/whoami", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "account": id, "via": "session" }));
    assert_eq!(h.get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
    assert!(h.get("set-cookie").is_none(), "whoami does not slide the session");
    // a project token minted to spend stands for its project's owner; an ordinary one does not
    call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": "lab-one" })).await;
    let (_, _, plain) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "lab-one" })).await;
    let (c, _, e) = call(&t, "GET", "/api/v1/auth/whoami", bearer(plain["token"].as_str().unwrap()), Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("no_spend")));
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "lab-one", "spend": true })).await;
    let token = tk["token"].as_str().unwrap().to_string();
    let (c, _, v) = call(&t, "GET", "/api/v1/auth/whoami", bearer(&token), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "account": id, "via": "token", "project": "lab-one" }));
    // a bearer decides over a cookie: someone else's session plus this token is still the token's owner
    let (other, other_id) = signed_in(&t, "you@x.org").await;
    let (_, _, v) = call(&t, "GET", "/api/v1/auth/whoami", Req { cookie: Some(&other), token: Some(&token), ..Default::default() }, Value::Null).await;
    assert_eq!(v["account"].as_str(), Some(id.as_str()));
    assert_ne!(id, other_id);
    // and a bad bearer is not rescued by the cookie
    let (c, _, e) = call(&t, "GET", "/api/v1/auth/whoami", Req { cookie: Some(&other), token: Some("obsp_nope"), ..Default::default() }, Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("bad_token")));
    // a run token is not an account credential
    let rt = t.auth.register_run("lab-one/r9", false).unwrap().unwrap();
    let (c, _, e) = call(&t, "GET", "/api/v1/auth/whoami", bearer(&rt), Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("run_token")));
    // an anonymous project has no account until claimed
    let (_, _, p) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await;
    let (project, anon) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    let (c, _, e) = call(&t, "GET", "/api/v1/auth/whoami", bearer(&anon), Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("no_spend")));
    // and claiming it does not let the old anonymous token spend for the claimer
    call(&t, "POST", "/api/v1/me/claim", as_cookie(Some(&other)), json!({ "project": project, "token": anon })).await;
    let (c, _, e) = call(&t, "GET", "/api/v1/auth/whoami", bearer(&anon), Value::Null).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("no_spend")));
    let _ = other_id;
    // a revoked token stops resolving
    call(&t, "DELETE", &format!("/api/v1/me/tokens/{}", tk["id"].as_str().unwrap()), as_cookie(Some(&cookie)), Value::Null).await;
    let (c, _, _) = call(&t, "GET", "/api/v1/auth/whoami", bearer(&token), Value::Null).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
}

/// Behind a reverse proxy that mounts the server under a path
/// (`--public-url https://modgrad.com/app`, nginx stripping `/app`): links
/// keep the path, the cookie is scoped to it, and the browser origin is
/// still the bare scheme and host.
#[tokio::test]
async fn mounted_under_a_path_prefix() {
    let t = app_full("prefix", PortalConfig::default(), Some("http://obs.test/app/"));
    let (cookie, _, sc) = signed_in_raw(&t, "me@x.org").await;
    let m = t.mail.0.lock().unwrap()[0].clone();
    assert!(m.body.contains("http://obs.test/app/login#email="), "{}", m.body);
    assert!(sc.contains("; Path=/app;") && !sc.contains("Secure"), "{sc}");
    // CSRF: the page's Origin is http://obs.test, without the path
    let (c, _, v) = call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": "lab-two" })).await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
    let (c, _, e) = call(&t, "POST", "/api/v1/me/projects", Req { cookie: Some(&cookie), origin: Some("http://obs.test/app"), ..Default::default() }, json!({ "name": "lab-three" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("csrf")), "an Origin is never a path");
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "lab-two" })).await;
    assert!(tk["use"].as_str().unwrap().contains("--server http://obs.test/app -- "), "{tk}");
    let token = tk["token"].as_str().unwrap().to_string();
    let (_, _, v) = call(&t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, json!({ "loss": 0.5 })).await;
    assert_eq!(v["dashboard"].as_str(), Some("http://obs.test/app/#run=lab-two%2Fr1"), "{v}");
    let (_, _, p) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await;
    assert!(p["board"].as_str().unwrap().starts_with("http://obs.test/app/#project=anon-"), "{p}");
    // passkeys and zafu: bound to the host, not the path
    let (_, _, o) = call(&t, "POST", "/api/v1/auth/passkey/login/options", Req::default(), Value::Null).await;
    assert_eq!(o["rpId"].as_str(), Some("obs.test"));
    let (_, _, z) = call(&t, "POST", "/api/v1/auth/zafu/challenge", Req::default(), Value::Null).await;
    assert!(z["statement"].as_str().unwrap().ends_with("at http://obs.test"), "{z}");
    // logout clears the cookie on the same path
    let (_, h, _) = call(&t, "POST", "/api/v1/auth/logout", as_cookie(Some(&cookie)), Value::Null).await;
    assert!(h.get("set-cookie").unwrap().to_str().unwrap().contains("; Path=/app;"));
}

/// One origin mode end to end: `public` is `--public-url`, `host` the Host the proxy forwards,
/// `origin` what a browser sends as Origin, `base` the prefix-bearing base every link starts with,
/// `path` the cookie's Path, `rp` the WebAuthn rpId. The request's own headers (a spoofed
/// X-Forwarded-Host / -Prefix) must change none of it.
async fn origin_mode(tag: &str, public: &str, host: &str, origin: &str, base: &str, path: &str, rp: &str) {
    let t = app_full(tag, PortalConfig::default(), Some(public));
    let secure = public.starts_with("https://");
    fn mk<'a>(cookie: Option<&'a str>, origin: &'a str, host: &'a str) -> Req<'a> {
        Req { cookie, origin: Some(origin), host: Some(host), ..Default::default() }
    }
    // sign-in mail: the link is the configured base, not the request's
    let before = t.mail.0.lock().unwrap().len();
    let (c, _, v) = call(&t, "POST", "/api/v1/auth/email", mk(None, origin, host), json!({ "email": "me@x.org" })).await;
    assert_eq!(c, StatusCode::ACCEPTED, "{v}");
    let m = sign_in_mail(&t, before, "me@x.org").await;
    assert!(m.body.contains(&format!("{base}/login#email=")), "{}", m.body);
    let (c, h, v) = call(&t, "POST", "/api/v1/auth/email/consume", mk(None, origin, host), json!({ "token": link_token(&m, "email") })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    // the session cookie: host-only (no Domain), HttpOnly, SameSite=Lax, Path = the mount, Secure under https
    let sc = h.get("set-cookie").unwrap().to_str().unwrap().to_string();
    let attrs: Vec<&str> = sc.split(';').map(str::trim).collect();
    assert!(attrs[0].starts_with("mg_session="), "{sc}");
    assert!(attrs.contains(&"HttpOnly") && attrs.contains(&"SameSite=Lax") && attrs.contains(&format!("Path={path}").as_str()), "{sc}");
    assert_eq!(attrs.contains(&"Secure"), secure, "{sc}");
    assert!(!sc.to_ascii_lowercase().contains("domain"), "host-only: {sc}");
    let cookie = set_cookie(&h).unwrap();
    // logout clears it with the same attributes
    let (_, h, _) = call(&t, "POST", "/api/v1/auth/logout", mk(Some(&cookie), origin, host), Value::Null).await;
    let sc = h.get("set-cookie").unwrap().to_str().unwrap();
    assert!(sc.contains("Max-Age=0") && sc.contains(&format!("Path={path};")) && sc.contains("SameSite=Lax") && !sc.to_ascii_lowercase().contains("domain"), "{sc}");
    let (c, _, v) = call(&t, "POST", "/api/v1/auth/email", mk(None, origin, host), json!({ "email": "me@x.org" })).await;
    assert_eq!(c, StatusCode::ACCEPTED, "{v}");
    let m = sign_in_mail(&t, before + 1, "me@x.org").await;
    let (_, h, _) = call(&t, "POST", "/api/v1/auth/email/consume", mk(None, origin, host), json!({ "token": link_token(&m, "email") })).await;
    let cookie = set_cookie(&h).unwrap();
    // CSRF: only the origin itself (never a path, never the other mode's origin)
    let (c, _, v) = call(&t, "POST", "/api/v1/me/projects", mk(Some(&cookie), origin, host), json!({ "name": "lab-two" })).await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
    for bad in [format!("{origin}/x"), "https://evil.test".to_string(), "http://app.modgrad.com".to_string(), "https://modgrad.com.evil.test".to_string()] {
        let (c, _, e) = call(&t, "POST", "/api/v1/me/projects", Req { origin: Some(&bad), ..mk(Some(&cookie), origin, host) }, json!({ "name": "lab-three" })).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("csrf")), "{bad}: {e}");
    }
    // tokens, run links and anonymous board links
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", mk(Some(&cookie), origin, host), json!({ "project": "lab-two" })).await;
    assert!(tk["use"].as_str().unwrap().contains(&format!("--server {base} -- ")), "{tk}");
    let token = tk["token"].as_str().unwrap().to_string();
    let (_, _, v) = call(&t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, json!({ "step": 1, "loss": 0.5 })).await;
    assert_eq!(v["dashboard"].as_str(), Some(format!("{base}/#run=lab-two%2Fr1").as_str()), "{v}");
    let (_, _, p) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, host: Some(host), ..Default::default() }, Value::Null).await;
    assert!(p["board"].as_str().unwrap().starts_with(&format!("{base}/#project=anon-")), "{p}");
    // passkeys and zafu: bound to the host of the configured origin
    let (_, _, o) = call(&t, "POST", "/api/v1/auth/passkey/login/options", mk(None, origin, host), Value::Null).await;
    assert_eq!(o["rpId"].as_str(), Some(rp), "{o}");
    let (_, _, o) = call(&t, "POST", "/api/v1/auth/passkey/register/options", mk(Some(&cookie), origin, host), Value::Null).await;
    assert_eq!(o["rp"]["id"].as_str(), Some(rp), "{o}");
    let (_, _, z) = call(&t, "POST", "/api/v1/auth/zafu/challenge", mk(None, origin, host), Value::Null).await;
    assert_eq!(z["statement"].as_str(), Some(format!("Sign in to modgrad at {origin}").as_str()), "{z}");
    let text = String::from_utf8(hex_decode(z["challenge_hex"].as_str().unwrap())).unwrap();
    assert!(text.lines().nth(1) == Some(origin), "the signed text names the origin: {text:?}");
    // the raw and manifest routes: signed URLs carry the base and verify on the same server
    let manifest = "/api/v1/runs/lab-two/r1/manifest";
    let (c, _, mf) = call(&t, "GET", manifest, mk(Some(&cookie), origin, host), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{mf}");
    let (c, _, u) = call(&t, "GET", "/api/v1/runs/lab-two/r1/raw/metrics/url", mk(Some(&cookie), origin, host), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{u}");
    let url = u["url"].as_str().unwrap();
    let route = url.strip_prefix(base).unwrap_or_else(|| panic!("{url} should start with {base}")).to_string();
    assert!(route.starts_with("/api/v1/runs/lab-two/r1/raw/metrics?exp="), "{route}");
    let (c, _, bytes) = raw(&t, route.clone(), Req::default()).await;
    assert_eq!(c, StatusCode::OK);
    assert!(String::from_utf8_lossy(&bytes).contains("\"loss\""), "the signed URL serves the stream");
    assert_eq!(raw(&t, "/api/v1/runs/lab-two/r1/raw/metrics".into(), Req::default()).await.0, StatusCode::UNAUTHORIZED, "no credential: still signed out");
    assert_eq!(raw(&t, route.replace("/raw/metrics", "/raw/events"), Req::default()).await.0, StatusCode::FORBIDDEN);
    // a proxy's forwarded headers (or a client's) do not move the origin once it is configured
    let r = Request::builder().method("POST").uri("/api/v1/projects").header("host", "evil.test").header("x-forwarded-host", "evil.test").header("x-forwarded-proto", "http").header("x-forwarded-prefix", "/evil").body(Body::empty()).unwrap();
    let v: Value = serde_json::from_slice(&to_bytes(t.app.clone().oneshot(r).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap();
    assert!(v["board"].as_str().unwrap().starts_with(&format!("{base}/#project=")), "{v}");
}

fn hex_decode(h: &str) -> Vec<u8> {
    (0..h.len() / 2).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect()
}

/// The mount under modgrad.com (`/app`, stripped by nginx) and the app's own origin (no prefix).
#[tokio::test]
async fn origin_mode_under_a_prefix() {
    origin_mode("om-prefix", "https://modgrad.com/app", "modgrad.com", "https://modgrad.com", "https://modgrad.com/app", "/app", "modgrad.com").await;
}

#[tokio::test]
async fn origin_mode_on_its_own_origin() {
    origin_mode("om-own", "https://app.modgrad.com", "app.modgrad.com", "https://app.modgrad.com", "https://app.modgrad.com", "/", "app.modgrad.com").await;
    // a trailing slash on the flag is the same origin
    origin_mode("om-own-slash", "https://app.modgrad.com/", "app.modgrad.com", "https://app.modgrad.com", "https://app.modgrad.com", "/", "app.modgrad.com").await;
}

/// Without --public-url, a proxy's X-Forwarded-Prefix keeps the path in links.
#[tokio::test]
async fn forwarded_prefix_without_a_public_url() {
    let t = app("fwdprefix");
    let req = |prefix: &str| Request::builder().method("POST").uri("/api/v1/projects").header("host", "obs.test").header("x-forwarded-proto", "https").header("x-forwarded-prefix", prefix).body(Body::empty()).unwrap();
    for (prefix, want) in [("/app", "https://obs.test/app/#project="), ("/app/", "https://obs.test/app/#project="), ("app", "https://obs.test/#project="), ("/a b", "https://obs.test/#project=")] {
        let r = t.app.clone().oneshot(req(prefix)).await.unwrap();
        let v: Value = serde_json::from_slice(&to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert!(v["board"].as_str().unwrap().starts_with(want), "{prefix:?}: {v}");
    }
}

#[tokio::test]
async fn public_profile_by_handle() {
    let t = app("profile");
    let (cookie, _) = signed_in(&t, "ada@example.org").await;
    let me = as_cookie(Some(&cookie));
    for (name, vis) in [("open-lab", "public"), ("closed-lab", "private")] {
        let (c, _, v) = call(&t, "POST", "/api/v1/me/projects", me.clone(), json!({ "name": name, "visibility": vis })).await;
        assert_eq!(c, StatusCode::CREATED, "{v}");
    }
    // no handle yet: no profile
    let (c, _, _) = call(&t, "GET", "/api/v1/u/ada", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    // bad and reserved handles
    for bad in ["ab", "Has Space", "-ada", "ada-", "a--da", "admin", "anon-x", &"x".repeat(33)] {
        let (c, _, e) = call(&t, "PATCH", "/api/v1/me", me.clone(), json!({ "handle": bad })).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_name")), "{bad}");
    }
    let (c, _, v) = call(&t, "PATCH", "/api/v1/me", me.clone(), json!({ "handle": "Ada" })).await;
    assert_eq!((c, v["handle"].as_str()), (StatusCode::OK, Some("ada")), "lowercased");
    // the profile: public projects only, no account id or credentials
    let (c, _, p) = call(&t, "GET", "/api/v1/u/ada", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{p}");
    let names: Vec<&str> = p["projects"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["open-lab"]);
    let text = p.to_string();
    assert!(!text.contains("acct_") && !text.contains("ada@example.org") && !text.contains("closed-lab"), "{text}");
    // a handle is unique; a cross-site PATCH is refused
    let (cookie2, _) = signed_in(&t, "bob@example.org").await;
    let (c, _, e) = call(&t, "PATCH", "/api/v1/me", as_cookie(Some(&cookie2)), json!({ "handle": "ada" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::CONFLICT, Some("name_taken")));
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me", Req { cookie: Some(&cookie), origin: Some("https://evil.example"), ..Default::default() }, json!({ "handle": "x-y-z" })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    // cleared: gone
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me", me.clone(), json!({ "handle": null })).await;
    assert_eq!(c, StatusCode::OK);
    let (c, _, _) = call(&t, "GET", "/api/v1/u/ada", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
}

/// Review r2: someone else's sign-in link opened in a signed-in browser must
/// not add their address to that account (account takeover by link).
#[tokio::test]
async fn foreign_email_link_does_not_link() {
    let t = app("ato");
    let (victim_cookie, victim) = signed_in(&t, "victim@x.org").await;
    // the attacker asks for a link to their own address, signed out, and sends it to the victim
    let before = t.mail.0.lock().unwrap().len();
    let (c, _, _) = call(&t, "POST", "/api/v1/auth/email", Req::default(), json!({ "email": "attacker@x.org" })).await;
    assert_eq!(c, StatusCode::ACCEPTED);
    let tok = link_token(&sign_in_mail(&t, before, "attacker@x.org").await, "email");
    let (c, h, v) = call(&t, "POST", "/api/v1/auth/email/consume", as_cookie(Some(&victim_cookie)), json!({ "token": tok })).await;
    assert_eq!((c, v["code"].as_str()), (StatusCode::CONFLICT, Some("link_other_session")), "{v}");
    assert!(set_cookie(&h).is_none());
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&victim_cookie)), Value::Null).await;
    assert_eq!(me["creds"].as_array().unwrap().len(), 1, "the victim's account gained nothing: {me}");
    // the link still works for its owner, signed out: their own, new account
    let (c, _, v) = call(&t, "POST", "/api/v1/auth/email/consume", Req::default(), json!({ "token": tok })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_ne!(v["account"]["id"].as_str(), Some(victim.as_str()));
}

/// GET returning the body bytes (the `call` helper parses JSON).
async fn raw(t: &T, uri: String, r: Req<'_>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method("GET").uri(uri).header("host", "obs.test");
    if let Some(c) = r.cookie {
        b = b.header("cookie", format!("mg_session={c}"));
    }
    let resp = t.app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let (code, h) = (resp.status(), resp.headers().clone());
    (code, h, to_bytes(resp.into_body(), 1 << 24).await.unwrap().to_vec())
}

/// The raw byte routes obey the same rule as every run read, and a signed URL for one stream
/// dies with the project's epoch (design `obs-client-side.md` invariant 3).
#[tokio::test]
async fn raw_routes_follow_the_read_guard_and_signed_urls_follow_the_epoch() {
    let t = app("raw");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    let (other, _) = signed_in(&t, "you@x.org").await;
    call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": "secret-lab" })).await;
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "secret-lab", "label": "ci" })).await;
    let token = tk["token"].as_str().unwrap().to_string();
    for s in 0..3 {
        let (c, _, _) = call(&t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, json!({ "step": s, "loss": 0.5 })).await;
        assert_eq!(c, StatusCode::OK);
    }
    let on_disk = std::fs::read(t.root.join("runs/secret-lab/r1/metrics.jsonl")).unwrap();

    // exactly as history: signed out 401, someone else 403, owner or token 200
    for uri in ["/api/v1/runs/secret-lab/r1/raw/metrics", "/api/v1/runs/secret-lab/r1/raw/samples", "/api/v1/runs/secret-lab/r1/manifest", "/api/v1/runs/secret-lab/r1/raw/metrics/url"] {
        let (c, _, e) = call(&t, "GET", uri, Req::default(), Value::Null).await;
        assert_eq!((c, e["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("signed_out")), "{uri}: {e}");
        assert_eq!(call(&t, "GET", uri, as_cookie(Some(&other)), Value::Null).await.0, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(call(&t, "GET", uri, as_cookie(Some(&cookie)), Value::Null).await.0, StatusCode::OK, "{uri}");
        assert_eq!(call(&t, "GET", uri, Req { token: Some(&token), ..Default::default() }, Value::Null).await.0, StatusCode::OK, "{uri}");
    }
    // a run that does not exist answers like one the caller may not read
    let (c, _, _) = call(&t, "GET", "/api/v1/runs/secret-lab/nope/raw/metrics", Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
    // a private project's bytes are for the requesting browser only
    let (c, h, body) = raw(&t, "/api/v1/runs/secret-lab/r1/raw/metrics".into(), as_cookie(Some(&cookie))).await;
    assert_eq!((c, body.as_slice()), (StatusCode::OK, on_disk.as_slice()));
    assert_eq!(h["cache-control"], "private");
    let etag_private = h["etag"].to_str().unwrap().to_string();

    // a signed URL: no credential, bound to this stream
    let (_, _, u) = call(&t, "GET", "/api/v1/runs/secret-lab/r1/raw/metrics/url", as_cookie(Some(&cookie)), Value::Null).await;
    let url = u["url"].as_str().unwrap().strip_prefix("http://obs.test").unwrap().to_string();
    assert!(url.starts_with("/api/v1/runs/secret-lab/r1/raw/metrics?exp="), "{url}");
    let (c, _, body) = raw(&t, url.clone(), Req::default()).await;
    assert_eq!((c, body.as_slice()), (StatusCode::OK, on_disk.as_slice()), "signed URL");
    // ... and not for another stream, another run, a download of a file, or with a tampered tail
    let other_stream = url.replace("/raw/metrics?", "/raw/events?");
    assert_eq!(raw(&t, other_stream, Req::default()).await.0, StatusCode::FORBIDDEN);
    let other_run = url.replace("/r1/raw", "/r2/raw");
    assert_eq!(raw(&t, other_run, Req::default()).await.0, StatusCode::FORBIDDEN);
    // the last character replaced by one that differs (a fixed '0' left a URL ending in '0'
    // untampered, 1 run in 64: review r23, R23-05)
    let tampered = format!("{}{}", &url[..url.len() - 1], if url.ends_with('0') { '1' } else { '0' });
    assert_ne!(tampered, url);
    assert_eq!(raw(&t, tampered.clone(), Req::default()).await.0, StatusCode::FORBIDDEN, "{url} -> {tampered}");
    // a signed URL does not mint more of them
    let (c, _, _) = call(&t, "GET", &url.replace("/raw/metrics?", "/raw/metrics/url?"), Req::default(), Value::Null).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);

    // a visibility change bumps the epoch: the URL dies, and so does the cached ETag
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me/projects/secret-lab", as_cookie(Some(&cookie)), json!({ "visibility": "public" })).await;
    assert_eq!(c, StatusCode::OK);
    let (c, _, e) = raw(&t, url.clone(), Req::default()).await;
    assert_eq!(c, StatusCode::FORBIDDEN, "{}", String::from_utf8_lossy(&e));
    let (c, h, _) = raw(&t, "/api/v1/runs/secret-lab/r1/raw/metrics".into(), Req::default()).await;
    assert_eq!(c, StatusCode::OK, "public now: readable without a credential");
    assert_ne!(h["etag"].to_str().unwrap(), etag_private, "the epoch is in the tag");
    assert!(h["cache-control"].to_str().unwrap().starts_with("public"), "{:?}", h["cache-control"]);
    // back to private: signed out again, and a URL signed while public does not outlive that
    let (_, _, u2) = call(&t, "GET", "/api/v1/runs/secret-lab/r1/raw/metrics/url", Req::default(), Value::Null).await;
    let url2 = u2["url"].as_str().unwrap().strip_prefix("http://obs.test").unwrap().to_string();
    assert_eq!(raw(&t, url2.clone(), Req::default()).await.0, StatusCode::OK);
    call(&t, "PATCH", "/api/v1/me/projects/secret-lab", as_cookie(Some(&cookie)), json!({ "visibility": "private" })).await;
    assert_eq!(raw(&t, url2, Req::default()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(raw(&t, "/api/v1/runs/secret-lab/r1/raw/metrics".into(), Req::default()).await.0, StatusCode::UNAUTHORIZED);
}

/// Every page of `GET /api/v1/manifests`, following `next_cursor`: the run ids in order and the page count.
async fn list_pages(t: &T, query: String, r: Req<'_>, limit: usize) -> Result<(Vec<String>, usize), (StatusCode, Value)> {
    let (mut ids, mut cursor, mut pages) = (Vec::<String>::new(), None::<String>, 0usize);
    let mut seen_total;
    loop {
        let mut uri = format!("/api/v1/manifests?limit={limit}{query}");
        if let Some(c) = &cursor {
            uri += &format!("&cursor={}", c.replace('/', "%2F"));
        }
        let (code, h, v) = call(t, "GET", &uri, r.clone(), Value::Null).await;
        if code != StatusCode::OK {
            return Err((code, v));
        }
        assert_eq!(h["cache-control"], "no-store");
        let page: Vec<String> = v["manifests"].as_array().unwrap().iter().map(|m| m["run"].as_str().unwrap().to_string()).collect();
        assert!(page.len() <= limit.clamp(1, 200), "a page is at most the limit");
        assert!(v["server"] == true && v["errors"].as_array().unwrap().is_empty());
        seen_total = v["total"].as_u64().unwrap();
        ids.extend(page);
        pages += 1;
        match v["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
        assert!(pages < 100);
    }
    assert_eq!(seen_total as usize, ids.len(), "total is the number of runs listed");
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted, ids, "pages are in id order with no repeats");
    Ok((ids, pages))
}

/// `GET /api/v1/manifests` lists exactly the runs `/api/index` lists, under the same rule for
/// every kind of requester, in pages bounded by `limit`.
#[tokio::test]
async fn the_manifest_listing_shows_what_the_index_shows() {
    let t = app("listing");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    let (other, _) = signed_in(&t, "you@x.org").await;
    let me = || as_cookie(Some(&cookie));
    call(&t, "POST", "/api/v1/me/projects", me(), json!({ "name": "secret-lab" })).await;
    call(&t, "POST", "/api/v1/me/projects", me(), json!({ "name": "open-lab", "visibility": "public" })).await;
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", me(), json!({ "project": "secret-lab", "label": "ci" })).await;
    let token = tk["token"].as_str().unwrap().to_string();
    let (_, _, tk2) = call(&t, "POST", "/api/v1/me/tokens", me(), json!({ "project": "open-lab", "label": "ci" })).await;
    let token2 = tk2["token"].as_str().unwrap().to_string();
    for (project_token, runs) in [(&token, 5), (&token2, 7)] {
        for r in 0..runs {
            let (c, _, _) = call(&t, "POST", &format!("/api/v1/runs/r{r}/log"), Req { token: Some(project_token), ..Default::default() }, json!({ "step": 1, "loss": 0.5, "lr": 0.1 })).await;
            assert_eq!(c, StatusCode::OK);
        }
    }
    // an anonymous project (a board URL), listed only by name
    let (_, _, np) = call(&t, "POST", "/api/v1/projects", Req::default(), Value::Null).await;
    let anon = np["project"].as_str().unwrap().to_string();
    let (c, _, _) = call(&t, "POST", &format!("/api/v1/runs/{anon}/a/log"), Req { token: np["token"].as_str(), ..Default::default() }, json!({ "step": 1, "loss": 1 })).await;
    assert_eq!(c, StatusCode::OK);

    let index_ids = |v: &Value| {
        let mut ids: Vec<String> = v["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    };
    // the same ids as /api/index for: signed out, the owner, someone else, a project token, ?project=
    let anon_q = format!("&project={anon}");
    for (what, query, req) in [
        ("signed out", String::new(), Req::default()),
        ("owner", String::new(), as_cookie(Some(&cookie))),
        ("other account", String::new(), as_cookie(Some(&other))),
        ("project token", String::new(), Req { token: Some(&token), ..Default::default() }),
        ("anonymous project by name", anon_q, Req::default()),
        ("public project by name", "&project=open-lab".to_string(), Req::default()),
        ("filter", "&filter=r1".to_string(), as_cookie(Some(&cookie))),
    ] {
        let index_uri = if query.is_empty() { "/api/index".to_string() } else { format!("/api/index?{}", &query[1..]) };
        let (code, _, idx) = call(&t, "GET", &index_uri, req.clone(), Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{what}");
        for limit in [1, 3, 200] {
            let (ids, pages) = list_pages(&t, query.clone(), req.clone(), limit).await.unwrap_or_else(|e| panic!("{what}: {e:?}"));
            assert_eq!(ids, index_ids(&idx), "{what}, limit {limit}");
            if limit == 3 && ids.len() > 3 {
                assert!(pages > 1, "{what}: paged");
            }
        }
    }
    // what each requester sees, spelled out
    let (ids, _) = list_pages(&t, String::new(), as_cookie(Some(&cookie)), 200).await.unwrap();
    assert_eq!(ids.len(), 12, "the owner: both projects' runs, not the anonymous project: {ids:?}");
    assert_eq!(list_pages(&t, String::new(), Req::default(), 200).await.unwrap().0.len(), 7, "signed out: the public project only");
    // a private project is refused to everyone else, as the index refuses it
    for (query, req) in [("&project=secret-lab", Req::default()), ("&project=secret-lab", as_cookie(Some(&other)))] {
        let (code, _, _) = call(&t, "GET", &format!("/api/index?{}", &query[1..]), req.clone(), Value::Null).await;
        let got = list_pages(&t, query.to_string(), req, 10).await.unwrap_err();
        assert_eq!(got.0, code);
    }
    // the limit is bounded and checked
    let (_, _, v) = call(&t, "GET", "/api/v1/manifests?limit=0", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(v["manifests"].as_array().unwrap().len(), 1, "limit 0 is 1");
    let (_, _, v) = call(&t, "GET", "/api/v1/manifests?limit=999999999", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(v["manifests"].as_array().unwrap().len(), 12, "a huge limit is the page maximum, not unbounded");
    let (code, _, _) = call(&t, "GET", "/api/v1/manifests?limit=-1", as_cookie(Some(&cookie)), Value::Null).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    // a manifest in the listing is the run's manifest
    let (_, _, one) = call(&t, "GET", "/api/v1/manifests?project=open-lab&limit=1", Req::default(), Value::Null).await;
    let m = &one["manifests"][0];
    let (_, _, alone) = call(&t, "GET", &format!("/api/v1/runs/{}/manifest", m["run"].as_str().unwrap()), Req::default(), Value::Null).await;
    assert_eq!(m, &alone);
}

/// Review r14-07: ending a session (logout, or revoking it from another) moves the epoch of the
/// account's projects, so a raw URL minted in that session dies with it.
#[tokio::test]
async fn ending_a_session_kills_the_raw_urls_it_minted() {
    let t = app("endses");
    let (cookie, _) = signed_in(&t, "me@x.org").await;
    call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(&cookie)), json!({ "name": "end-lab" })).await;
    let (_, _, tk) = call(&t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": "end-lab", "label": "ci" })).await;
    let token = tk["token"].as_str().unwrap().to_string();
    call(&t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, json!({ "step": 0, "loss": 0.5 })).await;
    let mint = |c: String| {
        let t = &t;
        async move {
            let (code, _, u) = call(t, "GET", "/api/v1/runs/end-lab/r1/raw/metrics/url", as_cookie(Some(&c)), Value::Null).await;
            assert_eq!(code, StatusCode::OK, "{u}");
            u["url"].as_str().unwrap().strip_prefix("http://obs.test").unwrap().to_string()
        }
    };

    // the stolen session mints a URL; the owner, from another session, ends it
    let (second, _) = signed_in(&t, "me@x.org").await;
    let url = mint(cookie.clone()).await;
    assert_eq!(raw(&t, url.clone(), Req::default()).await.0, StatusCode::OK, "alive while the session is");
    let (_, _, me) = call(&t, "GET", "/api/v1/me", as_cookie(Some(&second)), Value::Null).await;
    for s in me["sessions"].as_array().unwrap().iter().filter(|s| s["current"] == false) {
        let sid = s["id"].as_str().unwrap();
        assert_eq!(call(&t, "DELETE", &format!("/api/v1/me/sessions/{sid}"), as_cookie(Some(&second)), Value::Null).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(raw(&t, url, Req::default()).await.0, StatusCode::FORBIDDEN, "ending the session killed its URL");

    // logout does the same
    let url = mint(second.clone()).await;
    assert_eq!(raw(&t, url.clone(), Req::default()).await.0, StatusCode::OK);
    assert_eq!(call(&t, "POST", "/api/v1/auth/logout", as_cookie(Some(&second)), Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(raw(&t, url, Req::default()).await.0, StatusCode::FORBIDDEN, "logout killed its URL");
}

/// `GET /api/v1/explore`: owned public projects with runs, newest first, a card each; never a private,
/// unowned or anonymous project, and never the owner's account id or anything of a run but its
/// metric names and one downsampled series. Readable by the landing page's origin, no credentials.
#[tokio::test]
async fn explore_lists_public_boards_only() {
    let t = app("explore");
    let (ada, ada_id) = signed_in(&t, "ada@example.org").await;
    let (bob, bob_id) = signed_in(&t, "bob@example.org").await;
    assert_eq!(call(&t, "PATCH", "/api/v1/me", as_cookie(Some(&ada)), json!({ "handle": "ada" })).await.0, StatusCode::OK);
    let log = |token: String, rows: Vec<Value>| {
        let t = &t;
        async move {
            for r in rows {
                let (c, _, v) = call(t, "POST", "/api/v1/runs/r1/log", Req { token: Some(&token), ..Default::default() }, r).await;
                assert_eq!(c, StatusCode::OK, "{v}");
            }
        }
    };
    let mint = |cookie: String, project: &'static str| {
        let t = &t;
        async move {
            let (c, _, tk) = call(t, "POST", "/api/v1/me/tokens", as_cookie(Some(&cookie)), json!({ "project": project })).await;
            assert_eq!(c, StatusCode::CREATED, "{tk}");
            tk["token"].as_str().unwrap().to_string()
        }
    };
    for (cookie, name, vis) in [(&ada, "open-lab", "public"), (&ada, "closed-lab", "private"), (&bob, "bob-open", "public"), (&bob, "bob-empty", "public")] {
        let (c, _, v) = call(&t, "POST", "/api/v1/me/projects", as_cookie(Some(cookie)), json!({ "name": name, "visibility": vis })).await;
        assert_eq!(c, StatusCode::CREATED, "{v}");
    }
    let rows: Vec<Value> = (0..100).map(|i| json!({ "step": i, "train/loss": 5.0 / (1.0 + i as f64), "acc": i as f64 / 100.0, "_runtime": i })).collect();
    log(mint(ada.clone(), "open-lab").await, rows.clone()).await;
    log(mint(ada.clone(), "closed-lab").await, rows.clone()).await;
    // bob's run is written last: newest first
    tokio::time::sleep(Duration::from_millis(1100)).await;
    log(mint(bob.clone(), "bob-open").await, vec![json!({ "step": 0, "val_loss": 2.0 }), json!({ "step": 1, "val_loss": 1.5 })]).await;
    // an anonymous project (unowned, open to anyone with its URL) with data
    let (_, _, anon) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await;
    log(anon["token"].as_str().unwrap().to_string(), rows.clone()).await;
    let anon_name = anon["project"].as_str().unwrap().to_string();

    // as the landing page asks: another origin, cross-site, no cookie
    let get = |uri: &str| {
        let req = Request::builder().method("GET").uri(uri).header("host", "obs.test").header("origin", "https://modgrad.com").header("sec-fetch-site", "cross-site").body(Body::empty()).unwrap();
        let app = t.app.clone();
        async move {
            let r = app.oneshot(req).await.unwrap();
            let (c, h) = (r.status(), r.headers().clone());
            let b = to_bytes(r.into_body(), 1 << 24).await.unwrap();
            (c, h, String::from_utf8(b.to_vec()).unwrap())
        }
    };
    let (c, h, text) = get("/api/v1/explore").await;
    assert_eq!(c, StatusCode::OK, "{text}");
    assert_eq!(h.get("access-control-allow-origin").unwrap(), "https://modgrad.com");
    assert!(h.get("access-control-allow-credentials").is_none());
    let v: Value = serde_json::from_str(&text).unwrap();
    let names: Vec<&str> = v["projects"].as_array().unwrap().iter().map(|p| p["project"].as_str().unwrap()).collect();
    assert_eq!(names, ["bob-open", "open-lab"], "public with runs, newest first: {text}");
    assert_eq!(v["total"], 2);
    for secret in ["closed-lab", "bob-empty", anon_name.as_str(), &ada_id, &bob_id, "acct_", "ada@example.org", "hostname"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    let open = &v["projects"][1];
    assert_eq!((open["owner"].as_str(), open["runs"].as_u64(), open["run"].as_str()), (Some("ada"), Some(1), Some("open-lab/r1")));
    assert!(open["last_unix"].is_f64() && open["description"].is_null());
    assert_eq!(open["series"]["key"], "train/loss");
    let steps = open["series"]["step"].as_array().unwrap();
    assert!(steps.len() <= 64 && steps.len() >= 60 && steps.last().unwrap() == 99, "{}", open["series"]);
    assert_eq!(open["metrics"][0], "train/loss");
    assert!(!open["metrics"].to_string().contains("_runtime"));
    assert!(v["projects"][0]["owner"].is_null(), "bob has no handle");
    assert_eq!(v["projects"][0]["series"]["key"], "val_loss");
    // the CORS header is on this route alone
    for other in ["/api/index", "/api/v1/u/ada"] {
        let (c, h, _) = get(other).await;
        assert_eq!(c, StatusCode::OK);
        assert!(h.get("access-control-allow-origin").is_none(), "{other}");
    }

    // pages: limit is clamped to 1..=50
    let (_, _, p1) = get("/api/v1/explore?limit=1").await;
    let p1: Value = serde_json::from_str(&p1).unwrap();
    assert_eq!((p1["projects"].as_array().unwrap().len(), p1["next_offset"].as_u64()), (1, Some(1)));
    let (_, _, p2) = get("/api/v1/explore?limit=1&offset=1").await;
    let p2: Value = serde_json::from_str(&p2).unwrap();
    assert_eq!((p2["projects"][0]["project"].as_str(), p2["next_offset"].as_u64()), (Some("open-lab"), None));
    let (_, _, big) = get("/api/v1/explore?limit=1000").await;
    assert_eq!(serde_json::from_str::<Value>(&big).unwrap()["limit"], 50);
    assert_eq!(get("/api/v1/explore?limit=x").await.0, StatusCode::BAD_REQUEST);

    // the owner's description: plain text, one line, at most 200 characters
    let me = as_cookie(Some(&ada));
    for bad in ["x".repeat(201), "two\nlines".into(), "bidi \u{202E}trick".into()] {
        let (c, _, e) = call(&t, "PATCH", "/api/v1/me/projects/open-lab", me.clone(), json!({ "description": bad })).await;
        assert_eq!(c, StatusCode::BAD_REQUEST, "{e}");
    }
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me/projects/open-lab", as_cookie(Some(&bob)), json!({ "description": "mine now" })).await;
    assert_eq!(c, StatusCode::NOT_FOUND, "not the owner");
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me/projects/open-lab", me.clone(), json!({})).await;
    assert_eq!(c, StatusCode::BAD_REQUEST, "nothing to change");
    let (c, _, v) = call(&t, "PATCH", "/api/v1/me/projects/open-lab", me.clone(), json!({ "description": "  Small <b>CTM</b> runs  " })).await;
    assert_eq!((c, v["description"].as_str(), v["visibility"].as_str()), (StatusCode::OK, Some("Small <b>CTM</b> runs"), Some("public")), "{v}");
    let (_, _, text) = get("/api/v1/explore").await;
    assert!(text.contains("Small <b>CTM</b> runs"), "shown at once, as text (the client escapes it): {text}");
    let (_, _, mine) = call(&t, "GET", "/api/v1/me", me.clone(), Value::Null).await;
    assert!(mine["projects"].as_array().unwrap().iter().any(|p| p["description"] == "Small <b>CTM</b> runs"));
    let (_, _, prof) = call(&t, "GET", "/api/v1/u/ada", Req::default(), Value::Null).await;
    assert_eq!(prof["projects"][0]["description"], "Small <b>CTM</b> runs");
    // an anonymous board claimed and then made public by its owner shows (claiming made it private)
    let (c, _, v) = call(&t, "POST", "/api/v1/me/claim", me.clone(), json!({ "project": anon_name, "token": anon["token"] })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let (_, _, text) = get("/api/v1/explore").await;
    assert!(!text.contains(&anon_name), "claimed, still private: {text}");
    let (c, _, _) = call(&t, "PATCH", &format!("/api/v1/me/projects/{anon_name}"), me.clone(), json!({ "visibility": "public" })).await;
    assert_eq!(c, StatusCode::OK);
    let (_, _, v) = get("/api/v1/explore").await;
    let v: Value = serde_json::from_str(&v).unwrap();
    let card = v["projects"].as_array().unwrap().iter().find(|p| p["project"] == anon_name.as_str()).unwrap_or_else(|| panic!("claimed and public: {v}"));
    assert_eq!(card["owner"], "ada");
    // a second, unclaimed anonymous board with data stays out (it is not owned, cached or not)
    let (_, _, anon2) = call(&t, "POST", "/api/v1/projects", Req { no_origin: true, ..Default::default() }, Value::Null).await;
    log(anon2["token"].as_str().unwrap().to_string(), rows.clone()).await;
    let (_, _, text) = get("/api/v1/explore").await;
    assert!(!text.contains(anon2["project"].as_str().unwrap()), "unclaimed: {text}");
    // a stale session changes neither
    t.auth.backdate_session(&ada, 3600.0);
    let (c, _, e) = call(&t, "PATCH", "/api/v1/me/projects/open-lab", me.clone(), json!({ "description": "stale" })).await;
    assert_eq!((c, e["code"].as_str()), (StatusCode::FORBIDDEN, Some("reauth")), "{e}");

    // made private: gone from Explore at once (the cache is cleared)
    let (c, _, _) = call(&t, "PATCH", "/api/v1/me/projects/bob-open", as_cookie(Some(&bob)), json!({ "visibility": "private" })).await;
    assert_eq!(c, StatusCode::OK);
    let (_, _, text) = get("/api/v1/explore").await;
    assert!(!text.contains("bob-open") && text.contains("open-lab"), "{text}");
}
