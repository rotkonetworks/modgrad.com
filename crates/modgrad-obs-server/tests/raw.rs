//! The raw byte routes (design `obs-client-side.md` §3.1 to §3.3): ranges,
//! committed clipping, ETags, the manifest, the offsets-only SSE event, and
//! the memory bound on a 200 MB run. Access and epoch tests that need
//! accounts live in `portal.rs`.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use futures_util::StreamExt;
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const MAX_RESPONSE: usize = 8 << 20;

fn tmp(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("obs-raw-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn app(tag: &str) -> (Router, PathBuf) {
    let root = tmp(tag);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig { dev: true, ..Default::default() }).unwrap();
    (router(AppState::new(ingest, read, Some(root.clone()), auth)), root)
}

async fn post(app: &Router, uri: &str, body: &str) -> StatusCode {
    let r = app.clone().oneshot(Request::post(uri).header("host", "obs.test").body(Body::from(body.to_string())).unwrap()).await.unwrap();
    r.status()
}

async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method("GET").uri(uri).header("host", "obs.test");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let (code, h) = (resp.status(), resp.headers().clone());
    (code, h, to_bytes(resp.into_body(), 64 << 20).await.unwrap().to_vec())
}

fn hdr(h: &HeaderMap, k: &str) -> String {
    h.get(k).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
}

/// Append `bytes` of valid metric rows straight to the run's file, then log one row through
/// the server: the server publishes the file's length as the new committed length.
async fn grow_metrics(app: &Router, root: &std::path::Path, run: &str, bytes: usize, last_step: u64) {
    let row = b"{\"step\":1000000,\"t\":0.5,\"loss\":0.123456}\n";
    let mut f = std::fs::OpenOptions::new().append(true).open(root.join("runs").join(run).join("metrics.jsonl")).unwrap();
    let block = row.repeat(4096);
    let mut left = bytes;
    while left > 0 {
        let n = left.min(block.len());
        // whole rows only: the file stays a valid stream
        let n = n - n % row.len();
        f.write_all(&block[..n.max(row.len())]).unwrap();
        left = left.saturating_sub(n.max(row.len()));
    }
    f.flush().unwrap();
    assert_eq!(post(app, &format!("/api/v1/runs/{run}/log"), &format!("{{\"step\": {last_step}, \"loss\": 1}}")).await, StatusCode::OK);
}

async fn small_run(app: &Router, run: &str, rows: u64) {
    for s in 0..rows {
        assert_eq!(post(app, &format!("/api/v1/runs/{run}/log"), &format!("{{\"step\": {s}, \"loss\": {}, \"acc\": 0.5}}", 1.0 / (1.0 + s as f64))).await, StatusCode::OK);
    }
}

fn file_bytes(root: &std::path::Path, run: &str, name: &str) -> Vec<u8> {
    std::fs::read(root.join("runs").join(run).join(name)).unwrap()
}

