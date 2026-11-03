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

impl App {
    /// The router and p's token, for closures that outlive a borrow.
    fn clone_r(&self) -> (Router, String) {
        (self.r.clone(), self.p.clone())
    }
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
    // the SDK sends the machine name ("host"); it is not stored without --keep-hostnames
    assert!(cfg["meta"].get("hostname").map_or(true, Value::is_null), "hostname kept: {}", cfg["meta"]);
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
    // ...and never a dotfile directory on disk (review r1)
    assert_eq!(r["data"]["upsertBucket"]["bucket"]["name"], "-.-..-q-x");
    assert!(a.root.join("runs/p/-.-..-q-x").is_dir());
    assert!(!a.root.join("runs/q").exists());
    // unsupported operations are GraphQL errors, not empty successes
    let (c, r) = gql(&a, &a.p, "DeleteRun", json!({})).await;
    assert_eq!(c, StatusCode::OK);
    assert!(r["errors"][0]["message"].as_str().unwrap().contains("DeleteRun"));
    // bodies are bounded
    let big = vec![b' '; modgrad_obs_server::wandb::MAX_GQL + 10];
    let (c, _, _) = raw(&a.r, "POST", "/graphql", Some(basic(&a.p)), &[], big).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    std::io::Write::write_all(&mut gz, &vec![b' '; modgrad_obs_server::wandb::MAX_STREAM + 10]).unwrap();
    let (c, _, _) = raw(&a.r, "POST", "/files/e/p/r/file_stream", Some(basic(&a.p)), &[("content-encoding", "gzip")], gz.finish().unwrap()).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE, "a gzip bomb is cut at the limit");
}

