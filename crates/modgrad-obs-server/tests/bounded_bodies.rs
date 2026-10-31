//! Review r16, R16-01: a request body is authorised before it is read, and parsed under limits.
//! Before, `Bytes` read and `parse_body` built a `Value` first: a body of 131k tiny rows (just
//! under 1 MiB) inflated to ~150 MB, from a caller with no token; eight at once killed the server.

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{Request, StatusCode};
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, bounded, open};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

/// `reserved()` is process-wide: tests that look at it take turns.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn app(tag: &str) -> Router {
    static N: AtomicUsize = AtomicUsize::new(0);
    let root: PathBuf = std::env::temp_dir().join(format!("obs-bounded-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap();
    router(AppState::new(ingest, read, Some(root.clone()), auth).with_boards(root.join("boards")).with_mailer(Arc::new(modgrad_obs_server::mail::MemoryMailer::default())))
}

/// A body made of `n` pieces, counting how many were pulled: 0 means the handler never read it.
fn counted(piece: &'static [u8], n: usize) -> (Body, Arc<AtomicUsize>) {
    let pulled = Arc::new(AtomicUsize::new(0));
    let p2 = pulled.clone();
    let s = futures_util::stream::iter((0..n).map(move |_| {
        p2.fetch_add(1, Ordering::SeqCst);
        Ok::<_, Infallible>(Bytes::from_static(piece))
    }));
    (Body::from_stream(s), pulled)
}

async fn call(app: &Router, method: &str, uri: &str, token: Option<&str>, ip: &str, body: Body) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "obs.test").header("x-real-ip", ip);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let r = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let c = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 24).await.unwrap();
    (c, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
}

async fn project(app: &Router, ip: &str) -> String {
    project_named(app, ip).await.1
}

async fn project_named(app: &Router, ip: &str) -> (String, String) {
    let (c, v) = call(app, "POST", "/api/v1/projects", None, ip, Body::from("{}")).await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
    (v["project"].as_str().unwrap().to_string(), v["token"].as_str().unwrap().to_string())
}

