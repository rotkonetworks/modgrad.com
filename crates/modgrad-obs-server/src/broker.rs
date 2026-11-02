//! The wire between the app and the identity broker (docs/design/obs-external-identity.md §5),
//! the client the app uses, and the server loop the broker binary runs. The providers themselves
//! (the only code that makes outbound calls) are [`crate::idp`].
//!
//! One JSON line each way over a unix socket, one request per connection:
//!
//! * `{"op":"providers"}` -> `{"ok":true,"providers":["hf","github"]}` (those with a client secret)
//! * `{"op":"begin","provider":"hf","redirect_uri":"…"}` -> `{"ok":true,"url","state","verifier","nonce"}`
//! * `{"op":"finish","provider":"hf","redirect_uri","code","verifier","nonce","iss"?}` ->
//!   `{"ok":true,"identity":{issuer,subject,display}}`
//!
//! A failure is `{"ok":false,"error":"…"}`; the text goes to the app's log, never to the browser.
//! Both ends check the peer's UID (`SO_PEERCRED`): the broker serves only the app's UID, and the
//! app talks only to a socket whose owner is the broker's UID. Every line is bounded and every
//! call has a deadline.

use crate::auth::{Issuer, VerifiedIdentity};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

/// The largest request or reply line.
pub const MAX_LINE: usize = 16 << 10;
/// How long one call may take once its line is read, waiting for a worker included (the broker's
/// provider calls have their own, shorter; the app gives up 2 s after this). Review r21, R21-03:
/// the wait had no deadline, and a call was made for a client that had long given up.
pub const CALL_DEADLINE: Duration = Duration::from_secs(25);
/// How long a connection may take to send its request line. Only then does it take one of the
/// [`WORKERS`] (review r20, R20-03: 20 idle connections held all 16 and sign-in stopped).
pub const READ_DEADLINE: Duration = Duration::from_secs(2);
/// Requests served at once.
pub const WORKERS: usize = 16;
/// Connections still sending their request line, at most; past it a new one is closed unread.
pub const READERS: usize = 256;
/// Requests read and waiting for a worker, at most; past it one is answered `busy` at once (R21-03).
pub const WAITERS: usize = 64;
/// After `accept` fails (no descriptors left, EMFILE), wait this long before the next: the error
/// repeats until a connection closes, and retrying at once spins a core (R21-03).
pub const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Request {
    Providers,
    Begin { provider: Issuer, redirect_uri: String },
    Finish { provider: Issuer, redirect_uri: String, code: String, verifier: String, nonce: String, #[serde(default)] iss: Option<String> },
}

/// What `begin` hands the app to keep for the callback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Begun {
    pub url: String,
    pub state: String,
    pub verifier: String,
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<Issuer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begun: Option<Begun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<VerifiedIdentity>,
}

impl Reply {
    fn empty() -> Reply {
        Reply { ok: true, error: None, providers: None, begun: None, identity: None }
    }
    pub fn err(e: impl Into<String>) -> Reply {
        Reply { ok: false, error: Some(e.into()), ..Reply::empty() }
    }
}

/// What the broker serves; [`crate::idp::Idp`] is the real one.
pub trait Providers: Send + Sync + 'static {
    fn configured(&self) -> Vec<Issuer>;
    fn begin(&self, provider: Issuer, redirect_uri: &str) -> Result<Begun, String>;
    fn finish(&self, provider: Issuer, redirect_uri: &str, code: &str, verifier: &str, nonce: &str, iss: Option<&str>) -> Result<VerifiedIdentity, String>;
}

/// Which peer UIDs the broker serves: inclusive ranges (`61184-65519,1000`).
#[derive(Debug, Clone, PartialEq)]
pub struct UidSet(pub Vec<(u32, u32)>);