/// Review r16: a GraphQL body under 1 MiB was parsed to an unbudgeted `Value` (many tiny objects
/// cost ~90x their text). It is parsed under limits now, after the credential: no key, no parse.
#[tokio::test]
async fn graphql_bodies_are_parsed_under_limits_after_the_credential() {
    let a = app("gqllim");
    let rows = |n: usize| format!("[{}]", vec![r#"{"a":1}"#; n].join(","));
    let body = |n: usize| format!(r#"{{"query":"query {{ viewer {{ id }} }}","variables":{{"a":{}}}}}"#, rows(n)).into_bytes();
    // the same body: no key is 401, a key is 413 (the tree would pass its size limit)
    let (c, _, _) = raw(&a.r, "POST", "/graphql", None, &[], body(140_000)).await;
    assert_eq!(c, StatusCode::UNAUTHORIZED);
    let big = body(140_000);
    let (c, _, b) = raw(&a.r, "POST", "/graphql", Some(basic(&a.p)), &[], big).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE, "{}", String::from_utf8_lossy(&b));
    // a request of ordinary size is served as before
    let (c, r) = gql(&a, &a.p, "Viewer", json!({ "rows": (0..500).map(|i| json!({ "i": i })).collect::<Vec<_>>() })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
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
    // ...under any spelling of the path (review r1: `//` and `/./` slipped past the checks)
    for alt in ["/runs/p/r//files/page.html", "/runs/p/r/./files/page.html", "/runs/p//r/files/page.html", "/runs//p/r/files/page.html", "/./runs/p/r/files/page.html"] {
        let (c, _, _) = raw(&a.r, "GET", alt, None, &[], vec![]).await;
        assert_eq!(c, StatusCode::NOT_FOUND, "{alt}");
    }
    let (_, h, _) = raw(&a.r, "GET", "/api/v1/runs/p/r/files/page.html", None, &[], vec![]).await;
    assert_eq!(h["content-type"], "application/octet-stream");
    // no credential, a wrong one, another project's
    assert_eq!(put("/api/v1/runs/p/r/files/x", None, b"x".to_vec()).await, StatusCode::UNAUTHORIZED, "no token on an owned run, as v1 log (401 whether or not the run exists; review r17, R17-07)");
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
    assert!(ev.iter().any(|e| e["step"] == 7 && e["text"].as_str().unwrap().starts_with("artifact log p/my-model:v0 type=model")), "{ev:?}");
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

// ------------------------------------------------------------- wandb.Api() reads

/// A finished run `p/<name>` with `n` history rows (`loss` = 1/(i+1)) and config lr.
async fn logged_run(a: &App, name: &str, lr: f64, n: usize) {
    upsert(a, name, json!({ "displayName": name, "tags": if lr < 0.05 { json!(["small"]) } else { json!([]) }, "config": format!(r#"{{"lr":{{"value":{lr}}}}}"#) })).await;
    let hist: Vec<String> = (0..n).map(|i| json!({ "_step": i, "_runtime": i as f64 * 0.1, "loss": 1.0 / (i as f64 + 1.0), "acc": i }).to_string()).collect();
    let summary = json!({ "loss": 1.0 / n as f64, "_step": n - 1 }).to_string();
    let (c, r) = send(&a.r, "POST", &format!("/files/e/p/{name}/file_stream"), Some(basic(&a.p)),
        json!({ "files": { "wandb-history.jsonl": { "offset": 0, "content": hist }, "wandb-summary.json": { "offset": 0, "content": [summary] } }, "complete": true, "exitcode": 0 })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
}

async fn q(a: &App, token: &str, op: &str, query: &str, vars: Value) -> (StatusCode, Value) {
    send(&a.r, "POST", "/graphql", Some(basic(token)), json!({ "query": format!("query {op} {query}"), "variables": vars })).await
}

#[tokio::test]
async fn api_runs_filters_order_and_pages() {
    let a = app("api-runs");
    for (n, lr) in [("r1", 0.1), ("r2", 0.01), ("r3", 0.001)] {
        logged_run(&a, n, lr, 4).await;
    }
    let runs = |vars: Value| {
        let a = &a;
        async move {
            let (c, r) = q(a, &a.p, "Runs", "{ project { runs { edges { node { historyKeys } } } } }", vars).await;
            assert_eq!(c, StatusCode::OK, "{r}");
            r["data"]["project"].clone()
        }
    };
    let names = |p: &Value| p["runs"]["edges"].as_array().unwrap().iter().map(|e| e["node"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let p = runs(json!({ "project": "p", "entity": "p", "filters": "{}", "order": "+created_at", "perPage": 50 })).await;
    assert_eq!((p["runCount"].as_u64(), names(&p)), (Some(3), vec!["r1".to_string(), "r2".into(), "r3".into()]));
    let n = &p["runs"]["edges"][0]["node"];
    assert_eq!((n["state"].as_str(), n["displayName"].as_str()), (Some("finished"), Some("r1")));
    assert_eq!(serde_json::from_str::<Value>(n["config"].as_str().unwrap()).unwrap(), json!({ "lr": { "value": 0.1 } }));
    assert_eq!(serde_json::from_str::<Value>(n["summaryMetrics"].as_str().unwrap()).unwrap()["loss"], 0.25);
    assert_eq!(n["historyKeys"]["lastStep"], 3);
    assert!(n["projectId"].is_u64() && p["internalId"].is_string(), "the SDK does int(projectId); internalId is a string id");
    // filters (W&B / MongoDB style) and order
    let p = runs(json!({ "project": "p", "filters": r#"{"config.lr": {"$lt": 0.05}}"#, "order": "-config.lr.value" })).await;
    assert_eq!((p["runCount"].as_u64(), names(&p)), (Some(2), vec!["r2".to_string(), "r3".into()]));
    let p = runs(json!({ "project": "p", "filters": r#"{"$or": [{"tags": "small"}, {"display_name": {"$regex": "^R1$", "$options": "i"}}]}"#, "order": "+summary_metrics.loss" })).await;
    assert_eq!(p["runCount"], 3);
    // pages: a cursor walks the list, hasNextPage ends it
    let (mut cur, mut seen) = (Value::Null, vec![]);
    loop {
        let p = runs(json!({ "project": "p", "perPage": 2, "cursor": cur })).await;
        seen.extend(names(&p));
        if !p["runs"]["pageInfo"]["hasNextPage"].as_bool().unwrap() {
            break;
        }
        cur = p["runs"]["pageInfo"]["endCursor"].clone();
    }
    assert_eq!(seen, vec!["r1", "r2", "r3"]);
    // a page size past the cap is clamped, not honoured or refused
    let p = runs(json!({ "project": "p", "perPage": 1_000_000_000u64 })).await;
    assert_eq!(names(&p).len(), 3);
    // filters that are not supported, too deep, or bad patterns are refused up front
    let mut deep = json!({ "name": "r1" });
    for _ in 0..20 {
        deep = json!({ "$and": [deep] });
    }
    for bad in [json!({ "$where": "1" }).to_string(), deep.to_string(), json!({ "name": { "$regex": "(" } }).to_string(), json!({ "name": { "$regex": "a".repeat(1000) } }).to_string(), "not json".into()] {
        let (c, r) = q(&a, &a.p, "Runs", "{}", json!({ "project": "p", "filters": bad })).await;
        assert_eq!(c, StatusCode::BAD_REQUEST, "{r}");
    }
}

#[tokio::test]
async fn api_run_history_and_files() {
    let a = app("api-hist");
    logged_run(&a, "h", 0.1, 10).await;
    let v = json!({ "project": "p", "entity": "x", "name": "h" });
    let (c, r) = q(&a, &a.p, "Run", "{ project { run { config } } }", v.clone()).await;
    assert_eq!((c, r["data"]["project"]["run"]["name"].as_str()), (StatusCode::OK, Some("h")));
    // history(): every row (as JSON strings), and sampled to `samples`
    let (_, r) = q(&a, &a.p, "RunFullHistory", "{ project { run { history(samples: $samples) } } }", json!({ "project": "p", "name": "h", "samples": 500 })).await;
    let rows: Vec<Value> = r["data"]["project"]["run"]["history"].as_array().unwrap().iter().map(|s| serde_json::from_str(s.as_str().unwrap()).unwrap()).collect();
    assert_eq!(rows.len(), 10);
    assert_eq!((rows[3]["_step"].as_u64(), rows[3]["loss"].as_f64()), (Some(3), Some(0.25)));
    let (_, r) = q(&a, &a.p, "RunFullHistory", "{ project { run { history(samples: $samples) } } }", json!({ "project": "p", "name": "h", "samples": 3 })).await;
    assert_eq!(r["data"]["project"]["run"]["history"].as_array().unwrap().len(), 3);
    // history(keys=): one list per spec, only those keys
    let (_, r) = q(&a, &a.p, "RunSampledHistory", "{}", json!({ "project": "p", "name": "h", "specs": [json!({ "keys": ["_step", "loss"], "samples": 500 }).to_string()] })).await;
    let s = &r["data"]["project"]["run"]["sampledHistory"][0];
    assert_eq!((s.as_array().unwrap().len(), s[0].as_object().unwrap().len()), (10, 2));
    // wandb-core's scan_history pages: inclusive spec range; HistoryPage's maxStep is exclusive
    let (_, r) = q(&a, &a.p, "SampledHistoryPage", "{}", json!({ "project": "p", "run": "h", "spec": json!({ "keys": ["_step", "acc"], "minStep": 2, "maxStep": 4, "samples": 3 }).to_string() })).await;
    let steps: Vec<u64> = r["data"]["project"]["run"]["sampledHistory"][0].as_array().unwrap().iter().map(|x| x["_step"].as_u64().unwrap()).collect();
    assert_eq!(steps, vec![2, 3, 4]);
    let (_, r) = q(&a, &a.p, "HistoryPage", "{}", json!({ "project": "p", "run": "h", "minStep": 2, "maxStep": 4, "pageSize": 1000 })).await;
    assert_eq!(r["data"]["project"]["run"]["history"].as_array().unwrap().len(), 2);
    let (_, r) = q(&a, &a.p, "RunParquetHistory", "{}", json!({ "project": "p", "runName": "h", "liveKeys": ["_step"] })).await;
    let ph = &r["data"]["project"]["run"]["parquetHistory"];
    assert_eq!((ph["parquetUrls"].as_array().map(Vec::len), ph["liveData"].as_array().map(Vec::len)), (Some(0), Some(10)));
    let (_, r) = q(&a, &a.p, "RunHistoryKeys", "{}", v.clone()).await;
    assert_eq!(r["data"]["project"]["run"]["historyKeys"]["lastStep"], 9);
    // a run that does not exist: null, as W&B (the SDK says "Could not find run")
    let (c, r) = q(&a, &a.p, "Run", "{}", json!({ "project": "p", "name": "nope" })).await;
    assert_eq!((c, r["data"]["project"]["run"].is_null()), (StatusCode::OK, true));
    // run.files(): signed download URLs, usable without credentials, for that path only
    let (_, r) = gql(&a, &a.p, "CreateRunFiles", json!({ "project": "p", "run": "h", "files": ["ckpt/best.pt"] })).await;
    let up = r["data"]["createRunFiles"]["files"][0]["uploadUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
    assert_eq!(raw(&a.r, "PUT", &up, None, &[], b"weights".to_vec()).await.0, StatusCode::OK);
    let (_, r) = q(&a, &a.p, "RunFiles", "{}", json!({ "project": "p", "name": "h", "fileNames": ["ckpt/best.pt"] })).await;
    let f = &r["data"]["project"]["run"]["files"]["edges"][0]["node"];
    assert_eq!((f["name"].as_str(), f["sizeBytes"].as_u64()), (Some("ckpt/best.pt"), Some(7)));
    let dl = f["directUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
    let (c, h, b) = raw(&a.r, "GET", &dl, None, &[], vec![]).await;
    assert_eq!((c, b.as_slice(), h["content-type"].to_str().unwrap()), (StatusCode::OK, b"weights".as_slice(), "application/octet-stream"));
    // a download signature is not an upload signature, is bound to its path, and cannot be edited
    assert_eq!(raw(&a.r, "PUT", &dl, None, &[], b"evil".to_vec()).await.0, StatusCode::FORBIDDEN, "a download URL does not write");
    assert_eq!(raw(&a.r, "GET", &up, None, &[], vec![]).await.0, StatusCode::FORBIDDEN, "an upload URL does not read");
    assert_eq!(raw(&a.r, "GET", &dl.replace("ckpt/best.pt", "ckpt/other.pt"), None, &[], vec![]).await.0, StatusCode::FORBIDDEN);
    let exp: u64 = dl.split("exp=").nth(1).unwrap().split('&').next().unwrap().parse().unwrap();
    assert_eq!(raw(&a.r, "GET", &dl.replace(&format!("exp={exp}"), &format!("exp={}", exp + 999_999)), None, &[], vec![]).await.0, StatusCode::FORBIDDEN, "a longer expiry is a different signature");
    assert_eq!(raw(&a.r, "GET", &format!("{}&sig=00", dl.split("&sig=").next().unwrap()), None, &[], vec![]).await.0, StatusCode::FORBIDDEN);
    let (_, r) = q(&a, &a.p, "RunFiles", "{}", json!({ "project": "p", "name": "h", "pattern": "%.pt" })).await;
    assert_eq!(r["data"]["project"]["run"]["files"]["edges"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn api_reads_are_scoped_to_the_token() {
    let a = app("api-scope");
    logged_run(&a, "secret", 0.1, 3).await;
    // q's token reads q only: every read naming p is refused (not answered empty)
    for (op, vars) in [
        ("Runs", json!({ "project": "p", "filters": "{}" })),
        ("Run", json!({ "project": "p", "name": "secret" })),
        ("RunFullHistory", json!({ "project": "p", "name": "secret", "samples": 10 })),
        ("RunSampledHistory", json!({ "project": "p", "name": "secret", "specs": ["{\"keys\":[\"loss\"]}"] })),
        ("RunParquetHistory", json!({ "project": "p", "runName": "secret", "liveKeys": [] })),
        ("HistoryPage", json!({ "project": "p", "run": "secret", "minStep": 0, "maxStep": 9, "pageSize": 9 })),
        ("RunHistoryKeys", json!({ "project": "p", "name": "secret" })),
        ("RunFiles", json!({ "project": "p", "name": "secret" })),
        ("ArtifactMembershipByName", json!({ "project": "p", "entity": "p", "name": "m:latest" })),
        ("GetArtifactMembershipFileUrls", json!({ "project": "p", "entity": "p", "collection": "m", "alias": "v0" })),
    ] {
        let (c, r) = q(&a, &a.q, op, "{}", vars).await;
        assert_eq!(c, StatusCode::FORBIDDEN, "{op}: {r}");
        assert!(r.to_string().find("secret").is_none() && r["data"].is_null(), "{op} leaks: {r}");
    }
    // q's own (empty) project lists nothing of p's
    let (c, r) = q(&a, &a.q, "Runs", "{}", json!({ "project": "q", "filters": "{}" })).await;
    assert_eq!((c, r["data"]["project"]["runCount"].as_u64()), (StatusCode::OK, Some(0)));
    // no key, a bad key
    for auth in [None, Some(basic("obsp_not-a-token"))] {
        let (c, _) = send(&a.r, "POST", "/graphql", auth, json!({ "query": "query Runs {}", "variables": { "project": "p" } })).await;
        assert_eq!(c, StatusCode::UNAUTHORIZED);
    }
}

/// CreateArtifact .. CommitArtifact for `p/<run>`: files `name -> bytes`.
async fn log_artifact(a: &App, run: &str, coll: &str, digest: &str, aliases: &[&str], files: &[(&str, &[u8])]) -> String {
    let al: Vec<Value> = aliases.iter().map(|x| json!({ "alias": x, "artifactCollectionName": coll })).collect();
    let (c, r) = gql(a, &a.p, "CreateArtifact", json!({ "input": { "artifactCollectionName": coll, "artifactTypeName": "model", "digest": digest,
        "entityName": "p", "projectName": "p", "runName": run, "aliases": al, "metadata": "{\"epoch\":3}" } })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    let aid = r["data"]["createArtifact"]["artifact"]["id"].as_str().unwrap().to_string();
    let contents: serde_json::Map<String, Value> = files.iter().map(|(n, b)| (n.to_string(), json!({ "digest": "d", "size": b.len() }))).collect();
    let (_, r) = gql(a, &a.p, "CreateArtifactManifest", json!({ "artifactID": aid, "name": "wandb_manifest.json", "includeUpload": true })).await;
    let murl = r["data"]["createArtifactManifest"]["artifactManifest"]["file"]["uploadUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
    let af: Vec<Value> = files.iter().map(|(n, _)| json!({ "artifactID": aid, "name": n })).collect();
    let (_, r) = gql(a, &a.p, "CreateArtifactFiles", json!({ "input": { "artifactFiles": af } })).await;
    for (i, (_, b)) in files.iter().enumerate() {
        let u = r["data"]["createArtifactFiles"]["files"]["edges"][i]["node"]["uploadUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
        assert_eq!(raw(&a.r, "PUT", &u, None, &[], b.to_vec()).await.0, StatusCode::OK);
    }
    let man = json!({ "version": 1, "storagePolicy": "wandb-storage-policy-v1", "contents": contents });
    assert_eq!(raw(&a.r, "PUT", &murl, None, &[], man.to_string().into_bytes()).await.0, StatusCode::OK);
    let (c, r) = gql(a, &a.p, "CommitArtifact", json!({ "artifactID": aid })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    aid
}

#[tokio::test]
async fn artifacts_resolve_and_download() {
    let a = app("art-dl");
    upsert(&a, "prod1", json!({})).await;
    upsert(&a, "prod2", json!({})).await;
    upsert(&a, "cons", json!({})).await;
    let a0 = log_artifact(&a, "prod1", "m", "aaaaaaaaaaaaaaaaaaaa", &["latest", "best"], &[("model.pt", b"v0 weights"), ("sub/x.txt", b"x")]).await;
    let a1 = log_artifact(&a, "prod2", "m", "bbbbbbbbbbbbbbbbbbbb", &["best"], &[("model.pt", b"v1 weights")]).await;
    let member = |name: &str| {
        let (a, name) = (&a, name.to_string());
        async move {
            let (c, r) = q(a, &a.p, "ArtifactMembershipByName", "{}", json!({ "entity": "p", "project": "p", "name": name })).await;
            assert_eq!(c, StatusCode::OK, "{r}");
            r["data"]["project"]["artifactCollectionMembership"].clone()
        }
    };
    let aliases = |m: &Value| m["aliases"].as_array().unwrap().iter().map(|x| x["alias"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let m = member("m:latest").await;
    assert_eq!((m["versionIndex"].as_u64(), m["artifact"]["id"].as_str()), (Some(1), Some(a1.as_str())));
    assert_eq!((m["artifact"]["state"].as_str(), m["artifact"]["fileCount"].as_u64(), m["artifact"]["size"].as_u64()), (Some("COMMITTED"), Some(1), Some(10)));
    assert_eq!(aliases(&m), vec!["best", "latest", "v1"]);
    let m = member("m:v0").await;
    assert_eq!((m["artifact"]["id"].as_str(), aliases(&m)), (Some(a0.as_str()), vec!["v0".to_string()]), "best moved to v1, latest is v1's");
    assert_eq!(member("m:best").await["versionIndex"], 1);
    assert!(member("m:v7").await.is_null() && member("other:latest").await.is_null());
    // the manifest and the files: signed download URLs, no credentials needed
    let (_, r) = q(&a, &a.p, "FetchArtifactManifest", "{}", json!({ "id": a0 })).await;
    let mu = r["data"]["artifact"]["currentManifest"]["file"]["directUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", "");
    let (c, _, b) = raw(&a.r, "GET", &mu, None, &[], vec![]).await;
    assert_eq!(c, StatusCode::OK);
    assert!(serde_json::from_slice::<Value>(&b).unwrap()["contents"]["sub/x.txt"].is_object());
    let (_, r) = q(&a, &a.p, "GetArtifactMembershipFileUrls", "{}", json!({ "entity": "p", "project": "p", "collection": "m", "alias": "v0", "perPage": 1 })).await;
    let files = &r["data"]["project"]["artifactCollection"]["artifactMembership"]["files"];
    assert_eq!((files["edges"].as_array().unwrap().len(), files["pageInfo"]["hasNextPage"].as_bool()), (1, Some(true)));
    let (_, r) = q(&a, &a.p, "GetArtifactMembershipFileUrls", "{}", json!({ "entity": "p", "project": "p", "collection": "m", "alias": "v0", "cursor": files["pageInfo"]["endCursor"] })).await;
    let n = &r["data"]["project"]["artifactCollection"]["artifactMembership"]["files"]["edges"][0]["node"];
    assert_eq!(n["name"], "sub/x.txt");
    let (c, _, b) = raw(&a.r, "GET", &n["directUrl"].as_str().unwrap().replace("http://127.0.0.1:9999", ""), None, &[], vec![]).await;
    assert_eq!((c, b.as_slice()), (StatusCode::OK, b"x".as_slice()));
    // UseArtifact: an event on the consumer
    let (c, r) = gql(&a, &a.p, "UseArtifact", json!({ "entityName": "p", "projectName": "p", "runName": "cons", "artifactID": a1 })).await;
    assert_eq!((c, r["data"]["useArtifact"]["artifact"]["id"].as_str()), (StatusCode::OK, Some(a1.as_str())));
    assert!(lines(a.root.join("runs/p/cons/events.jsonl")).iter().any(|e| e["text"].as_str().unwrap().starts_with("artifact use p/m:v1 type=model from=p/prod2")));
    // the server's record is not a file of the run: not listed, not readable, not writable
    assert!(a.root.join("runs/p/prod1/files/artifacts/m/aaaaaaaaaaaaaaaa/.artifact.json").is_file());
    let (_, r) = q(&a, &a.p, "RunFiles", "{}", json!({ "project": "p", "name": "prod1" })).await;
    assert!(!r.to_string().contains(".artifact.json"));
    assert_eq!(raw(&a.r, "PUT", "/api/v1/runs/p/prod1/files/artifacts/m/aaaaaaaaaaaaaaaa/.artifact.json", Some(format!("Bearer {}", a.p)), &[], b"{}".to_vec()).await.0, StatusCode::BAD_REQUEST);
    let (c, _) = gql(&a, &a.p, "CreateArtifactFiles", json!({ "input": { "artifactFiles": [{ "artifactID": a0, "name": ".artifact.json" }] } })).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    // another project's token: no manifest, no use, no lookup
    for (op, vars) in [("FetchArtifactManifest", json!({ "id": a0 })), ("ArtifactByID", json!({ "id": a0 })), ("UseArtifact", json!({ "projectName": "q", "runName": "x", "artifactID": a0 }))] {
        let (c, r) = q(&a, &a.q, op, "{}", vars).await;
        assert_eq!(c, StatusCode::FORBIDDEN, "{op}: {r}");
    }
}

// ------------------------------------------------------------- sweeps

#[tokio::test]
async fn sweeps_hand_out_the_grid_then_exit() {
    let a = app("sweep");
    let yaml = "method: grid\nmetric:\n  goal: minimize\n  name: loss\nparameters:\n  bs:\n    value: 16\n  lr:\n    values:\n    - 0.1\n    - 0.01\n    - 0.001\n";
    let (c, r) = gql(&a, &a.p, "UpsertSweep", json!({ "id": null, "config": yaml, "entityName": "p", "projectName": "p" })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    let sweep = r["data"]["upsertSweep"]["sweep"]["name"].as_str().unwrap().to_string();
    let sweep_gid = r["data"]["upsertSweep"]["sweep"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["data"]["upsertSweep"]["sweep"]["project"]["name"], "p");
    // the store is a dot directory: never served
    assert!(a.root.join(format!(".wandb-sweeps/p/{sweep}.json")).is_file());
    assert_eq!(raw(&a.r, "GET", &format!("/.wandb-sweeps/p/{sweep}.json"), None, &[], vec![]).await.0, StatusCode::NOT_FOUND);
    let (c, r) = gql(&a, &a.p, "CreateAgent", json!({ "host": "box", "projectName": "p", "entityName": "p", "sweep": sweep })).await;
    assert_eq!(c, StatusCode::OK, "{r}");
    let agent = r["data"]["createAgent"]["agent"]["id"].as_str().unwrap().to_string();
    let beat = |run_state: Value| {
        let (a, agent) = (&a, agent.clone());
        async move {
            let (c, r) = gql(a, &a.p, "Heartbeat", json!({ "id": agent, "metrics": "{}", "runState": run_state.to_string() })).await;
            assert_eq!(c, StatusCode::OK, "{r}");
            serde_json::from_str::<Value>(r["data"]["agentHeartbeat"]["commands"].as_str().unwrap()).unwrap()
        }
    };
    let mut lrs = vec![];
    for _ in 0..3 {
        let cmd = beat(json!({})).await;
        assert_eq!(cmd[0]["type"], "run", "{cmd}");
        assert_eq!(cmd[0]["args"]["bs"]["value"], 16);
        lrs.push(cmd[0]["args"]["lr"]["value"].as_f64().unwrap());
        // nothing new while the agent has a run queued or running
        let run_id = cmd[0]["run_id"].as_str().unwrap().to_string();
        assert_eq!(beat(json!({ run_id.clone(): true })).await, json!([]));
        // the run itself carries the sweep id
        upsert(&a, &run_id, json!({ "sweep": sweep, "config": format!(r#"{{"lr":{{"value":{}}}}}"#, lrs.last().unwrap()) })).await;
    }
    assert_eq!(lrs, vec![0.1, 0.01, 0.001]);
    assert_eq!(beat(json!({})).await, json!([{ "type": "exit" }]), "the grid is exhausted");
    let (_, r) = q(&a, &a.p, "SweepWithRuns", "{}", json!({ "project": "p", "entity": "p", "sweep": sweep, "specs": "{}" })).await;
    let s = &r["data"]["project"]["sweep"];
    assert_eq!((s["state"].as_str(), s["method"].as_str(), s["config"].as_str()), (Some("FINISHED"), Some("grid"), Some(yaml)));
    assert_eq!(s["runs"]["edges"].as_array().unwrap().len(), 3);
    let (_, r) = q(&a, &a.p, "Runs", "{}", json!({ "project": "p", "filters": json!({ "sweep": sweep }).to_string() })).await;
    assert_eq!(r["data"]["project"]["runCount"], 3);
    // pause holds, cancel ends (state changes use the id the sweep queries return)
    let (_, r) = gql(&a, &a.p, "UpsertSweep", json!({ "config": "method: random\nparameters:\n  x: {min: 0.0, max: 1.0}\n", "projectName": "p" })).await;
    let (rid, rgid) = (r["data"]["upsertSweep"]["sweep"]["name"].as_str().unwrap().to_string(), r["data"]["upsertSweep"]["sweep"]["id"].as_str().unwrap().to_string());
    let (_, r) = gql(&a, &a.p, "CreateAgent", json!({ "host": "box", "projectName": "p", "sweep": rid })).await;
    let ragent = r["data"]["createAgent"]["agent"]["id"].as_str().unwrap().to_string();
    let rbeat = |a: &App, id: &str| {
        let (a, id) = (a.clone_r(), id.to_string());
        async move { let (_, r) = send(&a.0, "POST", "/graphql", Some(basic(&a.1)), json!({ "operationName": "Heartbeat", "query": "mutation Heartbeat { x }", "variables": { "id": id, "runState": "{}" } })).await; serde_json::from_str::<Value>(r["data"]["agentHeartbeat"]["commands"].as_str().unwrap()).unwrap() }
    };
    let x = rbeat(&a, &ragent).await[0]["args"]["x"]["value"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&x));
    gql(&a, &a.p, "UpsertSweep", json!({ "id": rgid, "state": "PAUSED", "projectName": "p" })).await;
    assert_eq!(rbeat(&a, &ragent).await, json!([]));
    gql(&a, &a.p, "UpsertSweep", json!({ "id": rgid, "state": "CANCELED", "projectName": "p" })).await;
    assert_eq!(rbeat(&a, &ragent).await, json!([{ "type": "exit" }]));
    // another project's token: no create in p, no agent on p's sweep, no heartbeat with p's agent, no read
    for (op, vars) in [
        ("UpsertSweep", json!({ "config": yaml, "projectName": "p" })),
        ("UpsertSweep", json!({ "id": sweep_gid, "state": "CANCELED", "projectName": "p" })),
        ("CreateAgent", json!({ "host": "h", "projectName": "p", "sweep": sweep })),
        ("Heartbeat", json!({ "id": agent, "runState": "{}" })),
        ("SweepWithRuns", json!({ "project": "p", "sweep": sweep, "specs": "{}" })),
    ] {
        let (c, r) = gql(&a, &a.q, op, vars).await;
        assert_eq!(c, StatusCode::FORBIDDEN, "{op}: {r}");
    }
    // q naming p's sweep id under its own project finds nothing of p's
    let (c, _) = gql(&a, &a.q, "CreateAgent", json!({ "host": "h", "projectName": "q", "sweep": sweep })).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    let forged = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!(["agent", "q", sweep, 1]).to_string());
    let (c, _) = gql(&a, &a.q, "Heartbeat", json!({ "id": forged, "runState": "{}" })).await;
    assert_eq!(c, StatusCode::NOT_FOUND);
    // bad configs: refused with the reason
    for bad in ["method: grid\nparameters:\n  x: {min: 0, max: 1}\n", "a: &x [1]\nb: *x\n", "method: [unclosed\n"] {
        let (c, r) = gql(&a, &a.p, "UpsertSweep", json!({ "config": bad, "projectName": "p" })).await;
        assert_eq!(c, StatusCode::BAD_REQUEST, "{bad}: {r}");
    }
}
