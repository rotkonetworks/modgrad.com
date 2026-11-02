//! The TCP accept loop and the send deadline (review r15).
//!
//! A bounded response (a body of known size: JSON, frames, files) must not stay in memory for as
//! long as a client likes to not read it. `axum::serve` hands hyper the socket, and hyper only
//! polls a body when the socket has room, so a body-level timer never runs on a stalled client.
//! So the deadline sits where the stall shows: the socket. [`serve`] wraps each connection's
//! stream in a [`Guarded`] one whose pending writes fail with `TimedOut` once the deadline of
//! the response being sent has passed; hyper then drops the connection and the body, and the
//! body's in-flight charge ([`crate::read::seal`]) goes back. [`deadline_layer`] sets the deadline
//! for each response (and wraps its body in [`Deadlined`], the same rule for transports whose
//! body is polled, i.e. HTTP/3 and `axum::serve` in tests). Event streams (`text/event-stream`)
//! and bodies of unknown size with no `Content-Length` are long-lived by design and get none; they hold no
//! read permit. A streamed body that declares its length (a raw page, a downloaded file) is bounded like a
//! buffered one: the deadline is armed from the header (R15-04).

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// What a client gets to take a bounded response: `base` plus the body at `rate` bytes a second.
#[derive(Debug, Clone, Copy)]
pub struct SendPolicy {
    pub base: Duration,
    pub rate: u64,
}

impl SendPolicy {
    /// 30 s, and 1 MiB/s on top: an 8 MiB page gets 38 s, the largest history (64 MiB) 94 s.
    pub const DEFAULT: SendPolicy = SendPolicy { base: Duration::from_secs(30), rate: 1 << 20 };

    /// The time allowed to send `len` bytes.
    pub fn allow(&self, len: u64) -> Duration {
        self.base + Duration::from_secs(len / self.rate.max(1))
    }
}

impl Default for SendPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn epoch() -> Instant {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *T0.get_or_init(Instant::now)
}

/// The deadline of the response a connection is sending: milliseconds since [`epoch`] plus one,
/// 0 for none. Shared by the connection's stream and its requests (as an extension).
#[derive(Debug, Default)]
pub struct SendClock(AtomicU64);

impl SendClock {
    pub fn arm(&self, within: Duration) {
        let at = (Instant::now() + within).saturating_duration_since(epoch()).as_millis() as u64;
        self.0.store(at + 1, Ordering::Relaxed);
    }
    pub fn disarm(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
    fn deadline(&self) -> Option<Instant> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            n => Some(epoch() + Duration::from_millis(n - 1)),
        }
    }
}

/// A stream whose writes fail with `TimedOut` while pending past the connection's deadline.
pub struct Guarded<T> {
    io: T,
    clock: Arc<SendClock>,
    timer: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<T> Guarded<T> {
    pub fn new(io: T, clock: Arc<SendClock>) -> Self {
        Guarded { io, clock, timer: None }
    }
    /// A write came back pending: fail it if the deadline is over, else make sure the task wakes
    /// at the deadline.
    fn stalled<R>(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Result<R>> {
        let Some(at) = self.clock.deadline() else {
            self.timer = None;
            return Poll::Pending;
        };
        let at = tokio::time::Instant::from_std(at);
        match &mut self.timer {
            Some(t) if t.deadline() == at => {}
            t => *t = Some(Box::pin(tokio::time::sleep_until(at))),
        }
        match self.timer.as_mut().expect("timer set above").as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "response send deadline (review r15)"))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Guarded<T> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Guarded<T> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match Pin::new(&mut self.io).poll_write(cx, buf) {
            Poll::Pending => self.stalled(cx),
            r => r,
        }
    }
    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[std::io::IoSlice<'_>]) -> Poll<std::io::Result<usize>> {
        match Pin::new(&mut self.io).poll_write_vectored(cx, bufs) {
            Poll::Pending => self.stalled(cx),
            r => r,
        }
    }
    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match Pin::new(&mut self.io).poll_flush(cx) {
            Poll::Pending => self.stalled(cx),
            r => r,
        }
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match Pin::new(&mut self.io).poll_shutdown(cx) {
            Poll::Pending => self.stalled(cx),
            r => r,
        }
    }
}

/// A body that errors once its deadline has passed. Dropping it drops the inner body, and with
/// it whatever the inner body holds (the in-flight charge).
pub struct Deadlined {
    inner: Body,
    at: Instant,
    timer: Pin<Box<tokio::time::Sleep>>,
}

impl Deadlined {
    pub fn new(inner: Body, within: Duration) -> Self {
        let at = Instant::now() + within;
        Deadlined { inner, at, timer: Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(at))) }
    }
}

impl axum::body::HttpBody for Deadlined {
    type Data = axum::body::Bytes;
    type Error = axum::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let late = || Poll::Ready(Some(Err(axum::Error::new(std::io::Error::new(std::io::ErrorKind::TimedOut, "response send deadline (review r15)")))));
        if Instant::now() >= self.at || self.timer.as_mut().poll(cx).is_ready() {
            return late();
        }
        Pin::new(&mut self.inner).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// Give a bounded response its send deadline and exempt the rest. Add as the outermost layer.
pub async fn deadline_layer(axum::extract::State(policy): axum::extract::State<SendPolicy>, req: Request, next: axum::middleware::Next) -> Response {
    let clock = req.extensions().get::<Arc<SendClock>>().cloned();
    let resp = next.run(req).await;
    let sse = resp.headers().get(axum::http::header::CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    // a body of unknown size that declares its length (a streamed file or page) is bounded too (review r15)
    let len = http_body::Body::size_hint(resp.body()).exact().or_else(|| crate::upload::content_length(resp.headers()).ok().flatten());
    match (sse, len) {
        (false, Some(n)) => {
            let within = policy.allow(n);
            if let Some(c) = clock {
                c.arm(within);
            }
            let (parts, body) = resp.into_parts();
            Response::from_parts(parts, Body::new(Deadlined::new(body, within)))
        }
        _ => {
            if let Some(c) = clock {
                c.disarm();
            }
            resp
        }
    }
}

/// Serve `app` on `lis` until `shutdown` resolves, with the send deadline of `policy`, then give
/// open connections a few seconds to finish. The peer address is a `ConnectInfo<SocketAddr>`
/// extension, as `axum::serve(.. into_make_service_with_connect_info)` gives it.
pub async fn serve(lis: tokio::net::TcpListener, app: axum::Router, policy: SendPolicy, shutdown: impl Future<Output = ()>) {
    use hyper_util::rt::TokioIo;
    let app = app.layer(axum::middleware::from_fn_with_state(policy, deadline_layer));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut conns = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        let (sock, peer) = tokio::select! {
            r = lis.accept() => match r {
                Ok(c) => c,
                Err(_) => {
                    // out of descriptors and the like: back off instead of spinning
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let clock = Arc::new(SendClock::default());
        let svc = app.clone().layer(axum::Extension(clock.clone())).layer(axum::Extension(axum::extract::ConnectInfo(peer)));
        let io = TokioIo::new(Guarded::new(sock, clock));
        let mut stop = stop_rx.clone();
        conns.spawn(async move {
            let svc = hyper_util::service::TowerToHyperService::new(svc);
            let conn = hyper::server::conn::http1::Builder::new().serve_connection(io, svc);
            tokio::pin!(conn);
            tokio::select! {
                _ = conn.as_mut() => {}
                _ = stop.changed() => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.as_mut().await;
                }
            }
        });
        while conns.try_join_next().is_some() {}
    }
    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), async { while conns.join_next().await.is_some() {} }).await;
}