impl UidSet {
    pub fn parse(s: &str) -> Result<UidSet, String> {
        let mut v = Vec::new();
        for p in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (a, b) = p.split_once('-').unwrap_or((p, p));
            let (a, b): (u32, u32) = (a.parse().map_err(|_| format!("{p:?} is not a uid or a uid range"))?, b.parse().map_err(|_| format!("{p:?} is not a uid or a uid range"))?);
            if a > b {
                return Err(format!("{p:?}: the range is backwards"));
            }
            v.push((a, b));
        }
        if v.is_empty() {
            return Err("no uid given".into());
        }
        Ok(UidSet(v))
    }
    pub fn contains(&self, uid: u32) -> bool {
        self.0.iter().any(|(a, b)| (*a..=*b).contains(&uid))
    }
    /// Just the calling process's own UID (tests, single-user setups).
    pub fn current() -> UidSet {
        let u = unsafe { libc::geteuid() };
        UidSet(vec![(u, u)])
    }
}

/// Bind the broker socket at `path` (mode 0666: the peer-UID check, not the file mode, decides).
pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    let _ = std::fs::remove_file(path);
    let l = UnixListener::bind(path)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok(l)
}

/// Serve until the task is dropped. A connection from a UID outside `allow` is closed unread.
pub async fn serve(listener: UnixListener, allow: UidSet, idp: Arc<dyn Providers>) {
    serve_with(listener, allow, idp, CALL_DEADLINE).await
}

/// [`serve`] with another call deadline (tests).
pub async fn serve_with(listener: UnixListener, allow: UidSet, idp: Arc<dyn Providers>, deadline: Duration) {
    // bounded concurrency: a connection storm from the app's UID costs a queue, not threads. A
    // connection reads its request line first (at most READ_DEADLINE, among READERS), then waits for
    // one of the WORKERS (among at most WAITERS, all within `deadline`): one that never sends a line
    // never holds a worker, and the accept loop never waits
    let slots = Arc::new(tokio::sync::Semaphore::new(WORKERS));
    let readers = Arc::new(tokio::sync::Semaphore::new(READERS));
    let waiters = Arc::new(tokio::sync::Semaphore::new(WAITERS));
    let mut accept_failing = false;
    loop {
        let (s, _) = match listener.accept().await {
            Ok(c) => {
                accept_failing = false;
                c
            }
            Err(e) => {
                if !accept_failing {
                    tracing::warn!("idp broker: accept: {e}");
                }
                accept_failing = true;
                tokio::time::sleep(ACCEPT_BACKOFF).await;
                continue;
            }
        };
        match s.peer_cred() {
            Ok(c) if allow.contains(c.uid()) => {}
            Ok(c) => {
                tracing::warn!("idp broker: refused a peer with uid {}", c.uid());
                continue;
            }
            Err(e) => {
                tracing::warn!("idp broker: no peer credentials: {e}");
                continue;
            }
        }
        let Ok(reading) = readers.clone().try_acquire_owned() else {
            tracing::warn!("idp broker: {READERS} connections are still sending; refused one");
            continue;
        };
        let (idp, slots, waiters) = (idp.clone(), slots.clone(), waiters.clone());
        tokio::spawn(async move {
            let mut s = s;
            let line = match tokio::time::timeout(READ_DEADLINE, read_line(&mut s)).await {
                Ok(l) => l,
                Err(_) => return, // sent nothing in time: closed, no reply
            };
            drop(reading);
            let Ok(waiting) = waiters.try_acquire_owned() else {
                reply(&mut s, &Reply::err("busy")).await;
                return;
            };
            // one deadline over the wait for a worker and the call
            let r = tokio::time::timeout(deadline, async move {
                let Ok(_p) = slots.acquire_owned().await else { return };
                drop(waiting);
                // a client that hung up while it waited gets no provider call made for it. Cheap:
                // it sent its one line, so the read side is empty until it closes (0 = EOF; the
                // app never half-closes, it waits for the reply with its write side open)
                let mut b = [0u8; 1];
                if matches!(s.try_read(&mut b), Ok(0)) {
                    return;
                }
                handle(s, line, idp).await
            })
            .await;
            if r.is_err() {
                tracing::warn!("idp broker: a call timed out");
            }
        });
    }
}

async fn read_line(s: &mut UnixStream) -> Result<String, String> {
    let mut line = Vec::new();
    let mut r = BufReader::new(s).take(MAX_LINE as u64 + 1);
    r.read_until(b'\n', &mut line).await.map_err(|e| e.to_string())?;
    if line.len() > MAX_LINE {
        return Err("line too long".into());
    }
    String::from_utf8(line).map_err(|_| "not utf-8".into())
}