fn rows(n: usize) -> String {
    format!("[{}]", vec![r#"{"a":1}"#; n].join(","))
}

#[tokio::test]
async fn the_credential_is_checked_before_the_body_is_read() {
    let _turn = SERIAL.lock().await;
    let a = app("auth");
    let tok = project(&a, "10.0.0.1").await;
    // 100 pieces of 8 KiB: pulled counts what the handler read
    let big: &'static [u8] = &[b' '; 8192];
    for (what, method, uri, token) in [
        ("log, no token", "POST", "/api/v1/runs/x/log", None),
        ("log, a token that does not exist", "POST", "/api/v1/runs/x/log", Some("obsp_nope")),
        ("log, a token for another project", "POST", "/api/v1/runs/other-project/x/log", Some(tok.as_str())),
        ("text, no token", "POST", "/api/v1/runs/x/text", None),
        ("samples, no token", "POST", "/api/v1/runs/x/samples", None),
        ("finish, no token", "POST", "/api/v1/runs/x/finish", None),
        ("create, no token", "POST", "/api/v1/runs", None),
        ("board, no token", "PUT", "/api/v1/boards/b", None),
    ] {
        let (body, pulled) = counted(big, 100);
        let (c, v) = call(&a, method, uri, token, "10.0.0.2", body).await;
        assert!(c == StatusCode::UNAUTHORIZED || c == StatusCode::FORBIDDEN, "{what}: {c} {v}");
        assert_eq!(pulled.load(Ordering::SeqCst), 0, "{what}: the body was read before the credential was checked");
    }
    assert_eq!(bounded::reserved(), 0, "nothing was reserved for a refused caller");
}

#[tokio::test]
async fn a_rate_limited_project_request_is_refused_before_its_body() {
    let _turn = SERIAL.lock().await;
    let a = app("anon");
    let big: &'static [u8] = &[b' '; 8192];
    for _ in 0..modgrad_obs_server::portal::ANON_PER_IP_HOUR {
        project(&a, "10.1.0.1").await;
    }
    let (body, pulled) = counted(big, 100);
    let (c, v) = call(&a, "POST", "/api/v1/projects", None, "10.1.0.1", body).await;
    assert_eq!(c, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(pulled.load(Ordering::SeqCst), 0, "a caller over the limit has its body read");
    // another address is not affected
    project(&a, "10.1.0.2").await;
    // the body of a project request is a name, and small
    let (c, _) = call(&a, "POST", "/api/v1/projects", None, "10.1.0.3", Body::from(rows(5000))).await;
    assert!(c == StatusCode::PAYLOAD_TOO_LARGE || c == StatusCode::BAD_REQUEST, "{c}");
    let (c, _) = call(&a, "POST", "/api/v1/projects", None, "10.1.0.3", Body::from(vec![b' '; 8192])).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn rows_nodes_and_depth_are_limited_while_parsing() {
    let _turn = SERIAL.lock().await;
    let a = app("limits");
    let tok = project(&a, "10.2.0.1").await;
    let log = |body: String| {
        let (a, tok) = (a.clone(), tok.clone());
        async move { call(&a, "POST", "/api/v1/runs/r/log", Some(&tok), "10.2.0.2", Body::from(body)).await }
    };
    // the SDK batches 256 rows; 4,096 are accepted
    let (c, v) = log(rows(256)).await;
    assert_eq!((c, v["rows"].clone()), (StatusCode::OK, json!(256)), "{v}");
    let (c, v) = log(rows(4096)).await;
    assert_eq!((c, v["rows"].clone()), (StatusCode::OK, json!(4096)), "{v}");
    // one over: 413, naming the limit
    let (c, v) = log(rows(4097)).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert!(v["error"].as_str().unwrap().contains("4096 rows"), "{v}");
    // the body that killed the server: ~131k rows under 1 MiB
    let killer = format!("[{}{{\"a\":1}}]", r#"{"a":1},"#.repeat((1 << 20) / 8 - 2));
    assert!(killer.len() < 1 << 20);
    let (c, _) = log(killer).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    // the same as NDJSON, and an envelope's rows
    let (c, _) = log(r#"{"a":1}"#.repeat(1).to_string() + &"\n{\"a\":1}".repeat(5000)).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let (c, _) = log(format!("{{\"rows\":{}}}", rows(5000))).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    // one row of too many values, and one nested too deep
    let wide = format!("{{{}}}", (0..70_000).map(|i| format!("\"k{i}\":1")).collect::<Vec<_>>().join(","));
    let (c, _) = log(wide).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let (c, _) = log(format!("{}1{}", "[".repeat(100), "]".repeat(100))).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    // a refused parse gives its reservation back
    assert_eq!(bounded::reserved(), 0);
    // not JSON at all still teaches
    let (c, v) = log("{nope".into()).await;
    assert_eq!(c, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("NDJSON"), "{v}");
}

#[tokio::test]
async fn a_text_body_is_stored_in_batches_and_loses_nothing() {
    let _turn = SERIAL.lock().await;
    let a = app("text");
    let (proj, tok) = project_named(&a, "10.3.0.1").await;
    // 10,000 metric lines (past TEXT_BATCH_ROWS), some prose, one very long line
    let mut t = String::new();
    for i in 0..10_000 {
        t += &format!("step {i}: loss {}\n", i as f64 / 10.0);
        if i % 1000 == 0 {
            t += "starting a new phase\n";
        }
    }
    t += &"x".repeat(100_000);
    let (c, v) = call(&a, "POST", "/api/v1/runs/t/text?events=unparsed", Some(&tok), "10.3.0.2", Body::from(t)).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!((v["rows"].clone(), v["lines"].clone(), v["unparsed"].clone()), (json!(10_000), json!(10_011), json!(11)), "{v}");
    assert_eq!(v["unparsed_sample"].as_array().unwrap().len(), 3);
    let (c, h) = call(&a, "GET", &format!("/api/v1/runs/{proj}/t/history?keys=loss"), None, "10.3.0.2", Body::empty()).await;
    assert_eq!(c, StatusCode::OK, "{h}");
    assert_eq!(h["steps"].as_array().unwrap().len(), 10_000);
    assert_eq!(h["columns"]["loss"][9999], json!(999.9));
    // an empty body still creates the run
    let (c, v) = call(&a, "POST", "/api/v1/runs/empty/text", Some(&tok), "10.3.0.2", Body::from("no metrics here\n")).await;
    assert_eq!((c, v["created"].clone()), (StatusCode::OK, json!(true)), "{v}");
}

#[tokio::test]
async fn portal_bodies_are_small_and_bounded() {
    let _turn = SERIAL.lock().await;
    let a = app("portal");
    for (what, uri) in [("email", "/api/v1/auth/email"), ("consume", "/api/v1/auth/email/consume"), ("zafu", "/api/v1/auth/zafu/verify"), ("peek", "/api/v1/auth/link/peek"), ("passkey", "/api/v1/auth/passkey/login/verify")] {
        // over the route's byte limit: refused by the extractor, tokenless
        let (c, _) = call(&a, "POST", uri, None, "10.4.0.1", Body::from(vec![b' '; 70 << 10])).await;
        assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE, "{what}");
        // inside it, but 6,000 rows: refused by the parse limits
        let (c, _) = call(&a, "POST", uri, None, "10.4.0.1", Body::from(rows(6000))).await;
        assert!(c == StatusCode::BAD_REQUEST || c == StatusCode::PAYLOAD_TOO_LARGE, "{what}: {c}");
        // a normal body is read as before
        let (c, v) = call(&a, "POST", uri, None, "10.4.0.1", Body::from(r#"{"email":"a@example.org","token":"x"}"#)).await;
        assert!(c != StatusCode::PAYLOAD_TOO_LARGE, "{what}: {c} {v}");
    }
    assert_eq!(bounded::reserved(), 0);
}

#[tokio::test]
async fn boards_keep_their_caps_and_are_parsed_under_them() {
    let _turn = SERIAL.lock().await;
    let a = app("boards");
    let tok = project(&a, "10.5.0.1").await;
    let put = |name: &'static str, body: String| {
        let (a, tok) = (a.clone(), tok.clone());
        async move { call(&a, "PUT", &format!("/api/v1/boards/{name}"), Some(&tok), "10.5.0.2", Body::from(body)).await }
    };
    let (c, v) = put("ok", r#"{"title":"t","panels":[{"query":"loss","metric":"loss","runs":["r"]}]}"#.into()).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    // over MAX_BOARD: 413 by length; many tiny nodes under it: 413 by the node limit
    let (c, _) = put("big", format!("{{\"a\":\"{}\"}}", "x".repeat(1 << 20))).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let (c, _) = put("many", format!("{{\"a\":[{}0]}}", "1,".repeat(300_000))).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let (c, _) = put("deep", format!("{{\"a\":{}1{}}}", "[".repeat(40), "]".repeat(40))).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(bounded::reserved(), 0);
}
