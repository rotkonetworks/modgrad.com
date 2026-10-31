//! Review r15: an unread response cannot pin the read budget or the memory behind it.
//! One test fn: the budgets are process-wide statics, so steps must not interleave.

use axum::{Router, body::Body, routing::get};
use modgrad_obs_server::read::{IN_FLIGHT_BYTES, in_flight_free, seal_within};
use modgrad_obs_server::serve::{SendPolicy, serve};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const BIG: usize = 24 << 20;

async fn big() -> axum::response::Response {
    let bytes = tokio::task::spawn_blocking(|| seal_within(vec![7u8; BIG], Duration::from_secs(2)).unwrap()).await.unwrap();
    ([("content-type", "application/octet-stream")], bytes).into_response()
}

async fn events() -> axum::response::Response {
    let s = futures_util::stream::pending::<Result<axum::body::Bytes, std::convert::Infallible>>();
    ([("content-type", "text/event-stream")], Body::from_stream(s)).into_response()
}

use axum::response::IntoResponse;

async fn until(what: &str, secs: u64, mut ok: impl FnMut() -> bool) -> Duration {
    let t0 = Instant::now();
    while !ok() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "{what}: not within {secs}s");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    t0.elapsed()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unread_responses_are_dropped_at_the_deadline_and_the_budget_goes_back() {
    // the in-flight budget: what does not fit waits, then 503s; a drop returns it
    assert_eq!(in_flight_free(), IN_FLIGHT_BYTES);
    let a = seal_within(vec![0; 60 << 20], Duration::from_secs(1)).unwrap();
    assert!(seal_within(vec![0; 60 << 20], Duration::from_millis(200)).is_err(), "60 + 60 MiB must not fit in the large share");
    assert!(seal_within(vec![0; 30 << 20], Duration::from_millis(200)).is_err());
    // small answers have their own share: a pile of large ones does not starve them
    let small = seal_within(vec![0; 512 << 10], Duration::from_millis(200)).unwrap();
    // a reservation is cut to the body, and goes back with it
    let r = modgrad_obs_server::read::reserve(12 << 20, Duration::from_secs(1)).unwrap();
    let cut = r.seal(vec![0; 2 << 20]).unwrap();
    assert_eq!(in_flight_free(), IN_FLIGHT_BYTES - (60 << 20) - (512 << 10) - (2 << 20));
    drop((cut, small));
    drop(a);
    assert_eq!(in_flight_free(), IN_FLIGHT_BYTES);

    // a server with a 1 s send deadline and no extra time for size
    let lis = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = lis.local_addr().unwrap();
    let app = Router::new().route("/big", get(big)).route("/events", get(events));
    tokio::spawn(serve(lis, app, SendPolicy { base: Duration::from_secs(1), rate: 1 << 40 }, std::future::pending()));

    // stalled readers: read the headers, then nothing
    let mut stalled = Vec::new();
    for _ in 0..3 {
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(b"GET /big HTTP/1.1\r\nhost: x\r\n\r\n").await.unwrap();
        let mut head = [0u8; 64];
        c.read_exact(&mut head).await.unwrap();
        stalled.push(c);
    }
    until("bodies charged", 5, || in_flight_free() < IN_FLIGHT_BYTES).await;
    let took = until("deadline releases the in-flight bytes", 10, || in_flight_free() == IN_FLIGHT_BYTES).await;
    assert!(took < Duration::from_secs(6), "released after {took:?}");
    // the server closed them: a read now ends (EOF or reset) rather than waiting
    for mut c in stalled {
        let mut sink = vec![0u8; 1 << 20];
        let end = tokio::time::timeout(Duration::from_secs(10), async { loop { match c.read(&mut sink).await { Ok(0) | Err(_) => break, Ok(_) => {} } } }).await;
        assert!(end.is_ok(), "a stalled connection was not closed");
    }

    // a reader that keeps up gets the whole body, and the charge goes back at the end
    let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
    c.write_all(b"GET /big HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n").await.unwrap();
    let mut all = Vec::new();
    c.read_to_end(&mut all).await.unwrap();
    assert!(all.len() > BIG);
    until("completed body releases", 5, || in_flight_free() == IN_FLIGHT_BYTES).await;

    // an event stream is exempt: idle past the deadline, it is still open
    let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
    c.write_all(b"GET /events HTTP/1.1\r\nhost: x\r\n\r\n").await.unwrap();
    let mut got = Vec::new();
    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut b = [0u8; 256];
        let n = c.read(&mut b).await.unwrap();
        assert!(n > 0, "closed before the headers");
        got.extend_from_slice(&b[..n]);
    }
    let mut b = [0u8; 1];
    assert!(tokio::time::timeout(Duration::from_secs(3), c.read(&mut b)).await.is_err(), "the stream was closed");
}
