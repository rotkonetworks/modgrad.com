//! Review r15 (R15-02, R15-03): run files stream to and from disk, and large bodies are gated.
//! No sockets: the router is a tower service. The gate's slots are process-wide statics, so the
//! upload tests that touch them are one test fn.

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use futures_util::StreamExt;
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::quota::QuotaConfig;
use modgrad_obs_server::upload;
use modgrad_obs_server::{IngestConfig, open};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tower::ServiceExt;

const CHUNK: usize = 128 << 10;

/// The gate's slots are process-wide: tests that send large bodies take turns.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct App {
    r: Router,
    root: PathBuf,
    tok: String,
}

fn app(tag: &str, quota: Option<u64>) -> App {
    static N: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!("obs-sf-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let mut auth = Auth::open(&root, AuthConfig { dev: false, ..Default::default() }).unwrap();
    if let Some(q) = quota {
        auth = auth.with_quota(&root, QuotaConfig { anon_bytes: Some(q), ..Default::default() });
    }
    let tok = auth.add_project_token("anon-t").unwrap();
    let r = router(AppState::new(ingest, read, Some(root.clone()), auth));
    App { r, root, tok }
}

impl App {
    async fn call(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: Body) -> (StatusCode, HeaderMap, Body) {
        let mut b = Request::builder().method(method).uri(uri).header("host", "obs.test").header("authorization", format!("Bearer {}", self.tok));
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = self.r.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let (p, body) = resp.into_parts();
        (p.status, p.headers, body)
    }
    async fn run(&self) {
        let (c, _, _) = self.call("POST", "/api/v1/runs/r/log", &[], Body::from(r#"{"step":0,"loss":1}"#)).await;
        assert_eq!(c, StatusCode::OK);
    }
    async fn put(&self, path: &str, bytes: &[u8]) -> StatusCode {
        self.call("PUT", &format!("/api/v1/runs/anon-t/r/files/{path}"), &[("content-length", &bytes.len().to_string())], Body::from(bytes.to_vec())).await.0
    }
    fn files(&self) -> PathBuf {
        self.root.join("runs/anon-t/r/files")
    }
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i.wrapping_mul(31) ^ (i >> 8)) as u8).collect()
}

/// Frames of a body: (bytes, largest frame, count).
async fn drain(body: Body) -> (Vec<u8>, usize, usize) {
    let mut s = body.into_data_stream();
    let (mut all, mut max, mut n) = (Vec::new(), 0, 0);
    while let Some(f) = s.next().await {
        let f = f.unwrap();
        max = max.max(f.len());
        n += 1;
        all.extend_from_slice(&f);
    }
    (all, max, n)
}

fn h<'a>(m: &'a HeaderMap, k: &str) -> &'a str {
    m.get(k).map_or("", |v| v.to_str().unwrap())
}

