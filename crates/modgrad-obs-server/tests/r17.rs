//! Review r17: R17-03 (a free-space floor on the data volume), R17-07 (no token is 401 whether or
//! not a private run exists), R17-09 (no email sign-in with `--mail log`).

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::mail::MemoryMailer;
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

fn mk(tag: &str, mailer: Option<MemoryMailer>) -> (Router, Auth, PathBuf) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!("obs-r17-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap().with_min_free(&root, 4 << 30);
    let mut st = AppState::new(ingest, read, Some(root.clone()), auth.clone());
    if let Some(m) = mailer {
        st = st.with_mailer(Arc::new(m));
    }
    (router(st), auth, root)
}

async fn send(app: &Router, method: &str, uri: &str, token: Option<&str>, body: &str) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "obs.test").header("origin", "http://obs.test");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let resp = app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let (code, h) = (resp.status(), resp.headers().clone());
    let bytes = to_bytes(resp.into_body(), 1 << 24).await.unwrap();
    (code, h, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
}

/// Review r17, R17-03: below the floor, new projects, runs and appends are 507 with Retry-After;
/// reads and finishing a run keep working; above it everything is as before.
#[tokio::test]
async fn disk_floor_refuses_new_data_and_keeps_reads() {
    let (app, auth, root) = mk("disk", None);
    // plenty free (as far as the server is told): a project, a run and a row
    auth.quota.disk.fake_free(Some(100 << 30));
    let (c, _, p) = send(&app, "POST", "/api/v1/projects", None, "{}").await;
    assert_eq!(c, StatusCode::CREATED, "{p}");
    let tok = p["token"].as_str().unwrap().to_string();
    let (c, _, v) = send(&app, "POST", "/api/v1/runs/a/log", Some(&tok), r#"{"loss": 1}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let run = v["run"].as_str().unwrap().to_string();

    // 1 MiB free against a 4 GiB floor
    auth.quota.disk.fake_free(Some(1 << 20));
    let (c, h, v) = send(&app, "POST", "/api/v1/projects", None, "{}").await;
    assert_eq!(c, StatusCode::INSUFFICIENT_STORAGE, "{v}");
    assert_eq!(h.get("retry-after").and_then(|v| v.to_str().ok()), Some("300"));
    assert_eq!(v["code"], "insufficient_storage");
    assert!(v["error"].as_str().unwrap().contains("retry"), "{v}");
    let (c, _, v) = send(&app, "POST", "/api/v1/runs/a/log", Some(&tok), r#"{"loss": 2}"#).await;
    assert_eq!(c, StatusCode::INSUFFICIENT_STORAGE, "append: {v}");
    let (c, _, v) = send(&app, "POST", "/api/v1/runs", Some(&tok), r#"{"name": "b"}"#).await;
    assert_eq!(c, StatusCode::INSUFFICIENT_STORAGE, "run creation: {v}");
    let (c, _, v) = send(&app, "PUT", &format!("/api/v1/runs/{run}/files/x.txt"), Some(&tok), "hello").await;
    assert_eq!(c, StatusCode::INSUFFICIENT_STORAGE, "upload: {v}");
    // reads and auth are untouched; so is finishing a run
    let (c, _, v) = send(&app, "GET", &format!("/api/v1/runs/{run}/history"), None, "").await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let (c, _, _) = send(&app, "GET", "/api/v1/auth/methods", None, "").await;
    assert_eq!(c, StatusCode::OK);
    let (c, _, v) = send(&app, "POST", &format!("/api/v1/runs/{run}/finish"), Some(&tok), r#"{"summary": {"loss": 1}}"#).await;
    assert_eq!(c, StatusCode::OK, "finish: {v}");

    // space came back
    auth.quota.disk.fake_free(Some(100 << 30));
    let (c, _, v) = send(&app, "POST", "/api/v1/runs/a/log", Some(&tok), r#"{"loss": 3}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    // a floor of 0 is off, whatever the volume says
    auth.quota.disk.set(&root, 0);
    auth.quota.disk.fake_free(Some(0));
    let (c, _, v) = send(&app, "POST", "/api/v1/projects", None, "{}").await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
}

/// The real `statvfs` answers for a real directory.
#[test]
fn free_bytes_asks_the_volume() {
    let n = modgrad_obs_server::quota::free_bytes(&std::env::temp_dir()).expect("statvfs");
    assert!(n > 0);
    assert!(modgrad_obs_server::quota::free_bytes(std::path::Path::new("/nonexistent/r17")).is_none());
}

/// Review r17, R17-07: outside `--dev`, a tokenless write is 401 for a run that exists with its own
/// token and for one that does not, so the status says nothing about private run names.
#[tokio::test]
async fn tokenless_write_is_401_whether_or_not_the_run_exists() {
    let (app, auth, _) = mk("oracle", None);
    auth.quota.disk.fake_free(Some(100 << 30));
    let (_, _, p) = send(&app, "POST", "/api/v1/projects", None, "{}").await;
    let (proj, tok) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    let (c, _, v) = send(&app, "POST", "/api/v1/runs", Some(&tok), r#"{"name": "secret"}"#).await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
    for name in ["secret", "guess"] {
        let (c, _, v) = send(&app, "POST", &format!("/api/v1/runs/{proj}/{name}/log"), None, r#"{"x": 1}"#).await;
        assert_eq!(c, StatusCode::UNAUTHORIZED, "{name}: {v}");
    }
}

/// Review r17, R17-09: with `--mail log` nothing could be delivered, so email sign-in is not
/// offered and the route says so; with a mailer that delivers it works as before.
#[tokio::test]
async fn log_mail_mode_does_not_offer_email_sign_in() {
    let (app, _, _) = mk("mail-log", None);
    let (c, _, v) = send(&app, "GET", "/api/v1/auth/methods", None, "").await;
    assert_eq!((c, v["email"].clone()), (StatusCode::OK, json!(false)), "{v}");
    let (c, _, v) = send(&app, "POST", "/api/v1/auth/email", None, r#"{"email": "a@example.org"}"#).await;
    assert_eq!(c, StatusCode::NOT_IMPLEMENTED, "{v}");
    assert!(v["error"].as_str().unwrap().contains("email sign-in is not enabled on this server"), "{v}");

    let mail = MemoryMailer::default();
    let (app, _, _) = mk("mail-on", Some(mail.clone()));
    let (_, _, v) = send(&app, "GET", "/api/v1/auth/methods", None, "").await;
    assert_eq!(v["email"], json!(true));
    let (c, _, v) = send(&app, "POST", "/api/v1/auth/email", None, r#"{"email": "a@example.org"}"#).await;
    assert_eq!(c, StatusCode::ACCEPTED, "{v}");
}