#[tokio::test]
async fn ranges_are_clipped_to_the_committed_length() {
    let (app, root) = app("ranges");
    small_run(&app, "exp/a", 20).await;
    let file = file_bytes(&root, "exp/a", "metrics.jsonl");
    let c = file.len();
    let uri = "/api/v1/runs/exp/a/raw/metrics";

    // no Range: the whole stream, a 200
    let (code, h, body) = get(&app, uri, &[]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::OK, file.as_slice()));
    assert_eq!(hdr(&h, "content-type"), "application/x-ndjson");
    assert_eq!(hdr(&h, "x-obs-committed"), c.to_string());
    assert_eq!(hdr(&h, "content-length"), c.to_string());
    assert_eq!(hdr(&h, "accept-ranges"), "bytes");

    // a-b
    let (code, h, body) = get(&app, uri, &[("range", "bytes=3-40")]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::PARTIAL_CONTENT, &file[3..=40]));
    assert_eq!(hdr(&h, "content-range"), format!("bytes 3-40/{c}"));
    // a-: to the committed end
    let (code, h, body) = get(&app, uri, &[("range", "bytes=10-")]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::PARTIAL_CONTENT, &file[10..]));
    assert_eq!(hdr(&h, "content-range"), format!("bytes 10-{}/{c}", c - 1));
    // a-b past the end is clipped
    let (code, h, body) = get(&app, uri, &[("range", &format!("bytes={}-{}", c - 5, c + 1_000_000))]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::PARTIAL_CONTENT, &file[c - 5..]));
    assert_eq!(hdr(&h, "content-range"), format!("bytes {}-{}/{c}", c - 5, c - 1));
    // -n, and -n larger than the stream
    let (code, h, body) = get(&app, uri, &[("range", "bytes=-17")]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::PARTIAL_CONTENT, &file[c - 17..]));
    assert_eq!(hdr(&h, "content-range"), format!("bytes {}-{}/{c}", c - 17, c - 1));
    let (code, _, body) = get(&app, uri, &[("range", &format!("bytes=-{}", c * 10))]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::PARTIAL_CONTENT, file.as_slice()));

    // a first byte at or past the committed length: 416, and the length is said
    for r in [format!("bytes={c}-"), format!("bytes={}-{}", c + 10, c + 20), "bytes=99999999999999999999999-".into(), "bytes=-0".into()] {
        let (code, h, _) = get(&app, uri, &[("range", &r)]).await;
        assert_eq!(code, StatusCode::RANGE_NOT_SATISFIABLE, "{r}");
        assert_eq!(hdr(&h, "content-range"), format!("bytes */{c}"), "{r}");
        assert_eq!(hdr(&h, "x-obs-committed"), c.to_string(), "{r}");
    }
    // what the server does not serve says so (400 teaches), it does not guess
    for r in ["bytes=5-1", "bytes=0-1,4-5", "items=0-1", "bytes=x-"] {
        let (code, _, body) = get(&app, uri, &[("range", r)]).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{r}");
        assert!(serde_json::from_slice::<Value>(&body).unwrap()["example"].is_string());
    }
    // unknown stream, unknown run
    assert_eq!(get(&app, "/api/v1/runs/exp/a/raw/nope", &[]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/api/v1/runs/exp/zzz/raw/metrics", &[]).await.0, StatusCode::NOT_FOUND);
    // arrays and events are empty streams here: 200 with no bytes, 416 for any range
    let (code, h, body) = get(&app, "/api/v1/runs/exp/a/raw/arrays", &[]).await;
    assert_eq!((code, body.len(), hdr(&h, "x-obs-committed")), (StatusCode::OK, 0, "0".to_string()));
    assert_eq!(get(&app, "/api/v1/runs/exp/a/raw/arrays", &[("range", "bytes=0-")]).await.0, StatusCode::RANGE_NOT_SATISFIABLE);
}

#[tokio::test]
async fn a_torn_tail_is_not_served() {
    let (app, root) = app("torn");
    small_run(&app, "exp/a", 5).await;
    post(&app, "/api/v1/runs/exp/a/log", r#"{"events": ["hello"]}"#).await;
    let good = file_bytes(&root, "exp/a", "metrics.jsonl");
    // a crashed or in-flight writer: bytes past the committed length with no newline
    std::fs::OpenOptions::new().append(true).open(root.join("runs/exp/a/metrics.jsonl")).unwrap().write_all(b"{\"step\": 9999, \"lo").unwrap();
    let (code, h, body) = get(&app, "/api/v1/runs/exp/a/raw/metrics", &[]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::OK, good.as_slice()));
    assert_eq!(hdr(&h, "x-obs-committed"), good.len().to_string());
    let (code, _, body) = get(&app, "/api/v1/runs/exp/a/raw/metrics", &[("range", &format!("bytes={}-", good.len() - 3))]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::PARTIAL_CONTENT, &good[good.len() - 3..]));
    assert_eq!(get(&app, "/api/v1/runs/exp/a/raw/metrics", &[("range", &format!("bytes={}-", good.len()))]).await.0, StatusCode::RANGE_NOT_SATISFIABLE);

    // samples are outside the snapshot: their committed length is the file length at the
    // request, backed off to the last newline
    post(&app, "/api/v1/runs/exp/a/samples", r#"{"step": 0, "prompt": "q", "completion": "a"}"#).await;
    let s = file_bytes(&root, "exp/a", "samples.jsonl");
    assert!(s.ends_with(b"\n"));
    std::fs::OpenOptions::new().append(true).open(root.join("runs/exp/a/samples.jsonl")).unwrap().write_all(b"{\"step\": 1, \"comp").unwrap();
    let (code, h, body) = get(&app, "/api/v1/runs/exp/a/raw/samples", &[]).await;
    assert_eq!((code, body.as_slice()), (StatusCode::OK, s.as_slice()));
    assert_eq!(hdr(&h, "x-obs-committed"), s.len().to_string());
    // the tail completes: it is served whole
    std::fs::OpenOptions::new().append(true).open(root.join("runs/exp/a/samples.jsonl")).unwrap().write_all(b"letion\": \"b\"}\n").unwrap();
    let (_, _, body) = get(&app, "/api/v1/runs/exp/a/raw/samples", &[]).await;
    assert_eq!(body, file_bytes(&root, "exp/a", "samples.jsonl"));
    assert!(body.len() > s.len());
}

#[tokio::test]
async fn a_response_is_at_most_8_mib() {
    let (app, root) = app("page");
    small_run(&app, "exp/a", 3).await;
    grow_metrics(&app, &root, "exp/a", 20 << 20, 5).await;
    let file = file_bytes(&root, "exp/a", "metrics.jsonl");
    let c = file.len();
    assert!(c > 2 * MAX_RESPONSE + 100);
    let uri = "/api/v1/runs/exp/a/raw/metrics";
    // no Range on a stream over the page: refused with a pointer, never a truncated 200
    let (code, h, body) = get(&app, uri, &[]).await;
    assert_eq!(code, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(String::from_utf8_lossy(&body).contains("bytes=0-8388607"));
    assert_eq!(hdr(&h, "x-obs-committed"), c.to_string());
    // pages: the whole stream, 8 MiB at a time, from open-ended ranges
    let mut got = Vec::new();
    let mut at = 0;
    while at < c {
        let (code, h, body) = get(&app, uri, &[("range", &format!("bytes={at}-"))]).await;
        assert_eq!(code, StatusCode::PARTIAL_CONTENT);
        assert!(body.len() <= MAX_RESPONSE);
        assert_eq!(hdr(&h, "content-range"), format!("bytes {at}-{}/{c}", at + body.len() - 1));
        assert_eq!(hdr(&h, "content-length"), body.len().to_string());
        got.extend_from_slice(&body);
        at += body.len();
    }
    assert!(got == file, "the pages must reassemble the file");
    // a closed range wider than a page, and a suffix wider than a page, are cut at the page
    let (_, h, body) = get(&app, uri, &[("range", &format!("bytes=7-{}", c - 1))]).await;
    assert_eq!((body.len(), hdr(&h, "content-range")), (MAX_RESPONSE, format!("bytes 7-{}/{c}", 7 + MAX_RESPONSE - 1)));
    let (_, h, body) = get(&app, uri, &[("range", &format!("bytes=-{}", c - 11))]).await;
    assert_eq!((body.len(), hdr(&h, "content-range")), (MAX_RESPONSE, format!("bytes 11-{}/{c}", 11 + MAX_RESPONSE - 1)));
}

#[tokio::test]
async fn etags_name_the_committed_bytes() {
    let (app, _) = app("etag");
    small_run(&app, "exp/a", 4).await;
    let uri = "/api/v1/runs/exp/a/raw/metrics";
    let (code, h, body) = get(&app, uri, &[]).await;
    assert_eq!(code, StatusCode::OK);
    let etag = hdr(&h, "etag");
    assert_eq!(etag, format!("\"0-metrics-{}\"", body.len()));
    assert!(hdr(&h, "cache-control").contains("max-age=0"), "a public project revalidates: {}", hdr(&h, "cache-control"));
    // unchanged: 304 with no body, validators repeated, also for a ranged request and a list
    for inm in [etag.clone(), format!("W/{etag}"), format!("\"x\", {etag}"), "*".to_string()] {
        let (code, h, body) = get(&app, uri, &[("if-none-match", &inm)]).await;
        assert_eq!((code, body.len(), hdr(&h, "etag")), (StatusCode::NOT_MODIFIED, 0, etag.clone()), "{inm}");
        assert_eq!(hdr(&h, "x-obs-committed"), body.len().max(hdr(&h, "x-obs-committed").parse().unwrap()).to_string());
    }
    assert_eq!(get(&app, uri, &[("if-none-match", &etag), ("range", "bytes=0-3")]).await.0, StatusCode::NOT_MODIFIED);
    // another stream's tag does not match; a write moves the tag
    assert_eq!(get(&app, uri, &[("if-none-match", "\"0-events-0\"")]).await.0, StatusCode::OK);
    post(&app, "/api/v1/runs/exp/a/log", r#"{"step": 99, "loss": 1}"#).await;
    let (code, h, body2) = get(&app, uri, &[("if-none-match", &etag)]).await;
    assert_eq!(code, StatusCode::OK);
    assert_ne!(hdr(&h, "etag"), etag);
    assert_eq!(hdr(&h, "etag"), format!("\"0-metrics-{}\"", body2.len()));
    assert!(body2.len() > body.len());
    // If-Range with a stale tag: the range is ignored (the representation changed under the client)
    let (code, _, b) = get(&app, uri, &[("range", "bytes=0-3"), ("if-range", &etag)]).await;
    assert_eq!((code, b.len()), (StatusCode::OK, body2.len()));
    let (code, _, b) = get(&app, uri, &[("range", "bytes=0-3"), ("if-range", &hdr(&h, "etag"))]).await;
    assert_eq!((code, b.len()), (StatusCode::PARTIAL_CONTENT, 4));
}

#[tokio::test]
async fn the_manifest_is_server_written_facts_only() {
    let (app, root) = app("manifest");
    post(&app, "/api/v1/runs/exp/a/log", r#"{"step": 0, "loss": 2, "acc": 0.5}"#).await;
    post(&app, "/api/v1/runs/exp/a/log", &json!({"step": 1, "loss": 1, "w": {"tensor": {"shape": [2], "data": [1.0, 2.0]}}}).to_string()).await;
    post(&app, "/api/v1/runs/exp/a/log", r#"{"events": ["hello"]}"#).await;
    // one JSONL file made unreadable: a manifest that parsed (or opened) it would fail or change
    let (code, _, before) = get(&app, "/api/v1/runs/exp/a/manifest", &[]).await;
    assert_eq!(code, StatusCode::OK);
    use std::os::unix::fs::PermissionsExt;
    for f in ["metrics.jsonl", "arrays.jsonl", "events.jsonl"] {
        std::fs::set_permissions(root.join("runs/exp/a").join(f), std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let (code, h, after) = get(&app, "/api/v1/runs/exp/a/manifest", &[]).await;
    for f in ["metrics.jsonl", "arrays.jsonl", "events.jsonl"] {
        std::fs::set_permissions(root.join("runs/exp/a").join(f), std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert_eq!(code, StatusCode::OK);
    let (a, b): (Value, Value) = (serde_json::from_slice(&before).unwrap(), serde_json::from_slice(&after).unwrap());
    assert_eq!(a, b, "the manifest does not depend on the JSONL files' contents or readability");
    assert_eq!(hdr(&h, "content-type"), "application/json");

    // exactly these fields, none derived from rows (no last_step, row counts, n_samples, min/max, ...)
    let mut keys: Vec<&str> = a.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["committed", "config", "epoch", "finished", "keys", "meta", "name", "run", "start_unix", "summary", "updated"]);
    assert_eq!((a["run"].clone(), a["epoch"].clone(), a["finished"].clone()), (json!("exp/a"), json!(0), json!(false)));
    assert_eq!(a["keys"], json!({ "metrics": ["acc", "loss"], "arrays": ["w"] }));
    let c = |f: &str| file_bytes(&root, "exp/a", f).len() as u64;
    assert!(c("events.jsonl") > 0);
    assert_eq!(a["committed"], json!({ "metrics": c("metrics.jsonl"), "arrays": c("arrays.jsonl"), "events": c("events.jsonl"), "samples": 0 }));
    assert!(a["start_unix"].as_f64().unwrap() > 1e9 && a["updated"].as_f64().unwrap() > 1e9);
    // the committed lengths are the X-Obs-Committed of the raw routes
    for s in ["metrics", "arrays", "events"] {
        let (_, h, _) = get(&app, &format!("/api/v1/runs/exp/a/raw/{s}"), &[]).await;
        assert_eq!(hdr(&h, "x-obs-committed"), a["committed"][s].to_string(), "{s}");
    }
    // finish: flag, elapsed and summary arrive without any row being read
    post(&app, "/api/v1/runs/exp/a/finish", r#"{"exit_code": 0}"#).await;
    let (_, _, m) = get(&app, "/api/v1/runs/exp/a/manifest", &[]).await;
    let m: Value = serde_json::from_slice(&m).unwrap();
    assert_eq!((m["finished"].clone(), m["summary"]["exit_code"].clone()), (json!(true), json!(0)));
    assert!(m["elapsed_s"].is_number() && m["end_unix"].is_number());
    assert_eq!(get(&app, "/api/v1/runs/exp/nope/manifest", &[]).await.0, StatusCode::NOT_FOUND);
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

/// The next frame of any kind: (event, data).
async fn next_any(body: &mut (impl futures_util::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin), buf: &mut String) -> (String, Value) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(i) = buf.find("\n\n") {
                let frame: String = buf.drain(..i + 2).collect();
                let ev = frame.lines().find_map(|l| l.strip_prefix("event: ")).unwrap_or("").to_string();
                let data = frame.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or("null");
                if let Ok(v) = serde_json::from_str(data) {
                    return (ev, v);
                }
                continue;
            }
            let chunk = body.next().await.expect("stream ended").unwrap();
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no event within 5 s; buffer: {buf}"))
}

/// Frames until a `committed` for `stream` reaches `want`; every frame seen on the way.
async fn until_committed(body: &mut (impl futures_util::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin), buf: &mut String, stream: &str, want: u64) -> Vec<(String, Value)> {
    let mut seen = Vec::new();
    loop {
        let (k, v) = next_any(body, buf).await;
        let done = k == "committed" && v["stream"] == stream && v["committed"] == json!(want);
        if k == "committed" && v["stream"] == stream {
            assert!(v["committed"].as_u64().unwrap() <= want, "{v}");
        }
        seen.push((k, v));
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn sse_announces_committed_offsets_after_a_write() {
    let (app, root) = app("sse");
    small_run(&app, "s/r", 1).await;
    let resp = app.clone().oneshot(Request::get("/api/v1/runs/s/r/stream").body(Body::empty()).unwrap()).await.unwrap();
    let mut body = resp.into_body().into_data_stream();
    let mut buf = String::new();
    next_event(&mut body, &mut buf, "hello").await;
    post(&app, "/api/v1/runs/s/r/log", r#"{"step": 7, "loss": 3}"#).await;
    let want = file_bytes(&root, "s/r", "metrics.jsonl").len() as u64;
    // the live task may still be announcing the row logged before the subscription: read up to ours
    let seen = until_committed(&mut body, &mut buf, "metrics", want).await;
    let (_, ev) = seen.last().unwrap();
    assert_eq!((ev["run"].clone(), ev["finished"].clone()), (json!("s/r"), json!(false)), "{ev}");
    assert!(ev["unix"].as_f64().unwrap() > 1e9);
    // the offset is what the raw route serves
    let (_, h, _) = get(&app, "/api/v1/runs/s/r/raw/metrics", &[]).await;
    assert_eq!(hdr(&h, "x-obs-committed"), want.to_string());
    // the older event kinds still go out beside it (rows is sent before the offset)
    assert!(seen.iter().any(|(k, v)| k == "rows" && v["rows"][0]["step"] == 7), "{seen:?}");
    // events and samples have their own offsets
    post(&app, "/api/v1/runs/s/r/log", r#"{"events": ["x"]}"#).await;
    until_committed(&mut body, &mut buf, "events", file_bytes(&root, "s/r", "events.jsonl").len() as u64).await;
    post(&app, "/api/v1/runs/s/r/samples", r#"{"step": 7, "prompt": "q", "completion": "a"}"#).await;
    until_committed(&mut body, &mut buf, "samples", file_bytes(&root, "s/r", "samples.jsonl").len() as u64).await;
    // finish: the offsets are announced again with finished = true
    post(&app, "/api/v1/runs/s/r/finish", "{}").await;
    loop {
        let (k, v) = next_any(&mut body, &mut buf).await;
        if k == "committed" && v["finished"] == json!(true) {
            break;
        }
    }
}

// --------------------------------------------------------------- memory bound

fn vm_hwm_kb(pid: u32) -> u64 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    s.lines().find_map(|l| l.strip_prefix("VmHWM:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok()).unwrap()
}

/// One HTTP/1.1 request on a fresh connection; `(status, headers text, body bytes read)`.
/// The body is read and dropped, never kept.
fn http_drain(addr: &str, path: &str, extra: &str, body: &str) -> (u16, String, u64) {
    use std::io::Read;
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let method = if body.is_empty() { "GET" } else { "POST" };
    write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}", body.len()).unwrap();
    let (mut head, mut buf, mut total) = (Vec::new(), vec![0u8; 256 << 10], 0u64);
    let mut in_body = false;
    loop {
        let n = s.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        if in_body {
            total += n as u64;
        } else {
            head.extend_from_slice(&buf[..n]);
            if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                in_body = true;
                total = (head.len() - i - 4) as u64;
                head.truncate(i);
            }
        }
    }
    let head = String::from_utf8_lossy(&head).to_string();
    (head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap(), head, total)
}

/// Serving a 200 MB metrics file in 8 MiB pages keeps the server's peak RSS within 32 MB of
/// its idle peak (design invariant 1: server memory per request is O(1) in the run's size).
/// Uses `OBS_SERVER_BIN` (a release build) when set, else `target/release/modgrad-server`
/// beside this crate's target dir, else this test build's own binary.
#[test]
fn serving_a_200_mb_run_in_pages_is_o1_memory() {
    let bin = std::env::var_os("OBS_SERVER_BIN").map(PathBuf::from).filter(|p| p.exists()).or_else(|| {
        let t = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
        Some(t.join("release/modgrad-server")).filter(|p| p.exists())
    });
    let (bin, kind) = match bin {
        Some(b) => (b, "release"),
        None => (PathBuf::from(env!("CARGO_BIN_EXE_modgrad-server")), "test-profile"),
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let addr = format!("127.0.0.1:{port}");
    let root = tmp("mem");
    std::fs::create_dir_all(&root).unwrap();
    let child = std::process::Command::new(&bin)
        .args(["--root", root.to_str().unwrap(), "--listen", &addr, "--dev", "--no-static"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let pid = child.id();
    let _guard = Kill(child);
    for _ in 0..100 {
        if std::net::TcpStream::connect(&addr).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(http_drain(&addr, "/api/v1/runs/big/r/log", "", r#"{"step": 0, "loss": 1}"#).0, 200);

    // 200 MB of valid rows appended behind the server's back, then one logged row: the server
    // publishes the file's length as committed
    let row = b"{\"step\":1000000,\"t\":0.5,\"loss\":0.123456}\n";
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(root.join("runs/big/r/metrics.jsonl")).unwrap();
        let block = row.repeat(4096);
        let mut written = 0usize;
        while written < 200 << 20 {
            f.write_all(&block).unwrap();
            written += block.len();
        }
    }
    assert_eq!(http_drain(&addr, "/api/v1/runs/big/r/log", "", r#"{"step": 5, "loss": 1}"#).0, 200);
    // warm: the paths a read touches, on a small stream, so the idle peak includes their one-time costs
    for _ in 0..3 {
        http_drain(&addr, "/api/v1/runs/big/r/manifest", "", "");
        http_drain(&addr, "/api/v1/runs/big/r/raw/events", "", "");
        http_drain(&addr, "/api/v1/runs/big/r/raw/metrics", "Range: bytes=0-4095\r\n", "");
    }
    let idle = vm_hwm_kb(pid);

    let (_, head, _) = http_drain(&addr, "/api/v1/runs/big/r/raw/metrics", "Range: bytes=0-0\r\n", "");
    let committed: u64 = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("x-obs-committed:").and_then(|v| v.trim().parse().ok())).unwrap_or_else(|| panic!("no x-obs-committed in {head:?}"));
    assert!(committed > 200 << 20, "{committed}");
    let (mut at, mut pages) = (0u64, 0);
    while at < committed {
        let (code, head, n) = http_drain(&addr, "/api/v1/runs/big/r/raw/metrics", &format!("Range: bytes={at}-\r\n"), "");
        assert_eq!(code, 206, "{head}");
        assert!(n <= MAX_RESPONSE as u64 && n > 0);
        at += n;
        pages += 1;
    }
    assert_eq!(at, committed);
    assert!(pages >= 25, "{pages}");
    let peak = vm_hwm_kb(pid);
    eprintln!("raw-memory ({kind} {}): committed {committed} B in {pages} pages; VmHWM idle {idle} kB, after {peak} kB, delta {} kB", bin.display(), peak.saturating_sub(idle));
    assert!(peak.saturating_sub(idle) <= 32 * 1024, "VmHWM grew {} kB serving {committed} bytes ({kind} build)", peak.saturating_sub(idle));
    let _ = std::fs::remove_dir_all(&root);
}
