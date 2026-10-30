//! The W&B door (`/graphql`, `/files/.../file_stream`) and the run file
//! store, driven with the request bodies the wandb 0.31 SDK sends (see
//! clients/python/tests/wandb_compat/wandb_base_url_stub.py). No sockets:
//! the router is a tower service.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use base64::Engine;
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::path::PathBuf;
use tower::ServiceExt;

fn tmp(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("obs-wandb-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    d
}

struct App {
    r: Router,
    root: PathBuf,
    /// token for project `p`, token for project `q`
    p: String,
    q: String,
}

fn app(tag: &str) -> App {
    let root = tmp(tag);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    std::fs::write(root.join("dashboard.html"), "<html>dash</html>").unwrap();
    let auth = Auth::open(&root, AuthConfig { dev: false, ..Default::default() }).unwrap();
    let (p, q) = (auth.add_project_token("p").unwrap(), auth.add_project_token("q").unwrap());
    App { r: router(AppState::new(ingest, read, Some(root.clone()), auth)), root, p, q }
}

fn basic(t: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("api:{t}")))
}

async fn raw(app: &Router, method: &str, uri: &str, auth: Option<String>, headers: &[(&str, &str)], body: Vec<u8>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "127.0.0.1:9999");
    if let Some(a) = auth {
        b = b.header("authorization", a);
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
    let (code, h) = (resp.status(), resp.headers().clone());
    (code, h, to_bytes(resp.into_body(), 1 << 26).await.unwrap().to_vec())
}

async fn send(app: &Router, method: &str, uri: &str, auth: Option<String>, body: Value) -> (StatusCode, Value) {
    let (c, _, b) = raw(app, method, uri, auth, &[], body.to_string().into_bytes()).await;
    (c, serde_json::from_slice(&b).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&b).into())))
}

async fn gql(a: &App, token: &str, op: &str, vars: Value) -> (StatusCode, Value) {
    send(&a.r, "POST", "/graphql", Some(basic(token)), json!({ "operationName": op, "query": format!("mutation {op} {{ x }}"), "variables": vars })).await
}

