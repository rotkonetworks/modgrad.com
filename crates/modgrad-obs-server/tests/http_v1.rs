//! v1 HTTP API tests: the axum `Router` is a tower `Service<Request>`, so
//! every request goes through `oneshot`; no sockets.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use futures_util::StreamExt;
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router, wandb_link};
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn tmp(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("obs-http-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn app(tag: &str, dev: bool) -> (Router, PathBuf) {
    let root = tmp(tag);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    std::fs::write(root.join("dashboard.html"), "<html>dash</html>").unwrap();
    let auth = Auth::open(&root, AuthConfig { dev, ..Default::default() }).unwrap();
    (router(AppState::new(ingest, read, Some(root.clone()), auth)), root)
}

async fn send(app: &Router, method: &str, uri: &str, token: Option<&str>, body: &str) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "obs.test");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    // no content-type on purpose: `curl -d` sends form-urlencoded
    let resp = app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let code = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 24).await.unwrap();
    (code, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
}

async fn history(app: &Router, run: &str) -> Value {
    let (c, v) = send(app, "GET", &format!("/api/v1/runs/{run}/history"), None, "").await;
    assert_eq!(c, StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn dev_mode_log_auto_creates_and_auto_steps() {
    let (app, _) = app("auto", true);
    let (c, v) = send(&app, "POST", "/api/v1/runs/exp/a/log", None, r#"{"loss": "3.5", "acc": "7.5%"}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(v["run"], "exp/a");
    assert_eq!(v["created"], true);
    assert_eq!(v["dashboard"], "http://obs.test/#run=exp%2Fa");
    send(&app, "POST", "/api/v1/runs/exp/a/log", None, r#"[{"loss": 3.0}, {"loss": 2.5, "train": {"lr": 0.1}}]"#).await;
    send(&app, "POST", "/api/v1/runs/exp%2Fa/log", None, "{\"step\": 10, \"loss\": 1}\n{\"loss\": 0.5}\n").await;
    let h = history(&app, "exp/a").await;
    assert_eq!(h["steps"], json!([0, 1, 2, 10, 11]));
    assert_eq!(h["columns"]["loss"], json!([3.5, 3.0, 2.5, 1.0, 0.5]));
    assert_eq!(h["columns"]["train/lr"][2], json!(0.1));
    assert_eq!(h["columns"]["acc"][0], json!(7.5));
}

#[tokio::test]
async fn resending_a_row_is_last_write_wins() {
    let (app, _) = app("idem", true);
    for v in [1.0, 1.0, 2.0] {
        send(&app, "POST", "/api/v1/runs/r/log", None, &json!({"step": 5, "loss": v}).to_string()).await;
    }
    let h = history(&app, "r").await;
    assert_eq!((h["steps"].clone(), h["columns"]["loss"].clone()), (json!([5]), json!([2.0])));
    // "next" after a re-send of an old step is still one past the max
    send(&app, "POST", "/api/v1/runs/r/log", None, r#"{"step": 2, "loss": 9}"#).await;
    send(&app, "POST", "/api/v1/runs/r/log", None, r#"{"loss": 0}"#).await;
    assert_eq!(history(&app, "r").await["steps"], json!([2, 5, 6]));
}

#[tokio::test]
async fn anonymous_project_flow() {
    let (app, _) = app("anon", false);
    let (c, p) = send(&app, "POST", "/api/v1/projects", None, "").await;
    assert_eq!(c, StatusCode::CREATED, "{p}");
    let (project, token) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    assert!(project.starts_with("anon-") && p["board"].as_str().unwrap().ends_with(&format!("#project={project}")));
    let (c, v) = send(&app, "POST", "/api/v1/runs/my-run/log", Some(&token), r#"{"loss": 0.5}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(v["run"], format!("{project}/my-run"));
    // hidden from the public index, visible by project
    let (_, idx) = send(&app, "GET", "/api/index", None, "").await;
    assert_eq!(idx["runs"].as_array().unwrap().len(), 0);
    let (_, idx) = send(&app, "GET", &format!("/api/index?project={project}"), None, "").await;
    assert_eq!(idx["runs"][0]["id"], format!("{project}/my-run"));
    // the token does not reach other projects
    let (c, e) = send(&app, "POST", "/api/v1/runs/other/x/log", Some(&token), r#"{"loss": 1}"#).await;
    assert_eq!(c, StatusCode::FORBIDDEN, "{e}");
    let claim = p["claim"].as_str().unwrap().trim_start_matches("http://obs.test");
    let (c, cl) = send(&app, "GET", claim, None, "").await;
    assert_eq!((c, cl["project"].as_str()), (StatusCode::OK, Some(project.as_str())));
}

#[tokio::test]
async fn errors_teach_and_auth_is_enforced() {
    let (app, _) = app("auth", false);
    let (c, e) = send(&app, "POST", "/api/v1/runs/p/r/log", None, r#"{"loss": 1}"#).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
    for k in ["error", "example", "help", "message"] {
        assert!(e[k].is_string(), "{k} missing: {e}");
    }
    assert!(e["example"].as_str().unwrap().contains("/api/v1/projects"));
    let (_, p) = send(&app, "POST", "/api/v1/projects", None, "").await;
    let tok = p["token"].as_str().unwrap();
    let (c, e) = send(&app, "POST", "/api/v1/runs/r/log", Some(tok), r#"{"step": -3, "loss": 1}"#).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    assert!(e["error"].as_str().unwrap().contains("non-negative") && e["example"].as_str().unwrap().contains("curl"), "{e}");
    let (c, e) = send(&app, "POST", "/api/v1/runs/r/log", Some(tok), "{not json").await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    assert!(e["error"].as_str().unwrap().contains("/text"), "{e}");
    let (c, v) = send(&app, "POST", "/api/v1/runs/r/log", Some(tok), r#"{"loss": 1, "note": "hi"}"#).await;
    assert_eq!(c, StatusCode::OK);
    assert_eq!(v["ignored"], json!(["note"]));
    let (c, e) = send(&app, "POST", "/api/v1/runs/r/zap", Some(tok), "{}").await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    assert!(e["error"].as_str().unwrap().contains(".../log"), "{e}");
    // legacy tokenless write routes are not mounted outside dev mode
    let (c, _) = send(&app, "POST", "/api/runs", None, r#"{"name": "x"}"#).await;
    assert!(c == StatusCode::NOT_FOUND || c == StatusCode::METHOD_NOT_ALLOWED, "{c}");
    // the token store is never served (the metadata store, or a JSON store before or after its import)
    for p in ["/.obs-meta.sqlite", "/.obs-meta.sqlite-wal", "/.obs-auth.json", "/.obs-auth.json.migrated"] {
        let (c, _) = send(&app, "GET", p, None, "").await;
        assert_eq!(c, StatusCode::NOT_FOUND, "{p}");
    }
    let (c, t) = send(&app, "GET", "/api/v1", None, "").await;
    assert_eq!(c, StatusCode::OK);
    assert!(t.as_str().unwrap().contains("POST /api/v1/runs/<id>/log"));
}

#[tokio::test]
async fn explicit_create_mints_a_run_token() {
    let (app, _) = app("create", true);
    let (c, v) = send(&app, "POST", "/api/v1/runs", None, r#"{"name": "a", "project": "p", "config": {"lr": 0.1}, "meta": {"git": "abc123", "hostname": "box"}}"#).await;
    assert_eq!(c, StatusCode::CREATED, "{v}");
    assert_eq!(v["run"], "p/a");
    let rt = v["token"].as_str().unwrap().to_string();
    // protected now: tokenless writes conflict even in dev mode, the token works
    let (c, _) = send(&app, "POST", "/api/v1/runs/p/a/log", None, r#"{"x": 1}"#).await;
    assert_eq!(c, StatusCode::CONFLICT);
    let (c, _) = send(&app, "POST", "/api/v1/runs/p/a/log", Some(&rt), r#"{"x": 1}"#).await;
    assert_eq!(c, StatusCode::OK);
    let (c, v) = send(&app, "POST", "/api/v1/runs", Some(&rt), r#"{"name": "p/a"}"#).await;
    assert_eq!((c, v["created"].clone(), v.get("token").is_none()), (StatusCode::OK, json!(false), true));
    let (_, cfg) = send(&app, "GET", "/api/v1/runs/p/a/config", None, "").await;
    // hostnames are not stored unless the server runs with --keep-hostnames (and never the server's own)
    assert_eq!((cfg["config"]["lr"].clone(), cfg["meta"]["git"].clone(), cfg["meta"]["hostname"].clone()), (json!(0.1), json!("abc123"), Value::Null));
    // envelope: config merge, events, summary, finish
    let (c, v) = send(&app, "POST", "/api/v1/runs/p/a/log", Some(&rt), r#"{"rows": [{"x": 2}], "events": ["ckpt"], "config": {"bs": 8}, "finish": {"exit_code": 0}}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let (_, cfg) = send(&app, "GET", "/api/v1/runs/p/a/config", None, "").await;
    assert_eq!((cfg["config"]["lr"].clone(), cfg["config"]["bs"].clone()), (json!(0.1), json!(8)));
    let (_, s) = send(&app, "GET", "/api/v1/runs/p/a/summary", None, "").await;
    assert_eq!((s["finished"].clone(), s["summary"]["exit_code"].clone()), (json!(true), json!(0)));
    let (_, ev) = send(&app, "GET", "/api/v1/runs/p/a/events", None, "").await;
    assert_eq!(ev[0]["text"], "ckpt");
}

#[tokio::test]
async fn text_ingest_parses_server_side() {
    let (app, _) = app("text", true);
    let log = "loading data\nstep 100: loss 2.5 acc 10%\nval_loss: 2.7\niter 200 | loss=2.1 | lr 3e-4\n";
    let (c, v) = send(&app, "POST", "/api/v1/runs/t/text?events=unparsed", None, log).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!((v["lines"].clone(), v["rows"].clone(), v["unparsed"].clone()), (json!(4), json!(3), json!(1)));
    let h = history(&app, "t").await;
    assert_eq!(h["steps"], json!([100, 200]));
    assert_eq!(h["columns"]["val_loss"][0], json!(2.7));
    let (_, ev) = send(&app, "GET", "/api/v1/runs/t/events", None, "").await;
    assert_eq!(ev[0]["text"], "loading data");
}

/// Read SSE frames until one of `kind` arrives; returns its data.
async fn next_event(body: &mut (impl futures_util::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin), buf: &mut String, kind: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            while let Some(i) = buf.find("\n\n") {
                let frame: String = buf.drain(..i + 2).collect();
                let ev = frame.lines().find_map(|l| l.strip_prefix("event: ")).unwrap_or("");
                let data = frame.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or("null");
                if ev == kind {
                    return serde_json::from_str(data).unwrap();
                }
            }
            let chunk = body.next().await.expect("stream ended").unwrap();
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {kind} event within 5 s; buffer: {buf}"))
}

#[tokio::test]
async fn sse_pushes_new_runs_and_rows() {
    let (app, _) = app("sse", true);
    send(&app, "POST", "/api/v1/runs/s/old/log", None, r#"{"loss": 1}"#).await;
    let resp = app.clone().oneshot(Request::get("/api/v1/stream").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let mut body = resp.into_body().into_data_stream();
    let mut buf = String::new();
    let hello = next_event(&mut body, &mut buf, "hello").await;
    assert_eq!(hello["runs"][0]["run"], "s/old");
    assert!(hello["runs"][0]["updated_unix"].as_f64().unwrap() > 1e9);
    send(&app, "POST", "/api/v1/runs/s/new/log", None, r#"{"step": 0, "loss": 4}"#).await;
    let run = next_event(&mut body, &mut buf, "run").await;
    assert_eq!((run["run"].clone(), run["entry"]["id"].clone()), (json!("s/new"), json!("s/new")));
    send(&app, "POST", "/api/v1/runs/s/new/log", None, r#"[{"loss": 3}, {"loss": 2}]"#).await;
    // the create and the first append may be published separately: collect rows until step 2
    let mut steps: Vec<u64> = Vec::new();
    while !steps.contains(&2) {
        let rows = next_event(&mut body, &mut buf, "rows").await;
        assert_eq!(rows["run"], "s/new");
        assert!(rows["unix"].as_f64().unwrap() > 1e9);
        steps.extend(rows["rows"].as_array().unwrap().iter().map(|r| r["step"].as_u64().unwrap()));
    }
    assert!(steps.ends_with(&[1, 2]), "{steps:?}");
    send(&app, "POST", "/api/v1/runs/s/new/finish", None, r#"{"exit_code": 0}"#).await;
    let s = next_event(&mut body, &mut buf, "summary").await;
    assert_eq!((s["finished"].clone(), s["summary"]["summary"]["exit_code"].clone()), (json!(true), json!(0)));
}

#[tokio::test]
async fn sse_project_filter_hides_other_runs() {
    let (app, _) = app("ssef", true);
    let (_, p) = send(&app, "POST", "/api/v1/projects", None, "").await;
    let (project, tok) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    let resp = app.clone().oneshot(Request::get(format!("/api/v1/stream?project={project}")).body(Body::empty()).unwrap()).await.unwrap();
    let mut body = resp.into_body().into_data_stream();
    let mut buf = String::new();
    next_event(&mut body, &mut buf, "hello").await;
    send(&app, "POST", "/api/v1/runs/public/x/log", None, r#"{"loss": 1}"#).await;
    send(&app, "POST", "/api/v1/runs/mine/log", Some(&tok), r#"{"loss": 1}"#).await;
    let run = next_event(&mut body, &mut buf, "run").await;
    assert_eq!(run["run"], format!("{project}/mine"), "the public run must not reach a project stream");
}

#[tokio::test]
async fn saved_boards_are_served_by_name_only() {
    let root = tmp("boards");
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap();
    std::fs::create_dir_all(root.join("boards")).unwrap();
    std::fs::write(root.join("boards/loss-ab12.json"), r#"{"panels": [{"query": "loss{run=~\"a|b\"}"}]}"#).unwrap();
    std::fs::write(root.join("secret.json"), "{}").unwrap();
    let app = router(AppState::new(ingest, read, None, auth).with_boards(root.join("boards")));
    let (c, v) = send(&app, "GET", "/api/v1/boards/loss-ab12", None, "").await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(v["panels"][0]["query"], "loss{run=~\"a|b\"}");
    for bad in ["/api/v1/boards/nope", "/api/v1/boards/..%2Fsecret", "/api/v1/boards/.hidden", "/api/v1/boards/a%20b"] {
        let (c, _) = send(&app, "GET", bad, None, "").await;
        assert_eq!(c, StatusCode::NOT_FOUND, "{bad}");
    }
}

#[tokio::test]
async fn samples_are_stored_and_served() {
    let (app, root) = app("samples", false);
    let (_, p) = send(&app, "POST", "/api/v1/projects", None, "").await;
    let tok = p["token"].as_str().unwrap().to_string();
    let proj = p["project"].as_str().unwrap().to_string();
    // no token: refused like any write
    let (c, _) = send(&app, "POST", "/api/v1/runs/rl/samples", None, r#"{"completion": "x"}"#).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
    // the first write may be samples: the run is created; step defaults to the last history step (0)
    let (c, v) = send(&app, "POST", "/api/v1/runs/rl/samples", Some(&tok), r#"{"prompt": "2+2=", "completion": "5", "reward": 0}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!((v["samples"].as_u64(), v["created"].as_bool()), (Some(1), Some(true)));
    let run = v["run"].as_str().unwrap().to_string();
    send(&app, "POST", &format!("/api/v1/runs/{run}/log"), Some(&tok), r#"{"step": 10, "reward": 0.5}"#).await;
    let body = "{\"step\": 10, \"key\": \"eval\", \"prompt\": \"2+2=\", \"completion\": \"4\", \"reward\": 1, \"temperature\": 0.7}\n{\"prompt\": \"3+3=\", \"response\": \"6\"}\n";
    let (c, v) = send(&app, "POST", &format!("/api/v1/runs/{run}/samples"), Some(&tok), body).await;
    assert_eq!((c, v["samples"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    // a bad sample teaches
    let (c, v) = send(&app, "POST", &format!("/api/v1/runs/{run}/samples"), Some(&tok), r#"{"prompt": "no output"}"#).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("completion") && v["example"].as_str().unwrap().contains("/samples"), "{v}");
    // read back: all, by key, by step window, newest-limited
    let (c, v) = send(&app, "GET", &format!("/api/v1/runs/{run}/samples"), None, "").await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!((v["n"].as_u64(), v["steps"].clone(), v["keys"].clone()), (Some(3), json!([0, 10]), json!(["default", "eval"])));
    let s = v["samples"].as_array().unwrap();
    assert_eq!((s[1]["key"].as_str(), s[1]["meta"]["temperature"].as_f64(), s[2]["step"].as_u64(), s[2]["completion"].as_str()), (Some("eval"), Some(0.7), Some(10), Some("6")));
    let (_, v) = send(&app, "GET", &format!("/api/v1/runs/{run}/samples?key=eval"), None, "").await;
    assert_eq!(v["samples"].as_array().unwrap().len(), 1);
    let (_, v) = send(&app, "GET", &format!("/api/v1/runs/{run}/samples?from=5&limit=1"), None, "").await;
    assert_eq!(v["samples"].as_array().unwrap().iter().map(|x| x["completion"].clone()).collect::<Vec<_>>(), vec![json!("6")]);
    // the index advertises them; a run without samples has n_samples 0 and no file
    send(&app, "POST", "/api/v1/runs/plain/log", Some(&tok), r#"{"loss": 1}"#).await;
    let (_, idx) = send(&app, "GET", &format!("/api/index?project={proj}"), None, "").await;
    let n = |id: &str| idx["runs"].as_array().unwrap().iter().find(|r| r["id"] == id).map(|r| r["n_samples"].clone());
    assert_eq!(n(&run), Some(json!(3)));
    assert_eq!(n(&format!("{proj}/plain")), Some(json!(0)));
    assert!(!root.join("runs").join(&proj).join("plain").join("samples.jsonl").exists());
    let (c, _) = send(&app, "GET", "/api/v1/runs/nope/x/samples", None, "").await;
    assert_eq!(c, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn index_tracks_late_config_and_array_only_steps() {
    let (app, _root) = app("late-config", true);
    let (c, v) = send(&app, "POST", "/api/v1/runs/late/log", None, r#"{"rows": [{"step": 0, "loss": 1.0}, {"step": 1, "loss": 0.9}], "config": {"lr": 1}}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let entry = |v: &Value| v["runs"].as_array().unwrap().iter().find(|e| e["id"] == "late").cloned().unwrap();
    let (_, idx) = send(&app, "GET", "/api/index", None, "").await;
    assert_eq!(entry(&idx)["config"]["lr"], 1, "{idx}");
    // config changed after the first rows
    let (c, v) = send(&app, "POST", "/api/v1/runs/late/log", None, r#"{"config": {"lr": 2, "warmup": 100}}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let (_, idx) = send(&app, "GET", "/api/index", None, "").await;
    let e = entry(&idx);
    assert_eq!((e["config"]["lr"].clone(), e["config"]["warmup"].clone()), (json!(2), json!(100)), "{e}");
    // the last row holds only a histogram: it still counts as a logged step
    let (c, v) = send(&app, "POST", "/api/v1/runs/late/log", None, r#"{"step": 5, "grad": {"histogram": {"edges": [0, 1, 2], "counts": [3, 4]}}}"#).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let (_, idx) = send(&app, "GET", "/api/index", None, "").await;
    assert_eq!(entry(&idx)["last_step"], 5, "{}", entry(&idx));
    // and an auto-step row continues after it
    send(&app, "POST", "/api/v1/runs/late/log", None, r#"{"loss": 0.5}"#).await;
    let (_, idx) = send(&app, "GET", "/api/index", None, "").await;
    assert_eq!(entry(&idx)["last_step"], 6, "{}", entry(&idx));
}

#[tokio::test]
async fn sse_resends_the_entry_when_config_changes() {
    let (app, _) = app("ssecfg", true);
    send(&app, "POST", "/api/v1/runs/c/log", None, r#"{"rows": [{"step": 0, "loss": 1}], "config": {"lr": 1}}"#).await;
    let resp = app.clone().oneshot(Request::get("/api/v1/stream").body(Body::empty()).unwrap()).await.unwrap();
    let mut body = resp.into_body().into_data_stream();
    let mut buf = String::new();
    next_event(&mut body, &mut buf, "hello").await;
    send(&app, "POST", "/api/v1/runs/c/log", None, r#"{"config": {"lr": 2}}"#).await;
    let run = next_event(&mut body, &mut buf, "run").await;
    assert_eq!((run["run"].clone(), run["entry"]["config"]["lr"].clone()), (json!("c"), json!(2)), "{run}");
    // an array-only step re-sends it too, with the step counted
    send(&app, "POST", "/api/v1/runs/c/log", None, r#"{"step": 7, "g": {"histogram": {"edges": [0, 1], "counts": [2]}}}"#).await;
    let run = next_event(&mut body, &mut buf, "run").await;
    assert_eq!((run["entry"]["last_step"].clone(), run["entry"]["arrays"]["g"]["kind"].clone()), (json!(7), json!("histogram")), "{run}");
}

#[tokio::test]
async fn sse_streams_new_samples() {
    let (app, _) = app("ssesamples", true);
    send(&app, "POST", "/api/v1/runs/s/log", None, r#"{"rows": [{"step": 0, "loss": 1}]}"#).await;
    let resp = app.clone().oneshot(Request::get("/api/v1/stream").body(Body::empty()).unwrap()).await.unwrap();
    let mut body = resp.into_body().into_data_stream();
    let mut buf = String::new();
    next_event(&mut body, &mut buf, "hello").await;
    send(&app, "POST", "/api/v1/runs/s/samples", None, r#"{"step": 0, "prompt": "2+2=", "completion": "5"}"#).await;
    let ev = next_event(&mut body, &mut buf, "samples").await;
    assert_eq!((ev["run"].clone(), ev["n"].clone(), ev["samples"][0]["completion"].clone()), (json!("s"), json!(1), json!("5")), "{ev}");
    // each event carries only the new lines, and the run's running count
    send(&app, "POST", "/api/v1/runs/s/samples", None, r#"[{"step": 1, "key": "eval", "prompt": "2+2=", "completion": "4", "reward": 1}, {"step": 1, "key": "eval", "prompt": "3+3=", "completion": "6"}]"#).await;
    let ev = next_event(&mut body, &mut buf, "samples").await;
    let got: Vec<_> = ev["samples"].as_array().unwrap().iter().map(|s| (s["key"].clone(), s["completion"].clone())).collect();
    assert_eq!((ev["run"].clone(), ev["n"].clone()), (json!("s"), json!(3)), "{ev}");
    assert_eq!(got, vec![(json!("eval"), json!("4")), (json!("eval"), json!("6"))], "{ev}");
    assert_eq!(ev["samples"][0]["reward"], json!(1.0), "{ev}");
    send(&app, "POST", "/api/v1/runs/s/samples", None, r#"{"step": 2, "completion": "again"}"#).await;
    let ev = next_event(&mut body, &mut buf, "samples").await;
    assert_eq!((ev["n"].clone(), ev["samples"].as_array().map(Vec::len)), (json!(4), Some(1)), "{ev}");
}

/// GET with extra headers; (status, headers, body text).
async fn get_with(app: &Router, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut b = Request::builder().method("GET").uri(uri).header("host", "obs.test");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let (code, h) = (resp.status(), resp.headers().clone());
    (code, h, String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 24).await.unwrap()).into())
}

const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

#[tokio::test]
async fn root_serves_dashboard_html_else_the_apps_index() {
    let (app, root) = app("slash", true);
    let html = |b: &str| (StatusCode::OK, b.to_string());
    let get = |app: Router| async move { let (c, _, b) = get_with(&app, "/", &[("accept", BROWSER)]).await; (c, b) };
    assert_eq!(get(app.clone()).await, html("<html>dash</html>"));
    // a static dir that is the built app (obs/web/dist) has index.html only
    std::fs::remove_file(root.join("dashboard.html")).unwrap();
    std::fs::write(root.join("index.html"), "<html>app</html>").unwrap();
    assert_eq!(get(app.clone()).await, html("<html>app</html>"));
    // the app's own paths still get the page
    assert_eq!(get_with(&app, "/login", &[]).await.2, "<html>app</html>");
    // a store root served as static files hands out only what the dashboard reads (review r5)
    std::fs::write(root.join("ssh_host_ed25519"), "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
    std::fs::write(root.join("notes.txt"), "x").unwrap();
    for p in ["/ssh_host_ed25519", "/ssh_host_ed25519.pub", "/notes.txt"] {
        assert_eq!(get_with(&app, p, &[]).await.0, StatusCode::NOT_FOUND, "{p}");
    }
}

#[tokio::test]
async fn a_cold_client_is_led_to_the_quickstart() {
    let (app, _) = app("cold", false);
    // curl's `*/*`, no Accept at all, text/plain: the quickstart, URL filled in
    for accept in [Some("*/*"), None, Some("text/plain"), Some("text/markdown, */*")] {
        let hs: Vec<(&str, &str)> = accept.map(|a| ("accept", a)).into_iter().collect();
        let (c, h, body) = get_with(&app, "/", &hs).await;
        assert_eq!(c, StatusCode::OK);
        assert!(h["content-type"].to_str().unwrap().starts_with("text/plain"), "{accept:?}");
        assert!(body.contains("QUICKSTART") && body.contains("curl -sX POST http://obs.test/api/v1/projects"), "{accept:?}: {body}");
        assert!(!body.contains("{base}"));
        assert_eq!(h["vary"], "Accept");
    }
    // a browser gets the page, with a Link to the text for whoever looks
    let (_, h, body) = get_with(&app, "/", &[("accept", BROWSER)]).await;
    assert_eq!(body, "<html>dash</html>");
    assert_eq!(h["link"], "<http://obs.test/llms.txt>; rel=\"help\"; type=\"text/plain\"");
    // /llms.txt and /docs/quickstart.txt, behind a path prefix too
    for path in ["/llms.txt", "/docs/quickstart.txt"] {
        let (c, _, body) = get_with(&app, path, &[("x-forwarded-proto", "https"), ("x-forwarded-host", "modgrad.com"), ("x-forwarded-prefix", "/app")]).await;
        assert_eq!(c, StatusCode::OK);
        assert!(body.contains("export MODGRAD_URL=https://modgrad.com/app ") && body.contains("https://modgrad.com/app/api/v1/runs/exp1/finish"), "{body}");
        assert!(body.contains("cargo install --locked --git https://github.com/rotkonetworks/modgrad.com modgrad-obs"));
    }
    // /docs: HTML for browsers, the same text for curl
    let (_, h, page) = get_with(&app, "/docs", &[("accept", BROWSER)]).await;
    assert!(h["content-type"].to_str().unwrap().starts_with("text/html"));
    assert!(page.contains("<pre>") && page.contains("http://obs.test/llms.txt") && page.contains("{&quot;name&quot;: &quot;myproj&quot;}"), "{page}");
    assert!(get_with(&app, "/docs", &[]).await.2.contains("QUICKSTART"));
    // the skill and the pipe carry the URL
    let (_, h, skill) = get_with(&app, "/skill.md", &[]).await;
    assert!(h["content-type"].to_str().unwrap().starts_with("text/markdown"));
    assert!(skill.starts_with("---\nname: modgrad\n") && skill.contains("http://obs.test/pipe.py"));
    let (_, h, mcp) = get_with(&app, "/skills/mcp.md", &[]).await;
    assert!(h["content-type"].to_str().unwrap().starts_with("text/markdown"));
    assert!(mcp.starts_with("---\nname: modgrad-mcp\n") && mcp.contains("http://obs.test/mcp") && !mcp.contains("{base}"), "{mcp}");
    // every tool the server lists is named in the skill
    for t in ["list_runs", "summarize", "read_metric", "compare", "make_board", "log", "ingest_log"] {
        assert!(mcp.contains(&format!("`{t}`")), "skill misses {t}");
    }
    let (_, _, pipe) = get_with(&app, "/pipe.py", &[]).await;
    assert!(pipe.contains(r#"os.environ.get("MODGRAD_URL", "http://obs.test")"#));
    // a 404 points at the quickstart first
    let (c, e) = send(&app, "GET", "/nope.html", None, "").await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    assert!(e["example"].as_str().unwrap().contains("/llms.txt") && e["help"].as_str().unwrap().starts_with("start with GET /llms.txt"), "{e}");
}

#[tokio::test]
async fn wandb_printed_links_lead_a_browser_to_the_board() {
    let (app, root) = app("wandb-links", false);
    let to = |path: &'static str| {
        let app = app.clone();
        async move {
            let (c, h, _) = get_with(&app, path, &[("accept", BROWSER)]).await;
            (c, h.get("location").map(|v| v.to_str().unwrap().to_string()))
        }
    };
    // "View run at" and "View project at", as wandb prints them (the entity is the token's project)
    let run = "/anon-7c50dc0f77e4c55b/anon-7c50dc0f77e4c55b/runs/mcd4s96r";
    assert_eq!(to(run).await, (StatusCode::SEE_OTHER, Some("../../../#project=anon-7c50dc0f77e4c55b&run=anon-7c50dc0f77e4c55b/mcd4s96r".into())));
    assert_eq!(to("/anon-7c50dc0f77e4c55b/anon-7c50dc0f77e4c55b").await, (StatusCode::SEE_OTHER, Some("../#project=anon-7c50dc0f77e4c55b".into())));
    // an owned project name, another entity (WANDB_ENTITY)
    assert_eq!(to("/Someone_1/myproj/runs/r-1.a").await.1.as_deref(), Some("../../../#project=myproj&run=myproj/r-1.a"));
    let (_, h, _) = get_with(&app, run, &[("accept", BROWSER)]).await;
    assert_eq!(h["vary"], "Accept");
    // the relative target resolves to the app's root under a mount too
    let base = url_join("https://modgrad.com/app/anon-x1/anon-x1/runs/r", "../../../#project=anon-x1&run=anon-x1/r");
    assert_eq!(base, "https://modgrad.com/app/#project=anon-x1&run=anon-x1/r");
    // not: a client that did not ask for HTML (the 404 teaches the quickstart), a POST, other shapes, names
    // that are not a project's, reserved first segments, run ids with path syntax
    let (c, e) = send(&app, "GET", run, None, "").await;
    assert_eq!(c, StatusCode::NOT_FOUND, "{e}");
    let resp = app.clone().oneshot(Request::post(run).header("host", "obs.test").header("accept", BROWSER).body(Body::empty()).unwrap()).await.unwrap();
    assert!(resp.headers().get("location").is_none());
    for p in [
        "/anon-x/anon-x/runs", "/anon-x/anon-x/runs/a/b", "/anon-x/anon-x/sweeps/s1", "/anon-x/Not_A_Project", "/anon-x/admin", "/anon-x/x",
        "/assets/anon-x", "/api/anon-x", "/runs/anon-x", "/boards/anon-x/runs/r", "/pkg-mt/anon-x", "/.obs-meta/anon-x", "/anon-x/anon-x/runs/.hidden",
        "/nope.html", "/anon-x",
    ] {
        assert_eq!(to(p).await.1, None, "{p}");
    }
    // routes and files win: /login is the app, the API is the API, a file at such a path is not redirected
    assert_eq!(get_with(&app, "/login", &[("accept", BROWSER)]).await.2, "<html>dash</html>");
    assert_eq!(get_with(&app, "/api/index", &[("accept", BROWSER)]).await.0, StatusCode::OK);
    assert!(wandb_link("team-a/notes").is_some());
    std::fs::create_dir_all(root.join("team-a")).unwrap();
    std::fs::write(root.join("team-a/notes"), "x").unwrap();
    assert_eq!(to("/team-a/notes").await.1, None);
}

/// RFC 3986 reference resolution, enough for a relative Location with a fragment
fn url_join(base: &str, rel: &str) -> String {
    let (path, frag) = rel.split_once('#').unwrap();
    let mut dir: Vec<&str> = base.split('/').collect();
    dir.pop();
    for seg in path.split('/') {
        match seg {
            ".." => {
                dir.pop();
            }
            "" | "." => {}
            s => dir.push(s),
        }
    }
    format!("{}/#{frag}", dir.join("/"))
}

#[tokio::test]
async fn named_anonymous_projects() {
    let (app, _) = app("named", false);
    let (c, p) = send(&app, "POST", "/api/v1/projects", None, r#"{"name": "Coldstart_Trial"}"#).await;
    assert_eq!(c, StatusCode::CREATED, "{p}");
    let project = p["project"].as_str().unwrap().to_string();
    let hex = project.strip_prefix("anon-coldstart-trial-").unwrap_or_else(|| panic!("{project}"));
    assert!(hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()), "{project}");
    // two projects with one name are two projects
    let (_, q) = send(&app, "POST", "/api/v1/projects", None, r#"{"name": "coldstart-trial"}"#).await;
    assert_ne!(q["project"], p["project"]);
    // the token writes there, and the project stays unlisted
    let (c, v) = send(&app, "POST", "/api/v1/runs/exp1/log", p["token"].as_str(), r#"{"loss": 1}"#).await;
    assert_eq!((c, v["run"].clone()), (StatusCode::OK, json!(format!("{project}/exp1"))), "{v}");
    let (_, idx) = send(&app, "GET", "/api/index", None, "").await;
    assert_eq!(idx["runs"].as_array().unwrap().len(), 0);
    // no body, an empty object, an empty name: unnamed as before
    for body in ["", "{}", r#"{"name": ""}"#] {
        let (c, p) = send(&app, "POST", "/api/v1/projects", None, body).await;
        assert_eq!(c, StatusCode::CREATED, "{body}: {p}");
        assert_eq!(p["project"].as_str().unwrap().len(), "anon-".len() + 16, "{body}");
    }
    // bad names teach
    for body in [r#"{"name": "-x"}"#, r#"{"name": "a/b"}"#, &format!(r#"{{"name": "{}"}}"#, "x".repeat(25)), r#"{"name": 3}"#, r#"{"project": "x"}"#, "[1]"] {
        let (c, e) = send(&app, "POST", "/api/v1/projects", None, body).await;
        assert_eq!(c, StatusCode::BAD_REQUEST, "{body}: {e}");
        for k in ["error", "example", "help", "message"] {
            assert!(e[k].is_string(), "{body}: {k} missing: {e}");
        }
    }
}

#[tokio::test]
async fn text_with_finish_ends_the_run() {
    let (app, _) = app("tfin", false);
    let (_, p) = send(&app, "POST", "/api/v1/projects", None, "").await;
    let (project, tok) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    // a stream in batches: running between them, finished after ?finish=1
    let (c, v) = send(&app, "POST", "/api/v1/runs/s/text", Some(&tok), "step 1 loss 2.0\nstep 2 loss 1.5\n").await;
    assert_eq!((c, v["finished"].clone()), (StatusCode::OK, json!(false)), "{v}");
    let finished = |app: Router, project: String| async move {
        let (_, idx) = send(&app, "GET", &format!("/api/index?project={project}"), None, "").await;
        idx["runs"][0]["finished"].clone()
    };
    assert_eq!(finished(app.clone(), project.clone()).await, json!(false));
    let (c, v) = send(&app, "POST", "/api/v1/runs/s/text?finish=1", Some(&tok), "step 3 loss 1.0 acc 6.9%\n").await;
    assert_eq!((c, v["finished"].clone(), v["rows"].clone()), (StatusCode::OK, json!(true), json!(1)), "{v}");
    assert_eq!(finished(app.clone(), project.clone()).await, json!(true));
    let h = history(&app, &format!("{project}/s")).await;
    assert_eq!((h["steps"].clone(), h["columns"]["acc"].clone()), (json!([1, 2, 3]), json!([null, null, 6.9])), "{h}");
    // an empty last batch still finishes (what pipe.py sends at EOF)
    send(&app, "POST", "/api/v1/runs/e/text", Some(&tok), "step 1 loss 1\n").await;
    let (c, v) = send(&app, "POST", "/api/v1/runs/e/text?finish=1", Some(&tok), "").await;
    assert_eq!((c, v["finished"].clone()), (StatusCode::OK, json!(true)), "{v}");
}

#[tokio::test]
async fn without_anonymous_projects_the_quickstart_asks_for_a_token() {
    let root = tmp("noanon");
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig { anon_projects: false, ..Default::default() }).unwrap();
    let app = router(AppState::new(ingest, read, None, auth));
    let (c, _, body) = get_with(&app, "/", &[]).await;
    assert_eq!(c, StatusCode::OK);
    assert!(body.contains("Anonymous projects are off") && body.contains("http://obs.test/account") && !body.contains("/api/v1/projects"), "{body}");
    assert!(body.contains("2. Send metrics.") && body.contains("http://obs.test/pipe.py"));
    // and the API agrees
    let (c, _) = send(&app, "POST", "/api/v1/projects", None, "").await;
    assert_eq!(c, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn unknown_history_keys_list_the_real_ones() {
    let (app, _) = app("keys", true);
    send(&app, "POST", "/api/v1/runs/k/text", None, "step 1 Train Loss 0.5 val-acc 7%\n").await;
    // the name as printed: 404 with the run's keys and the likely match
    let (c, e) = send(&app, "GET", "/api/v1/runs/k/history?keys=train%20loss", None, "").await;
    assert_eq!(c, StatusCode::NOT_FOUND, "{e}");
    let msg = e["error"].as_str().unwrap();
    assert!(msg.contains(r#""train loss" (did you mean "train_loss"?)"#) && msg.contains("its keys: train_loss, val_acc"), "{msg}");
    for k in ["example", "help", "message"] {
        assert!(e[k].is_string(), "{k}: {e}");
    }
    // some known, some not: the data, and which keys were not found
    let (c, v) = send(&app, "GET", "/api/v1/runs/k/history?keys=train_loss,nope", None, "").await;
    assert_eq!(c, StatusCode::OK);
    assert_eq!((v["columns"]["train_loss"].clone(), v["unknown_keys"].clone(), v["keys"].clone()), (json!([0.5]), json!(["nope"]), json!(["train_loss", "val_acc"])), "{v}");
    // known keys only: no extra fields
    let (_, v) = send(&app, "GET", "/api/v1/runs/k/history?keys=val_acc", None, "").await;
    assert!(v.get("unknown_keys").is_none() && v["columns"]["val_acc"] == json!([7.0]), "{v}");
}
