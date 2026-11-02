//! Review r15 (R15-02, R15-03): a 64 MiB file costs O(1) memory to download or upload, however many
//! run at once. One test fn: it reads the process's peak resident size (`VmHWM`), which the other
//! tests of a file would move.

use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use futures_util::StreamExt;
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, open};
use std::convert::Infallible;
use std::io::Write;
use tower::ServiceExt;

fn hwm_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l| l.starts_with("VmHWM")).and_then(|l| l.split_whitespace().nth(1)).and_then(|n| n.parse().ok()).unwrap()
}

const FILE: usize = 48 << 20;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_and_uploads_of_big_files_hold_a_chunk() {
    let root = std::env::temp_dir().join(format!("obs-mem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig { dev: true, ..Default::default() }).unwrap();
    let app = router(AppState::new(ingest, read, Some(root.clone()), auth));
    let r = app.clone().oneshot(Request::post("/api/v1/runs/r/log").header("host", "t").body(Body::from(r#"{"step":0,"loss":1}"#)).unwrap()).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    // a 48 MiB file written straight to the store, a megabyte at a time
    let dir = root.join("runs/r/files");
    std::fs::create_dir_all(&dir).unwrap();
    let mut f = std::fs::File::create(dir.join("big.bin")).unwrap();
    let mb = vec![7u8; 1 << 20];
    for _ in 0..FILE >> 20 {
        f.write_all(&mb).unwrap();
    }
    drop((f, mb));

    let before = hwm_kib();
    // 16 parallel downloads of the whole file (768 MiB if each were read into memory), each read to the end
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            let resp = app.oneshot(Request::get("/api/v1/runs/r/files/big.bin").header("host", "t").body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let mut s = resp.into_body().into_data_stream();
            let mut n = 0usize;
            while let Some(c) = s.next().await {
                n += c.unwrap().len();
                tokio::task::yield_now().await;
            }
            n
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), FILE);
    }
    let after_dl = hwm_kib();
    assert!((after_dl - before) < 32 << 10, "16 downloads of {} MiB raised the peak by {} MiB", FILE >> 20, (after_dl - before) >> 10);

    // two parallel uploads (the per-client limit) of 48 MiB, one piece at a time
    let mut tasks = Vec::new();
    for i in 0..2 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            let s = futures_util::stream::iter((0..48).map(|k| Ok::<_, Infallible>(Bytes::from(vec![k as u8; 1 << 20]))));
            let req = Request::put(format!("/api/v1/runs/r/files/up{i}.bin")).header("host", "t").header("content-length", FILE.to_string()).body(Body::from_stream(s)).unwrap();
            app.oneshot(req).await.unwrap().status()
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), StatusCode::OK);
    }
    let after_ul = hwm_kib();
    assert!((after_ul - after_dl) < 32 << 10, "2 uploads of {} MiB raised the peak by {} MiB", FILE >> 20, (after_ul - after_dl) >> 10);
    assert_eq!(std::fs::metadata(dir.join("up1.bin")).unwrap().len(), FILE as u64);
    let _ = std::fs::remove_dir_all(&root);
}