async fn handle(mut s: UnixStream, line: Result<String, String>, idp: Arc<dyn Providers>) {
    let reply = match line.and_then(|l| serde_json::from_str::<Request>(&l).map_err(|e| format!("bad request: {e}"))) {
        Err(e) => Reply::err(e),
        Ok(Request::Providers) => Reply { providers: Some(idp.configured()), ..Reply::empty() },
        Ok(req) => {
            // provider calls block (ureq); keep them off the reactor
            tokio::task::spawn_blocking(move || match req {
                Request::Begin { provider, redirect_uri } => match idp.begin(provider, &redirect_uri) {
                    Ok(b) => Reply { begun: Some(b), ..Reply::empty() },
                    Err(e) => Reply::err(e),
                },
                Request::Finish { provider, redirect_uri, code, verifier, nonce, iss } => match idp.finish(provider, &redirect_uri, &code, &verifier, &nonce, iss.as_deref()) {
                    Ok(i) => Reply { identity: Some(i), ..Reply::empty() },
                    Err(e) => Reply::err(e),
                },
                Request::Providers => unreachable!(),
            })
            .await
            .unwrap_or_else(|_| Reply::err("broker task failed"))
        }
    };
    self::reply(&mut s, &reply).await;
}

async fn reply(s: &mut UnixStream, r: &Reply) {
    let mut line = serde_json::to_vec(r).unwrap_or_default();
    line.push(b'\n');
    let _ = s.write_all(&line).await;
}

/// The app's end. `expect_uid` is the broker's UID: a socket answering from any other UID is
/// not trusted (a squatter on the path).
#[derive(Debug, Clone)]
pub struct Client {
    path: PathBuf,
    expect_uid: u32,
}

impl Client {
    pub fn new(path: impl Into<PathBuf>, expect_uid: u32) -> Client {
        Client { path: path.into(), expect_uid }
    }
    /// Expect the broker to run as this process's own UID (tests).
    pub fn same_user(path: impl Into<PathBuf>) -> Client {
        Client::new(path, unsafe { libc::geteuid() })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    async fn call(&self, req: &Request) -> Result<Reply, String> {
        tokio::time::timeout(CALL_DEADLINE + Duration::from_secs(2), async {
            let mut s = UnixStream::connect(&self.path).await.map_err(|e| format!("broker unreachable: {e}"))?;
            let peer = s.peer_cred().map_err(|e| format!("no peer credentials: {e}"))?;
            if peer.uid() != self.expect_uid {
                return Err(format!("the socket is served by uid {}, not the broker's {}", peer.uid(), self.expect_uid));
            }
            let mut line = serde_json::to_vec(req).map_err(|e| e.to_string())?;
            line.push(b'\n');
            s.write_all(&line).await.map_err(|e| e.to_string())?;
            let l = read_line(&mut s).await?;
            let r: Reply = serde_json::from_str(&l).map_err(|e| format!("bad broker reply: {e}"))?;
            if r.ok { Ok(r) } else { Err(r.error.unwrap_or_else(|| "refused".into())) }
        })
        .await
        .map_err(|_| "broker timed out".to_string())?
    }

    pub async fn providers(&self) -> Result<Vec<Issuer>, String> {
        self.call(&Request::Providers).await?.providers.ok_or_else(|| "no provider list".into())
    }
    pub async fn begin(&self, provider: Issuer, redirect_uri: &str) -> Result<Begun, String> {
        self.call(&Request::Begin { provider, redirect_uri: redirect_uri.into() }).await?.begun.ok_or_else(|| "no flow".into())
    }
    pub async fn finish(&self, provider: Issuer, redirect_uri: &str, code: &str, verifier: &str, nonce: &str, iss: Option<&str>) -> Result<VerifiedIdentity, String> {
        let r = Request::Finish { provider, redirect_uri: redirect_uri.into(), code: code.into(), verifier: verifier.into(), nonce: nonce.into(), iss: iss.map(String::from) };
        self.call(&r).await?.identity.ok_or_else(|| "no identity".into())
    }
}
