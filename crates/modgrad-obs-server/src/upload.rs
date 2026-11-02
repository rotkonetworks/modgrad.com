//! The gate in front of large request bodies (review r15, R15-03).
//!
//! The server is one process for every tenant. A body that is read whole before anything checks it
//! (`Bytes`, `Json`) costs its length in memory for as long as the client takes to send it, and
//! the file store alone accepts 64 MiB: 12 parallel uploads from one free token were an OOM.
//! Two rules keep that bounded:
//!
//! 1. **Authorise and check from the headers, then stream.** The run-file upload
//!    ([`crate::files::put_file`]) reads the body in chunks straight to a temp file, so a body of
//!    any size holds [`crate::raw::CHUNK`] of memory.
//! 2. **At most a few large bodies at a time.** [`gate_layer`] sits in front of every route: a
//!    request that may carry more than [`LARGE`] bytes (a longer `Content-Length`, or a chunked
//!    body, whose length is not known) needs a [`Slot`] before its body is read: at most
//!    [`PER_CLIENT`] per client and [`GLOBAL`] in the process. A request that cannot get one
//!    within [`WAIT`] is told 503 (429 when it is the client's own share) and its body is never
//!    read. The slot is held until the handler has answered, i.e. while the body is read, parsed and
//!    stored.
//!
//! A body that trickles holds a slot, so the read has a deadline: [`BASE`] plus the length at
//! [`RATE`]; a body that is still coming then fails. Small bodies (the usual log call) take no slot
//! and cost at most the 2 MiB `Bytes` default.

use crate::http::{ApiError, AppState};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Bodies up to this size take no slot (they fit the `Bytes` default of 2 MiB twice over).
pub const LARGE: u64 = 1 << 20;
/// Large bodies in flight per client address.
pub const PER_CLIENT: usize = 2;
/// Large bodies in flight in the process.
pub const GLOBAL: usize = 4;
/// How long a request waits for a process-wide slot before 503.
pub const WAIT: Duration = Duration::from_secs(2);
/// A large body's read deadline: this, plus its length at [`RATE`] bytes a second (an unknown
/// length counts as the largest file).
pub const BASE: Duration = Duration::from_secs(30);
pub const RATE: u64 = 256 << 10;

static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(GLOBAL);

fn clients() -> &'static Mutex<HashMap<String, usize>> {
    static M: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Large bodies in flight now (for tests and the like).
pub fn in_flight() -> usize {
    GLOBAL - SLOTS.available_permits()
}

/// Why a slot was not given.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// This client holds [`PER_CLIENT`] already.
    Client,
    /// The process holds [`GLOBAL`] and none went free within the wait.
    Busy,
}

/// The right to have one large body read. Dropping it gives the slot back.
#[derive(Debug)]
pub struct Slot {
    client: String,
    _permit: tokio::sync::SemaphorePermit<'static>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut m = clients().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.client) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.client);
            }
        }
    }
}

/// A slot for `client`, waiting up to `wait` for the process-wide one.
pub async fn acquire(client: &str, wait: Duration) -> Result<Slot, Refused> {
    {
        let mut m = clients().lock().unwrap_or_else(|e| e.into_inner());
        let n = m.entry(client.to_string()).or_default();
        if *n >= PER_CLIENT {
            return Err(Refused::Client);
        }
        *n += 1;
    }
    // from here the count is the slot's: give it back on every path out
    let undo = || {
        let mut m = clients().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(client) {
            *n -= 1;
            if *n == 0 {
                m.remove(client);
            }
        }
    };
    match tokio::time::timeout(wait, SLOTS.acquire()).await {
        Ok(Ok(permit)) => Ok(Slot { client: client.to_string(), _permit: permit }),
        _ => {
            undo();
            Err(Refused::Busy)
        }
    }
}

/// `Content-Length`: `Ok(None)` when the header is absent, `Err` when it is not a number (or
/// repeated with different values).
pub fn content_length(h: &HeaderMap) -> Result<Option<u64>, ()> {
    let mut it = h.get_all(header::CONTENT_LENGTH).iter();
    let Some(first) = it.next() else { return Ok(None) };
    let n: u64 = first.to_str().ok().and_then(|s| s.trim().parse().ok()).ok_or(())?;
    if it.any(|v| v != first) {
        return Err(());
    }
    Ok(Some(n))
}

/// May this request carry a body above [`LARGE`]? Its `Content-Length` says so, or it is chunked.
fn maybe_large(req: &Request) -> (bool, u64) {
    let h = req.headers();
    match content_length(h) {
        Ok(Some(n)) => (n > LARGE, n),
        Ok(None) => (h.contains_key(header::TRANSFER_ENCODING), crate::files::MAX_FILE as u64),
        // unreadable: hyper rejects such a request before it reaches here; be strict anyway
        Err(()) => (true, crate::files::MAX_FILE as u64),
    }
}

/// The layer: take a [`Slot`] for a request that may carry a large body and bound the time its
/// body takes. Add inside the rate limiter.
pub async fn gate_layer(axum::extract::State(_st): axum::extract::State<AppState>, req: Request, next: axum::middleware::Next) -> Response {
    let (large, len) = maybe_large(&req);
    if !large {
        return next.run(req).await;
    }
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let client = crate::portal::client_ip(peer, req.headers());
    let _slot = match acquire(&client, WAIT).await {
        Ok(s) => s,
        Err(why) => return refusal(why),
    };
    let within = BASE + Duration::from_secs(len / RATE);
    let (parts, body) = req.into_parts();
    let req = Request::from_parts(parts, Body::new(crate::serve::Deadlined::new(body, within)));
    next.run(req).await
}

fn refusal(why: Refused) -> Response {
    let (status, error) = match why {
        Refused::Client => (StatusCode::TOO_MANY_REQUESTS, format!("at most {PER_CLIENT} large uploads (over {} MiB) at a time per client; wait for one to finish", LARGE >> 20)),
        Refused::Busy => (StatusCode::SERVICE_UNAVAILABLE, "the server is taking as many large uploads as it can; retry after a short backoff".to_string()),
    };
    let mut r = ApiError::Teach { status, error, example: crate::files::EX_FILES }.into_response();
    r.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from_static("2"));
    // the body was not read: do not keep the connection to drain it
    r.headers_mut().insert(header::CONNECTION, header::HeaderValue::from_static("close"));
    r
}

