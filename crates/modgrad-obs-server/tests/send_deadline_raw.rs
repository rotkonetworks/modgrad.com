//! Review r15 (R15-04): a streamed body of unknown size that declares a `Content-Length` (a raw
//! page, a downloaded file) gets the send deadline; a reader that stalls is cut off at it.

use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::serve::{SendPolicy, serve};
use modgrad_obs_server::{IngestConfig, open};
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Connect with a tiny receive buffer, ask for `path`, read the headers, then stop reading.
async fn stalled(addr: std::net::SocketAddr, path: &str, extra: &str) -> tokio::net::TcpStream {
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.set_recv_buffer_size(2048).unwrap();
    let mut c = sock.connect(addr).await.unwrap();
    c.write_all(format!("GET {path} HTTP/1.1\r\nhost: x\r\n{extra}\r\n").as_bytes()).await.unwrap();
    let mut head = [0u8; 64];
    c.read_exact(&mut head).await.unwrap();
    c
}

/// Seconds until the server closes `c` without anyone reading faster than `slow`.
async fn closed_within(mut c: tokio::net::TcpStream, secs: u64) -> Option<Duration> {
    let t0 = Instant::now();
    let mut sink = vec![0u8; 1 << 20];
    // read nothing until the deadline has surely passed, then see whether the connection is gone
    tokio::time::sleep(Duration::from_secs(secs)).await;
    let end = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match c.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
    // a live connection would still be delivering the 8 MiB: it must have ended well before that is read
    end.ok().map(|()| t0.elapsed())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_readers_of_raw_pages_and_files_are_closed_at_the_deadline() {
    let root = std::env::temp_dir().join(format!("obs-sdr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig { dev: true, ..Default::default() }).unwrap();
    let app = router(AppState::new(ingest, read, Some(root.clone()), auth));
    let lis = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = lis.local_addr().unwrap();
    // 1 s and nothing for size: any body that is still being sent after a second is cut
    tokio::spawn(serve(lis, app, SendPolicy { base: Duration::from_secs(1), rate: 1 << 40 }, std::future::pending()));

    // a run with a 20 MiB metrics stream: valid rows appended straight to the file, then one logged row
    let cli = |m: &str, p: &str, b: &str| format!("{m} {p} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{b}", b.len());
    async fn roundtrip(addr: std::net::SocketAddr, req: String) -> String {
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        c.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).to_string()
    }
    assert!(roundtrip(addr, cli("POST", "/api/v1/runs/r/log", r#"{"step":0,"loss":1}"#)).await.starts_with("HTTP/1.1 200"));
    let row = b"{\"step\":1000000,\"t\":0.5,\"loss\":0.123456}\n";
    let block = row.repeat(4096);
    let mut f = std::fs::OpenOptions::new().append(true).open(root.join("runs/r/metrics.jsonl")).unwrap();
    for _ in 0..(20 << 20) / block.len() {
        f.write_all(&block).unwrap();
    }
    drop(f);
    assert!(roundtrip(addr, cli("POST", "/api/v1/runs/r/log", r#"{"step":1,"loss":1}"#)).await.starts_with("HTTP/1.1 200"));
    let files = root.join("runs/r/files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("big.bin"), vec![1u8; 24 << 20]).unwrap();

    // headers: the page is a stream of unknown size that declares its length
    let raw = "/api/v1/runs/r/raw/metrics";
    let mut ok = tokio::net::TcpStream::connect(addr).await.unwrap();
    ok.write_all(format!("GET {raw} HTTP/1.1\r\nhost: x\r\nrange: bytes=0-8388607\r\nconnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut all = Vec::new();
    ok.read_to_end(&mut all).await.unwrap();
    let head = String::from_utf8_lossy(&all[..400.min(all.len())]).to_lowercase();
    assert!(head.starts_with("http/1.1 206") && head.contains("content-length: 8388608"), "{head}");

    // a reader that stalls on the raw page, on a ranged page, and on a file download is cut off
    let slow = [
        stalled(addr, raw, "range: bytes=0-8388607\r\n").await,
        stalled(addr, raw, "range: bytes=1000-5000000\r\n").await,
        stalled(addr, "/api/v1/runs/r/files/big.bin", "").await,
    ];
    let mut ends = Vec::new();
    for c in slow {
        ends.push(tokio::spawn(closed_within(c, 3)));
    }
    for e in ends {
        let t = e.await.unwrap();
        assert!(t.is_some_and(|t| t < Duration::from_secs(9)), "a stalled reader was not closed at the deadline: {t:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