fn read_json(p: PathBuf) -> Value {
    serde_json::from_slice(&std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

fn lines(p: PathBuf) -> Vec<Value> {
    std::fs::read_to_string(p).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// The config string the SDK sends with its first UpsertBucket.
const CONFIG: &str = r#"{"lr":{"value":0.1},"model":{"value":{"depth":2}},"_wandb":{"value":{"cli_version":"0.31.0","m":[]}}}"#;

async fn upsert(a: &App, name: &str, extra: Value) -> Value {
    let mut v = json!({ "id": null, "name": name, "project": "p", "entity": null, "displayName": "nice name", "groupName": "grp", "notes": "first try",
        "jobType": "train", "tags": ["a", "b"], "host": "box", "config": CONFIG, "summaryMetrics": null });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    let (c, r) = gql(a, &a.p, "UpsertBucket", v).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    r
}

#[tokio::test]
async fn upsert_bucket_creates_and_updates_the_run() {
    let a = app("upsert");
    let r = upsert(&a, "abc123", json!({})).await;
    let b = &r["data"]["upsertBucket"]["bucket"];
    assert_eq!((b["name"].as_str(), b["displayName"].as_str(), b["project"]["name"].as_str()), (Some("abc123"), Some("nice name"), Some("p")));
    assert_eq!(b["project"]["entity"]["name"], "p", "no entity given: the project stands in");
    let cfg = read_json(a.root.join("runs/p/abc123/config.json"));
    assert_eq!(cfg["config"], json!({"lr": 0.1, "model": {"depth": 2}}), "unwrapped, _wandb dropped");
    let e = &cfg["meta"]["extra"];
    assert_eq!((e["display_name"].as_str(), e["group"].as_str(), e["notes"].as_str(), e["job_type"].as_str()), (Some("nice name"), Some("grp"), Some("first try"), Some("train")));
    assert_eq!(e["tags"], json!(["a", "b"]));
    assert_eq!(cfg["meta"]["hostname"], "box");
    // the SDK's later upserts carry nulls (and the echoed entity): nothing is clobbered
    upsert(&a, "abc123", json!({ "displayName": null, "groupName": null, "notes": null, "jobType": null, "tags": null, "entity": "p",
        "config": r#"{"lr":{"value":0.2},"_wandb":{"value":{"e":{}}}}"# })).await;
    let cfg = read_json(a.root.join("runs/p/abc123/config.json"));
    assert_eq!(cfg["config"], json!({"lr": 0.2, "model": {"depth": 2}}));
    assert_eq!(cfg["meta"]["extra"]["display_name"], "nice name");
    assert!(cfg["meta"]["extra"].get("entity").is_none());
    // run.name = ... / run.tags = ... after init, and a real entity
    upsert(&a, "abc123", json!({ "displayName": "renamed", "tags": ["a", "b", "c"], "entity": "my-team", "config": null })).await;
    let e = read_json(a.root.join("runs/p/abc123/config.json"))["meta"]["extra"].clone();
    assert_eq!((e["display_name"].as_str(), e["entity"].as_str()), (Some("renamed"), Some("my-team")));
    assert_eq!(e["tags"], json!(["a", "b", "c"]));
    // no project: the token's
    let (c, r) = gql(&a, &a.p, "UpsertBucket", json!({ "name": "noproj", "project": null })).await;
    assert_eq!((c, r["data"]["upsertBucket"]["bucket"]["project"]["name"].as_str()), (StatusCode::OK, Some("p")));
    assert!(a.root.join("runs/p/noproj/config.json").is_file());
}

#[tokio::test]
async fn file_stream_history_summary_and_finish() {
    let a = app("stream");
    upsert(&a, "r1", json!({})).await;
    let hist = [
        r#"{"_step":0,"loss":1,"_timestamp":1.7e9,"_runtime":0.03}"#,
        r#"{"_step":1,"loss":0.5,"train":{"acc":0.25},"_timestamp":1.7e9,"_runtime":0.04}"#,
        r#"{"_step":2,"loss":NaN,"h":{"_type":"histogram","values":[1,0,2],"bins":[0,1,2,3]},"_runtime":0.05}"#,
        r#"{"_step":3,"tbl":{"_type":"table-file","path":"media/table/tbl_3_abc.table.json"}}"#,
    ];
    let body = json!({ "files": {
        "wandb-history.jsonl": { "offset": 0, "content": hist },
        "wandb-summary.json": { "offset": 0, "content": [r#"{"loss":0.5,"best":0.2,"_step":2,"_wandb":{"runtime":0},"h":{"_type":"histogram"},"val":{"min":0.3}}"#] },
        "wandb-events.jsonl": { "offset": 0, "content": ["{}"] },
    }});
    let (c, v) = send(&a.r, "POST", "/files/whatever-entity/p/r1/file_stream", Some(basic(&a.p)), body).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    let m = lines(a.root.join("runs/p/r1/metrics.jsonl"));
    assert_eq!(m.iter().map(|r| r["step"].as_u64().unwrap()).collect::<Vec<_>>(), vec![0, 1, 2]);
    assert_eq!((m[1]["train/acc"].as_f64(), m[0]["t"].as_f64()), (Some(0.25), Some(0.03)), "nested keys flattened; _runtime is t");
    let arr = lines(a.root.join("runs/p/r1/arrays.jsonl"));
    assert_eq!((arr[0]["key"].as_str(), arr[0]["kind"].as_str(), arr[0]["step"].as_u64()), (Some("h"), Some("histogram"), Some(2)));
    let s = read_json(a.root.join("runs/p/r1/summary.json"));
    assert_eq!((s["summary"]["best"].as_f64(), s["summary"]["val"].clone()), (Some(0.2), json!({"min": 0.3})));
    assert!(s["summary"].get("_wandb").is_none() && s["summary"].get("h").is_none() && s["finished"] != json!(true));
    // the last post: gzip-encoded, complete with exit code 1
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut gz, json!({ "files": {}, "complete": true, "exitcode": 1, "uploaded": [] }).to_string().as_bytes()).unwrap();
    let (c, _, b) = raw(&a.r, "POST", "/files/e/p/r1/file_stream", Some(basic(&a.p)), &[("content-encoding", "gzip")], gz.finish().unwrap()).await;
    assert_eq!(c, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let s = read_json(a.root.join("runs/p/r1/summary.json"));
    assert_eq!((s["finished"].as_bool(), s["summary"]["exit_code"].as_i64()), (Some(true), Some(1)));
}

#[tokio::test]
async fn resume_status() {
    let a = app("resume");
    let (c, r) = gql(&a, &a.p, "RunResumeStatus", json!({ "project": "p", "entity": null, "name": "nope" })).await;
    assert_eq!((c, r["data"]["model"]["bucket"].clone(), r["data"]["model"]["name"].as_str()), (StatusCode::OK, Value::Null, Some("p")));
    upsert(&a, "res", json!({})).await;
    let hist = [r#"{"_step":0,"loss":3}"#, r#"{"_step":1,"loss":2}"#, r#"{"_step":2,"h":{"_type":"histogram","values":[1],"bins":[0,1]}}"#];
    send(&a.r, "POST", "/files/e/p/res/file_stream", Some(basic(&a.p)), json!({ "files": { "wandb-history.jsonl": { "offset": 0, "content": hist },
        "wandb-summary.json": { "offset": 0, "content": [r#"{"loss":2}"#] } }, "complete": true, "exitcode": 0 })).await;
    let (c, r) = gql(&a, &a.p, "RunResumeStatus", json!({ "project": "p", "entity": null, "name": "res" })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    let b = &r["data"]["model"]["bucket"];
    assert_eq!((b["name"].as_str(), b["historyLineCount"].as_u64(), b["displayName"].as_str()), (Some("res"), Some(2), Some("nice name")));
    let tail: Vec<String> = serde_json::from_str(b["historyTail"].as_str().unwrap()).unwrap();
    let steps: Vec<u64> = tail.iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["_step"].as_u64().unwrap()).collect();
    assert_eq!(steps, vec![0, 1, 2], "the histogram-only step 2 counts: the SDK resumes at 3");
    assert_eq!(serde_json::from_str::<Value>(b["summaryMetrics"].as_str().unwrap()).unwrap()["loss"].as_f64(), Some(2.0));
    assert_eq!(serde_json::from_str::<Value>(b["config"].as_str().unwrap()).unwrap()["lr"], json!({"value": 0.1}));
}

#[tokio::test]
async fn auth_is_required_and_scoped() {
    let a = app("auth");
    upsert(&a, "r", json!({})).await;
    let v = json!({ "operationName": "Viewer", "query": "query Viewer { viewer { id } }" });
    // no credential, a wrong one, another scheme
    for auth in [None, Some(basic("obsp_000000")), Some("Digest abc".to_string()), Some(basic(""))] {
        let (c, _, _) = raw(&a.r, "POST", "/graphql", auth.clone(), &[], v.to_string().into_bytes()).await;
        assert_eq!(c, StatusCode::UNAUTHORIZED, "{auth:?}");
        let (c, _, _) = raw(&a.r, "POST", "/files/e/p/r/file_stream", auth.clone(), &[], b"{}".to_vec()).await;
        assert_eq!(c, StatusCode::UNAUTHORIZED, "{auth:?}");
    }
    // Bearer works too; the viewer is the token's project
    let (c, r) = send(&a.r, "POST", "/graphql", Some(format!("Bearer {}", a.p)), v.clone()).await;
    assert_eq!((c, r["data"]["viewer"]["entity"].as_str()), (StatusCode::OK, Some("p")));
    // project q's token cannot touch project p, whatever the call
    let (c, _) = gql(&a, &a.q, "UpsertBucket", json!({ "name": "r", "project": "p", "config": CONFIG })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    let (c, _) = gql(&a, &a.q, "RunResumeStatus", json!({ "name": "r", "project": "p" })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    let (c, _) = gql(&a, &a.q, "CreateRunFiles", json!({ "run": "r", "project": "p", "entity": "x", "files": ["a.txt"] })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    let (c, _) = gql(&a, &a.q, "CreateArtifact", json!({ "input": { "runName": "r", "projectName": "p", "artifactCollectionName": "m", "digest": "d" } })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    let (c, _) = send(&a.r, "POST", "/files/q/p/r/file_stream", Some(basic(&a.q)), json!({ "files": { "wandb-history.jsonl": { "offset": 0, "content": [r#"{"_step":0,"x":1}"#] } } })).await;
    assert_eq!(c, StatusCode::FORBIDDEN, "the entity segment grants nothing");
    assert!(!a.root.join("runs/q/r").exists() && lines(a.root.join("runs/p/r/metrics.jsonl")).is_empty());
    // a name that tries to leave the project is one segment
    let (c, r) = gql(&a, &a.p, "UpsertBucket", json!({ "name": "../../q/x", "project": "p" })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    assert_eq!(r["data"]["upsertBucket"]["bucket"]["name"], "..-..-q-x");
    assert!(!a.root.join("runs/q").exists());
    // unsupported operations are GraphQL errors, not empty successes
    let (c, r) = gql(&a, &a.p, "UpsertSweep", json!({})).await;
    assert_eq!(c, StatusCode::OK);
    assert!(r["errors"][0]["message"].as_str().unwrap().contains("UpsertSweep"));
    // bodies are bounded
    let big = vec![b' '; modgrad_obs_server::wandb::MAX_GQL + 10];
    let (c, _, _) = raw(&a.r, "POST", "/graphql", Some(basic(&a.p)), &[], big).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    std::io::Write::write_all(&mut gz, &vec![b' '; modgrad_obs_server::wandb::MAX_STREAM + 10]).unwrap();
    let (c, _, _) = raw(&a.r, "POST", "/files/e/p/r/file_stream", Some(basic(&a.p)), &[("content-encoding", "gzip")], gz.finish().unwrap()).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE, "a gzip bomb is cut at the limit");
}

/// A 2x3 RGB PNG.
fn png_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, 3, 2);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&(0..18).collect::<Vec<u8>>()).unwrap();
    out
}

#[tokio::test]
async fn run_files_and_signed_uploads() {
    let a = app("files");
    upsert(&a, "r", json!({})).await;
    let (c, r) = gql(&a, &a.p, "CreateRunFiles", json!({ "entity": "p", "project": "p", "run": "r",
        "files": ["wandb-summary.json", "media/table/tbl_3_f374.table.json", "media/images/img_4_d63.png", "../escape.txt", "/etc/passwd", ".hidden"] })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    let files = r["data"]["createRunFiles"]["files"].as_array().unwrap().clone();
    let names: Vec<&str> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["wandb-summary.json", "media/table/tbl_3_f374.table.json", "media/images/img_4_d63.png"], "unsafe names get no URL");
    let url = |i: usize| files[i]["uploadUrl"].as_str().unwrap().strip_prefix("http://127.0.0.1:9999").unwrap().to_string();
    // the SDK's PUTs carry no credentials: the signed URL is the credential
    let (c, _, b) = raw(&a.r, "PUT", &url(0), None, &[], b"{\"loss\": 1}".to_vec()).await;
    assert_eq!(c, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(std::fs::read(a.root.join("runs/p/r/files/wandb-summary.json")).unwrap(), b"{\"loss\": 1}");
    raw(&a.r, "PUT", &url(1), None, &[], br#"{"columns":["q","a"],"data":[["2+2","4"]],"_type":"table"}"#.to_vec()).await;
    let (c, _, _) = raw(&a.r, "PUT", &url(2), None, &[], png_bytes()).await;
    assert_eq!(c, StatusCode::OK);
    let ev = lines(a.root.join("runs/p/r/events.jsonl"));
    assert!(ev.iter().any(|e| e["step"] == 3 && e["text"] == r#"table tbl {"columns":["q","a"],"data":[["2+2","4"]]}"#), "{ev:?}");
    let arr = lines(a.root.join("runs/p/r/arrays.jsonl"));
    assert_eq!((arr[0]["key"].as_str(), arr[0]["step"].as_u64(), arr[0]["shape"].clone()), (Some("img"), Some(4), json!([2, 3, 3])));
    // a signature is for one path of one run, until it expires
    let u0 = url(0);
    let (path, query) = u0.split_once('?').unwrap();
    for bad in [
        format!("{}?{query}", path.replace("wandb-summary.json", "other.json")),
        format!("{path}?{}", query.replace("exp=", "exp=1")),
        format!("{path}?{}", &query[..query.len() - 2]),
        format!("{path}?exp=99999999999&sig={}", "0".repeat(64)),
        path.to_string(),
    ] {
        let (c, _, _) = raw(&a.r, "PUT", &bad, None, &[], b"x".to_vec()).await;
        // no credential on a run that has an owner is a conflict (409), as on the v1 API
        assert!([StatusCode::FORBIDDEN, StatusCode::UNAUTHORIZED, StatusCode::CONFLICT].contains(&c), "{bad}: {c}");
    }
    // and a signed URL of project p's run is useless against project q's runs (and vice versa)
    let (c, _) = gql(&a, &a.q, "UpsertBucket", json!({ "name": "r", "project": "q" })).await;
    assert_eq!(c, StatusCode::OK);
    let (c, _, _) = raw(&a.r, "PUT", &u0.replace("/runs/p/r/", "/runs/q/r/"), None, &[], b"x".to_vec()).await;
    assert_ne!(c, StatusCode::OK);
}

#[tokio::test]
async fn file_store_with_tokens_and_rejections() {
    let a = app("store");
    upsert(&a, "r", json!({})).await;
    let put = |uri: &str, tok: Option<&str>, body: Vec<u8>| {
        let (r, uri, auth) = (a.r.clone(), uri.to_string(), tok.map(|t| format!("Bearer {t}")));
        async move { raw(&r, "PUT", &uri, auth, &[], body).await.0 }
    };
    assert_eq!(put("/api/v1/runs/p/r/files/ckpt/best.pt", Some(&a.p), b"weights".to_vec()).await, StatusCode::OK);
    assert_eq!(put("/api/v1/runs/r/files/short.txt", Some(&a.p), b"s".to_vec()).await, StatusCode::OK, "a project token may leave its project out");
    assert_eq!(std::fs::read(a.root.join("runs/p/r/files/short.txt")).unwrap(), b"s");
    // read back: a download, never a page
    let (c, h, b) = raw(&a.r, "GET", "/api/v1/runs/p/r/files/ckpt/best.pt", Some(format!("Bearer {}", a.p)), &[], vec![]).await;
    assert_eq!((c, b.as_slice()), (StatusCode::OK, &b"weights"[..]));
    assert_eq!(h["content-type"], "application/octet-stream");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert!(h["content-disposition"].to_str().unwrap().starts_with("attachment"));
    assert_eq!(put("/api/v1/runs/p/r/files/page.html", Some(&a.p), b"<script>alert(1)</script>".to_vec()).await, StatusCode::OK);
    let (c, _, _) = raw(&a.r, "GET", "/runs/p/r/files/page.html", None, &[], vec![]).await;
    assert_eq!(c, StatusCode::NOT_FOUND, "the static root does not serve uploaded files");
    let (_, h, _) = raw(&a.r, "GET", "/api/v1/runs/p/r/files/page.html", None, &[], vec![]).await;
    assert_eq!(h["content-type"], "application/octet-stream");
    // no credential, a wrong one, another project's
    assert_eq!(put("/api/v1/runs/p/r/files/x", None, b"x".to_vec()).await, StatusCode::CONFLICT, "no token on an owned run, as v1 log");
    assert_eq!(put("/api/v1/runs/p/r/files/x", Some("obsp_bogus"), b"x".to_vec()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(put("/api/v1/runs/p/r/files/x", Some(&a.q), b"x".to_vec()).await, StatusCode::FORBIDDEN);
    // traversal and odd paths
    for bad in ["../../../q/x", "a/../../x", "%2e%2e/%2e%2e/x", ".hidden", "a/.git/config", "a//b", "a%5Cb", "%00x"] {
        let c = put(&format!("/api/v1/runs/p/r/files/{bad}"), Some(&a.p), b"x".to_vec()).await;
        assert!(c == StatusCode::BAD_REQUEST || c == StatusCode::NOT_FOUND, "{bad}: {c}");
    }
    let c = put("/api/v1/runs/p/r/files//etc/passwd", Some(&a.p), b"x".to_vec()).await;
    assert!(c == StatusCode::BAD_REQUEST || c == StatusCode::NOT_FOUND, "{c}");
    assert!(!a.root.join("runs/p/x").exists() && !a.root.join("runs/q").exists() && !a.root.join("x").exists());
    // no such run; too big
    assert_eq!(put("/api/v1/runs/p/none/files/x", Some(&a.p), b"x".to_vec()).await, StatusCode::NOT_FOUND);
    assert_eq!(put("/api/v1/runs/p/r/files/big", Some(&a.p), vec![0; modgrad_obs_server::files::MAX_FILE + 1]).await, StatusCode::PAYLOAD_TOO_LARGE);
    // a run inside another run's directory (its files/) is refused
    let (c, _) = gql(&a, &a.p, "UpsertBucket", json!({ "name": "files", "project": "p" })).await;
    assert_eq!(c, StatusCode::OK, "p/files is a sibling, fine");
    let (c, _) = send(&a.r, "POST", "/api/v1/runs/p/r/files/log", Some(format!("Bearer {}", a.p)), json!({"x": 1})).await;
    assert_eq!(c, StatusCode::BAD_REQUEST, "p/r/files would live in p/r's file store");
    assert!(!a.root.join("runs/p/r/files/config.json").exists());
}

#[tokio::test]
async fn artifact_chain() {
    let a = app("art");
    upsert(&a, "r", json!({})).await;
    let (c, r) = gql(&a, &a.p, "CreateArtifact", json!({ "input": { "artifactCollectionName": "my-model", "artifactTypeName": "model", "digest": "1c5248bcc32a6e3444f7c49ff63e1ce8",
        "entityName": "p", "projectName": "p", "runName": "r", "historyStep": 7, "aliases": [{"alias": "latest"}] } })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    let aid = r["data"]["createArtifact"]["artifact"]["id"].as_str().unwrap().to_string();
    let (_, r) = gql(&a, &a.p, "CreateArtifactManifest", json!({ "artifactID": aid, "name": "wandb_manifest.json", "digest": "", "entityName": "p", "projectName": "p", "runName": "r", "includeUpload": true })).await;
    let murl = r["data"]["createArtifactManifest"]["artifactManifest"]["file"]["uploadUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
    let (_, r) = gql(&a, &a.p, "CreateArtifactFiles", json!({ "input": { "artifactFiles": [{ "artifactID": aid, "name": "model.pt", "md5": "x" }], "storageLayout": "V2" } })).await;
    let furl = r["data"]["createArtifactFiles"]["files"]["edges"][0]["node"]["uploadUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
    assert_eq!(raw(&a.r, "PUT", &furl, None, &[], b"\0\0weights".to_vec()).await.0, StatusCode::OK);
    assert_eq!(raw(&a.r, "PUT", &murl, None, &[], b"{\"version\":1}".to_vec()).await.0, StatusCode::OK);
    let (c, r) = gql(&a, &a.p, "CommitArtifact", json!({ "artifactID": aid })).await;
    assert_eq!((c, r["data"]["commitArtifact"]["artifact"]["id"].as_str()), (StatusCode::OK, Some(aid.as_str())));
    let d = a.root.join("runs/p/r/files/artifacts/my-model/1c5248bcc32a6e34");
    assert_eq!(std::fs::read(d.join("model.pt")).unwrap(), b"\0\0weights");
    assert!(d.join("wandb_manifest.json").is_file());
    let ev = lines(a.root.join("runs/p/r/events.jsonl"));
    assert!(ev.iter().any(|e| e["step"] == 7 && e["text"].as_str().unwrap().starts_with("artifact log p/my-model type=model")), "{ev:?}");
    // another project's token cannot use the id, a forged id for p's run, or bad names
    let (c, _) = gql(&a, &a.q, "CreateArtifactFiles", json!({ "input": { "artifactFiles": [{ "artifactID": aid, "name": "evil.pt" }] } })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    let forged = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!(["p/r", "m", "model", "d", ""]).to_string());
    let (c, _) = gql(&a, &a.q, "CommitArtifact", json!({ "artifactID": forged })).await;
    assert_eq!(c, StatusCode::FORBIDDEN);
    let (c, _) = gql(&a, &a.p, "CreateArtifactFiles", json!({ "input": { "artifactFiles": [{ "artifactID": aid, "name": "../../../../x" }] } })).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    let (c, _) = gql(&a, &a.p, "CommitArtifact", json!({ "artifactID": "not-base64!" })).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
}