#[tokio::test]
async fn download_streams_in_chunks_with_ranges_and_safety_headers() {
    let _turn = SERIAL.lock().await;
    let a = app("dl", None);
    a.run().await;
    let data = pattern(3 * (1 << 20) + 12345);
    assert_eq!(a.put("ckpt/big.bin", &data).await, StatusCode::OK);
    let uri = "/api/v1/runs/anon-t/r/files/ckpt/big.bin";

    // whole file: Content-Length set, never a frame over one chunk, safety headers kept
    let (c, hd, body) = a.call("GET", uri, &[], Body::empty()).await;
    assert_eq!(c, StatusCode::OK);
    assert_eq!(h(&hd, "content-length"), data.len().to_string());
    assert_eq!(h(&hd, "accept-ranges"), "bytes");
    assert_eq!(h(&hd, "content-type"), "application/octet-stream");
    assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
    assert_eq!(h(&hd, "content-security-policy"), "sandbox; default-src 'none'");
    assert_eq!(h(&hd, "content-disposition"), "attachment; filename=\"big.bin\"");
    let (got, max, frames) = drain(body).await;
    assert!(got == data, "the bytes differ");
    assert!(max <= CHUNK, "a frame of {max} bytes: the body is not streamed in chunks");
    assert!(frames >= data.len() / CHUNK, "{frames} frames");

    // ranges: the first byte, an open range, a suffix, a clipped end
    let n = data.len();
    for (spec, lo, hi) in [("bytes=0-0", 0, 0), ("bytes=5-", 5, n - 1), ("bytes=-10", n - 10, n - 1), ("bytes=100-99999999999", 100, n - 1), ("bytes=1000000-1000999", 1_000_000, 1_000_999)] {
        let (c, hd, body) = a.call("GET", uri, &[("range", spec)], Body::empty()).await;
        assert_eq!(c, StatusCode::PARTIAL_CONTENT, "{spec}");
        assert_eq!(h(&hd, "content-range"), format!("bytes {lo}-{hi}/{n}"), "{spec}");
        assert_eq!(h(&hd, "content-length"), (hi - lo + 1).to_string(), "{spec}");
        assert_eq!(h(&hd, "content-type"), "application/octet-stream");
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
        let (got, max, _) = drain(body).await;
        assert!(got == data[lo..=hi], "{spec}");
        assert!(max <= CHUNK);
    }
    // not satisfiable: 416 says how long the file is
    for spec in [format!("bytes={n}-"), "bytes=-0".to_string()] {
        let (c, hd, _) = a.call("GET", uri, &[("range", &spec)], Body::empty()).await;
        assert_eq!(c, StatusCode::RANGE_NOT_SATISFIABLE, "{spec}");
        assert_eq!(h(&hd, "content-range"), format!("bytes */{n}"));
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
    }
    // malformed or multiple ranges: 400, as the raw route; If-Range has no validator here: whole file
    for spec in ["bytes=0-1,5-6", "items=0-1", "bytes=9-3", "bytes=abc"] {
        assert_eq!(a.call("GET", uri, &[("range", spec)], Body::empty()).await.0, StatusCode::BAD_REQUEST, "{spec}");
    }
    let (c, hd, _) = a.call("GET", uri, &[("range", "bytes=0-0"), ("if-range", "\"x\"")], Body::empty()).await;
    assert_eq!((c, h(&hd, "content-length")), (StatusCode::OK, n.to_string().as_str()));

    // an empty file: 200 with length 0, any range is 416
    assert_eq!(a.put("empty.bin", b"").await, StatusCode::OK);
    let (c, hd, body) = a.call("GET", "/api/v1/runs/anon-t/r/files/empty.bin", &[], Body::empty()).await;
    assert_eq!((c, h(&hd, "content-length")), (StatusCode::OK, "0"));
    assert!(drain(body).await.0.is_empty());
    assert_eq!(a.call("GET", "/api/v1/runs/anon-t/r/files/empty.bin", &[("range", "bytes=0-0")], Body::empty()).await.0, StatusCode::RANGE_NOT_SATISFIABLE);

    // a link out of the store is refused, as before
    std::os::unix::fs::symlink("/etc/hostname", a.files().join("link.txt")).unwrap();
    assert_eq!(a.call("GET", "/api/v1/runs/anon-t/r/files/link.txt", &[], Body::empty()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.call("GET", "/api/v1/runs/anon-t/r/files/nope.bin", &[], Body::empty()).await.0, StatusCode::NOT_FOUND);
}

/// A body of `chunks` pieces of `size` bytes, counting how many were pulled.
fn counted(chunks: usize, size: usize) -> (Body, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let s = futures_util::stream::iter((0..chunks).map(move |i| {
        n2.fetch_add(1, Ordering::SeqCst);
        Ok::<_, Infallible>(Bytes::from(vec![i as u8; size]))
    }));
    (Body::from_stream(s), n)
}

fn temp_files(a: &App) -> Vec<String> {
    std::fs::read_dir(a.files()).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with('.')).collect()
}

#[tokio::test]
async fn upload_length_and_quota_are_enforced_before_and_during_the_stream() {
    let _turn = SERIAL.lock().await;
    let a = app("ul", Some(6 << 20));
    a.run().await;
    let uri = "/api/v1/runs/anon-t/r/files/x.bin";

    // a good upload, streamed in pieces, lands whole
    let (b, pulled) = counted(40, 100_000);
    let (c, _, _) = a.call("PUT", uri, &[("content-length", "4000000")], b).await;
    assert_eq!((c, pulled.load(Ordering::SeqCst)), (StatusCode::OK, 40));
    assert_eq!(std::fs::metadata(a.files().join("x.bin")).unwrap().len(), 4_000_000);
    assert!(temp_files(&a).is_empty());

    // declared over the file cap: 413 before a byte is read
    let (b, pulled) = counted(4, 1000);
    let (c, _, _) = a.call("PUT", "/api/v1/runs/anon-t/r/files/huge.bin", &[("content-length", &(65u64 << 20).to_string())], b).await;
    assert_eq!((c, pulled.load(Ordering::SeqCst)), (StatusCode::PAYLOAD_TOO_LARGE, 0));
    // declared over the project's quota (6 MiB, 4 MB used): 413 before a byte is read
    let (b, pulled) = counted(4, 1000);
    let (c, _, _) = a.call("PUT", "/api/v1/runs/anon-t/r/files/y.bin", &[("content-length", &(5u64 << 20).to_string())], b).await;
    assert_eq!((c, pulled.load(Ordering::SeqCst)), (StatusCode::PAYLOAD_TOO_LARGE, 0), "the quota is checked from the header");
    // a body longer than it declared stops at the lie; shorter is refused; no file, no temp file
    let (b, pulled) = counted(100, 100_000);
    let (c, _, _) = a.call("PUT", "/api/v1/runs/anon-t/r/files/z.bin", &[("content-length", "250000")], b).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    assert!(pulled.load(Ordering::SeqCst) <= 3, "read {} pieces of a 250000-byte body", pulled.load(Ordering::SeqCst));
    let (b, _) = counted(2, 100);
    let (c, _, _) = a.call("PUT", "/api/v1/runs/anon-t/r/files/z.bin", &[("content-length", "500")], b).await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    assert!(!a.files().join("z.bin").exists());
    assert!(temp_files(&a).is_empty(), "{:?}", temp_files(&a));

    // a chunked body declares nothing: the file cap and the quota stop it as it grows
    let (b, pulled) = counted(80, 1 << 20);
    let (c, _, _) = a.call("PUT", "/api/v1/runs/anon-t/r/files/chunked.bin", &[], b).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    let read = pulled.load(Ordering::SeqCst);
    assert!((3..=12).contains(&read), "the quota (6 MiB, 4 MB used) should stop a chunked body within a few MiB, read {read} MiB");
    assert!(!a.files().join("chunked.bin").exists() && temp_files(&a).is_empty());
    // the same without a quota stops at the 64 MiB file cap
    let b2 = app("ul2", None);
    b2.run().await;
    let (b, pulled) = counted(80, 1 << 20);
    let (c, _, _) = b2.call("PUT", "/api/v1/runs/anon-t/r/files/chunked.bin", &[], b).await;
    assert_eq!(c, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(pulled.load(Ordering::SeqCst), 65, "stops at the first piece past 64 MiB");
    assert!(temp_files(&b2).is_empty());

    // credentials come first: no token, no read
    let (b, pulled) = counted(4, 1000);
    let resp = b2.r.clone().oneshot(Request::put("/api/v1/runs/anon-t/r/files/n.bin").header("host", "obs.test").header("content-length", "4000").body(b).unwrap()).await.unwrap();
    assert!(resp.status().is_client_error() && resp.status() != StatusCode::PAYLOAD_TOO_LARGE, "{}", resp.status());
    assert_eq!(pulled.load(Ordering::SeqCst), 0);

    // the media path still reads a small upload back: a table becomes an event
    let table = br#"{"columns":["a"],"data":[[1]],"_type":"table"}"#;
    assert_eq!(a.put("media/table/tbl_3_abc.table.json", table).await, StatusCode::OK);
    let (c, _, body) = a.call("GET", "/api/v1/runs/anon-t/r/events", &[], Body::empty()).await;
    assert_eq!(c, StatusCode::OK);
    let txt = String::from_utf8(to_bytes(body, 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(txt.contains("table tbl"), "{txt}");
}

/// A body fed by hand: the first piece is there, the rest when `go` fires.
fn gated(first: usize, rest: usize) -> (Body, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let s = async_stream::stream! {
        yield Ok::<_, Infallible>(Bytes::from(vec![1u8; first]));
        let _ = rx.await;
        yield Ok(Bytes::from(vec![2u8; rest]));
    };
    (Body::from_stream(s), tx)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_bodies_are_gated_per_client_and_in_the_process() {
    let _turn = SERIAL.lock().await;
    let a = Arc::new(app("gate", None));
    a.run().await;
    assert_eq!(upload::in_flight(), 0);
    let (mb2, big) = ((2usize << 20).to_string(), (2usize << 20) + 100);
    let put = |a: Arc<App>, name: &'static str, ip: &'static str, body: Body, cl: String| async move {
        a.call("PUT", &format!("/api/v1/runs/anon-t/r/files/{name}"), &[("content-length", &cl), ("x-real-ip", ip)], body).await
    };

    // two large uploads from one client are in flight; a third is told 429 at once, unread
    let (b1, go1) = gated(1000, big - 1000);
    let (b2, go2) = gated(1000, big - 1000);
    let t1 = tokio::spawn(put(a.clone(), "a1", "10.0.0.1", b1, big.to_string()));
    let t2 = tokio::spawn(put(a.clone(), "a2", "10.0.0.1", b2, big.to_string()));
    let t0 = Instant::now();
    while upload::in_flight() < 2 {
        assert!(t0.elapsed() < Duration::from_secs(5), "slots not taken");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (b3, pulled) = counted(4, 1000);
    let t = Instant::now();
    let (c, hd, _) = put(a.clone(), "a3", "10.0.0.1", b3, mb2.clone()).await;
    assert_eq!(c, StatusCode::TOO_MANY_REQUESTS);
    assert!(t.elapsed() < Duration::from_millis(500) && pulled.load(Ordering::SeqCst) == 0);
    assert_eq!(h(&hd, "retry-after"), "2");
    // another client is served meanwhile; a small body takes no slot at all
    let (b4, go4) = gated(1000, big - 1000);
    let t4 = tokio::spawn(put(a.clone(), "b1", "10.0.0.2", b4, big.to_string()));
    while upload::in_flight() < 3 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(a.put("small.bin", b"tiny").await, StatusCode::OK);
    let _ = (go1.send(()), go2.send(()), go4.send(()));
    for t in [t1, t2, t4] {
        assert_eq!(t.await.unwrap().0, StatusCode::OK);
    }
    assert_eq!(upload::in_flight(), 0, "slots go back when the uploads end");
    assert_eq!(std::fs::metadata(a.files().join("a1")).unwrap().len(), big as u64);

    // the process holds GLOBAL: the next large body waits WAIT, then 503, its body unread
    let held: Vec<_> = {
        let mut v = Vec::new();
        for i in 0..upload::GLOBAL {
            v.push(upload::acquire(&format!("holder{i}"), Duration::from_secs(1)).await.unwrap());
        }
        v
    };
    assert_eq!(upload::acquire("late", Duration::from_millis(100)).await.unwrap_err(), upload::Refused::Busy);
    let (b5, pulled) = counted(4, 1000);
    let t = Instant::now();
    let (c, hd, _) = put(a.clone(), "late", "10.0.0.9", b5, mb2.clone()).await;
    assert_eq!(c, StatusCode::SERVICE_UNAVAILABLE);
    assert!(t.elapsed() >= upload::WAIT && t.elapsed() < upload::WAIT + Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!((h(&hd, "retry-after"), pulled.load(Ordering::SeqCst)), ("2", 0));
    // a chunked body (no length) is large too
    let r = a.r.clone().oneshot(Request::put("/api/v1/runs/anon-t/r/files/ch").header("host", "obs.test").header("authorization", format!("Bearer {}", a.tok)).header("transfer-encoding", "chunked").header("x-real-ip", "10.0.0.8").body(Body::from("x")).unwrap());
    assert_eq!(tokio::time::timeout(Duration::from_secs(6), r).await.unwrap().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    // a waiter gets a slot that frees within the wait
    let free = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(held);
    });
    let (bw, gow) = gated(10, 10);
    let w = tokio::spawn(put(a.clone(), "waited", "10.0.0.7", bw, mb2.clone()));
    tokio::time::sleep(Duration::from_millis(900)).await;
    let _ = gow.send(());
    // the declared length is 2 MiB and 20 bytes arrive: a short body is refused, but it was not 503
    assert_eq!(w.await.unwrap().0, StatusCode::BAD_REQUEST);
    free.await.unwrap();
    assert_eq!(upload::in_flight(), 0);
    let _ = big;
}
