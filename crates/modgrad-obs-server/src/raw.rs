//! Committed bytes, not parsed rows (design `docs/design/obs-client-side.md`
//! §3.1 and §3.2): the two routes the browser reader is built on.
//!
//! * `GET /api/v1/runs/<run>/manifest`: small facts the server wrote itself
//!   (`config.json`, `summary.json`, `.keys.json`, the committed offsets, the
//!   finished flag, the project's epoch). **No JSONL is read** (invariant 1);
//!   the only bytes of a data file that are looked at are the last few of
//!   `samples.jsonl`, to find its last newline (see below).
//! * `GET /api/v1/runs/<run>/raw/<stream>`, `stream` in
//!   `metrics | arrays | events | samples`: the stream's bytes, one `Range`
//!   at a time.
//!
//! Invariants of the raw route:
//!
//! * **Committed only** (invariant 2). The served range is clipped to the
//!   committed length of the stream as of the request's snapshot, so the
//!   reader never sees a torn line. `metrics`, `arrays` and `events` use
//!   [`modgrad_obs::Run::committed`] as published in the snapshot.
//!   `samples.jsonl` is *not* tracked in the snapshot (it lives outside
//!   [`modgrad_obs::JSONL_FILES`]), so its committed length is **the file
//!   length at request time, backed off to the last newline**: a crash can
//!   leave a torn final sample that is only repaired by the next sample write.
//! * **Same access rule** (invariant 3). `AppState::guard`, like every run
//!   read, or a signed URL bound to (run, stream) and the project's epoch
//!   ([`crate::files::signed_raw_url`]). The guard runs before the run is
//!   looked up, so a missing run answers like one the caller may not read.
//! * **O(1) memory**: the file is streamed in [`CHUNK`]-sized reads (one
//!   `spawn_blocking` `pread` per chunk); no response holds more than a chunk,
//!   whatever the run's size. One response carries at most
//!   [`MAX_RESPONSE`] bytes; the client pages.
//! * `ETag: "<epoch>-<stream>-<committed>"` names the stream's bytes
//!   `[0, committed)`. Streams are append-only, so equal committed means
//!   equal bytes; the epoch changes on visibility change, claim, token
//!   revocation and deletion, so cached responses die with them.
//!
//! Range handling (single `bytes=` range; anything else is a 400 that
//! teaches, stricter than RFC 9110 which would ignore it):
//! `a-b`, `a-`, `-n`. The range is clipped to `committed`, then to
//! [`MAX_RESPONSE`] bytes from its start (the response says what it holds in
//! `Content-Range`; continue at `end + 1`). A first byte at or past
//! `committed` is a 416 with `Content-Range: bytes */<committed>` and
//! `X-Obs-Committed`. Without `Range`, a stream of at most [`MAX_RESPONSE`]
//! bytes is a 200; a larger one is refused with 413 (never a truncated 200).

use crate::files::{Purpose, epoch, verify_sig};
use crate::http::{ApiError, AppState};
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// Most bytes one raw response carries.
pub const MAX_RESPONSE: u64 = 8 << 20;
/// Bytes read from the file per step of a streamed response.
pub const CHUNK: usize = 128 << 10;
/// The streams `raw/<stream>` serves, in manifest order.
pub const STREAMS: [&str; 4] = ["metrics", "arrays", "events", "samples"];
/// Most bytes of `config.json` / `summary.json` / `.keys.json` a manifest
/// reads (config and summary merges are capped at 64 KiB at ingest, review
/// r10; a file past this is left out of the manifest and said so).
pub const MAX_META_FILE: u64 = 256 << 10;
pub const MAX_KEYS_FILE: u64 = 4 << 20;

const EX_RAW: &str = r#"curl "$OBS/api/v1/runs/my-project/my-run/raw/metrics" -H "Range: bytes=0-1048575" -H "Authorization: Bearer $MODGRAD_TOKEN""#;

fn teach(status: StatusCode, error: impl Into<String>) -> ApiError {
    ApiError::Teach { status, error: error.into(), example: EX_RAW }
}

/// `<run>/raw/<stream>` (or `<run>/raw/<stream>/url`) of a path under
/// `/api/v1/runs/`: `(run, stream, is_url)`. Purely syntactic; the stream
/// name is validated by the handler.
pub fn split_raw(path: &str) -> Option<(&str, &str, bool)> {
    let p = path.trim_matches('/');
    let (head, last) = p.rsplit_once('/')?;
    let (head, stream, url) = if last == "url" {
        let (h2, s) = head.rsplit_once('/')?;
        (h2, s, true)
    } else {
        (head, last, false)
    };
    let (run, kw) = head.rsplit_once('/')?;
    (kw == "raw" && !run.is_empty()).then_some((run, stream, url))
}

// ----------------------------------------------------------------- committed

/// The committed byte length of `stream` of the run at `dir`, as of `commit`.
/// `samples`: the file length now, backed off to the last newline (module
/// docs). Reads at most the final blocks of the file, scanning for `\n`.
fn committed_of(commit: &crate::state::RunCommit, stream: &str) -> std::io::Result<u64> {
    match stream {
        "metrics" => Ok(commit.committed[0]),
        "arrays" => Ok(commit.committed[1]),
        "events" => Ok(commit.committed[2]),
        _ => last_newline_end(&commit.dir.join(modgrad_obs::SAMPLES_FILE)),
    }
}

/// Offset just past the last `\n` of `path` (0 when none or no file).
pub fn last_newline_end(path: &Path) -> std::io::Result<u64> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut end = f.metadata()?.len();
    let mut buf = [0u8; 8192];
    while end > 0 {
        let start = end.saturating_sub(buf.len() as u64);
        let n = (end - start) as usize;
        f.read_exact_at(&mut buf[..n], start)?;
        if let Some(i) = buf[..n].iter().rposition(|&b| b == b'\n') {
            return Ok(start + i as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

// --------------------------------------------------------------------- range

/// A parsed `Range: bytes=…` header.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ByteRange {
    /// `a-b` / `a-`: first byte, optional last byte (inclusive).
    From(u64, Option<u64>),
    /// `-n`: the last n bytes.
    Suffix(u64),
}

/// What a range resolves to against a committed length.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Resolved {
    /// Serve bytes `start..=end`.
    Part { start: u64, end: u64 },
    /// 416.
    Unsatisfiable,
}

fn num(s: &str) -> Option<u64> {
    // an all-digit value too big for u64 is a position past any file
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().unwrap_or(u64::MAX))
}

/// Parse a `Range` header value: one `bytes=` range, nothing else.
pub fn parse_range(v: &str) -> Result<ByteRange, String> {
    let spec = v.trim().strip_prefix("bytes=").ok_or("only the bytes unit is served: Range: bytes=<first>-<last>")?;
    if spec.contains(',') {
        return Err("one range per request: a multi-range Range is not served".into());
    }
    let bad = || format!("cannot read {v:?}: use bytes=<first>-<last>, bytes=<first>- or bytes=-<count>");
    let (a, b) = spec.trim().split_once('-').ok_or_else(bad)?;
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        return num(b).map(ByteRange::Suffix).ok_or_else(bad);
    }
    let first = num(a).ok_or_else(bad)?;
    if b.is_empty() {
        return Ok(ByteRange::From(first, None));
    }
    let last = num(b).ok_or_else(bad)?;
    if last < first {
        return Err(bad());
    }
    Ok(ByteRange::From(first, Some(last)))
}

/// Clip `r` to `committed` bytes and to [`MAX_RESPONSE`] from its start.
pub fn resolve(r: ByteRange, committed: u64) -> Resolved {
    resolve_within(r, committed, MAX_RESPONSE)
}

/// Clip `r` to `len` bytes and to `cap` bytes from its start (review r15: the file route's
/// responses are not paged, `cap` = `u64::MAX`).
pub fn resolve_within(r: ByteRange, committed: u64, cap: u64) -> Resolved {
    if committed == 0 {
        return Resolved::Unsatisfiable;
    }
    let (start, end) = match r {
        ByteRange::From(a, _) if a >= committed => return Resolved::Unsatisfiable,
        ByteRange::From(a, b) => (a, b.unwrap_or(u64::MAX).min(committed - 1)),
        ByteRange::Suffix(0) => return Resolved::Unsatisfiable,
        ByteRange::Suffix(n) => (committed.saturating_sub(n), committed - 1),
    };
    Resolved::Part { start, end: end.min(start.saturating_add(cap - 1)) }
}

/// `If-None-Match` against `etag` (weak validators compare equal; `*` matches).
fn none_match(h: &HeaderMap, etag: &str) -> bool {
    h.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').map(str::trim).any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == etag))
}

// ------------------------------------------------------------------- handler

/// The access check shared by the raw routes: a valid signature for exactly
/// (run, stream) at the project's current epoch, or the guard every run read
/// goes through.
fn authorize(st: &AppState, h: &HeaderMap, q: &HashMap<String, String>, run: &str, stream: &str) -> Result<(), ApiError> {
    if q.contains_key("sig") {
        verify_sig(Purpose::Raw, run, stream, q)
    } else {
        st.guard(h, run)
    }
}

fn set(r: &mut Response, k: header::HeaderName, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        r.headers_mut().insert(k, v);
    }
}

/// `Cache-Control`: a public project's bytes revalidate on every use; any
/// other is for the requesting browser only.
fn cache_policy(st: &AppState, h: &HeaderMap, run: &str) -> &'static str {
    match crate::portal::access(st, h, crate::account::project_of(run)) {
        crate::account::Access::Open => "public, max-age=0, must-revalidate",
        _ => "private",
    }
}

/// `len` bytes of `file` from `start`, in [`CHUNK`]-sized pieces: the only
/// buffer a response ever holds. A file that comes up short (replaced under
/// us) aborts the response: a Content-Length lie is worse than a reset.
pub(crate) fn pages(file: Option<File>, start: u64, len: u64) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    async_stream::try_stream! {
        let Some(file) = file else { return };
        let file = std::sync::Arc::new(file);
        let (mut at, stop) = (start, start + len);
        while at < stop {
            let n = (stop - at).min(CHUNK as u64) as usize;
            let (f, from) = (file.clone(), at);
            let buf = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
                let mut b = vec![0u8; n];
                f.read_exact_at(&mut b, from)?;
                Ok(b)
            })
            .await
            .map_err(std::io::Error::other)??;
            at += n as u64;
            yield Bytes::from(buf);
        }
    }
}

/// `GET /api/v1/runs/<run>/raw/<stream>`.
pub async fn get_raw(st: &AppState, run: &str, stream: &str, q: &HashMap<String, String>, h: &HeaderMap) -> Result<Response, ApiError> {
    authorize(st, h, q, run, stream)?;
    let Some(&stream) = STREAMS.iter().find(|s| **s == stream) else {
        return Err(teach(StatusCode::NOT_FOUND, format!("no raw stream {stream:?}: one of {}", STREAMS.join(", "))));
    };
    let commit = st.read.snapshot().runs.get(run).cloned().ok_or(ApiError::NotFound)?;
    let committed = committed_of(&commit, stream).map_err(|e| ApiError::Bad(format!("cannot read {stream}: {e}")))?;
    let etag = format!("\"{}-{stream}-{committed}\"", epoch(crate::account::project_of(run)));
    let cache = cache_policy(st, h, run);
    let finish = |mut r: Response| {
        set(&mut r, header::ETAG, &etag);
        set(&mut r, header::CACHE_CONTROL, cache);
        set(&mut r, header::ACCEPT_RANGES, "bytes");
        set(&mut r, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
        set(&mut r, header::HeaderName::from_static("x-obs-committed"), &committed.to_string());
        r
    };
    if none_match(h, &etag) {
        return Ok(finish(StatusCode::NOT_MODIFIED.into_response()));
    }
    // If-Range: a stale validator means the client's idea of the bytes is old; send the
    // representation, not a slice of the new one
    let range_hdr = h.get(header::RANGE).and_then(|v| v.to_str().ok()).filter(|_| h.get(header::IF_RANGE).and_then(|v| v.to_str().ok()).is_none_or(|v| v.trim() == etag));
    let (status, start, end) = match range_hdr {
        Some(v) => {
            let r = parse_range(v).map_err(|e| teach(StatusCode::BAD_REQUEST, e))?;
            match resolve(r, committed) {
                Resolved::Part { start, end } => (StatusCode::PARTIAL_CONTENT, start, end),
                Resolved::Unsatisfiable => {
                    let mut r = teach(StatusCode::RANGE_NOT_SATISFIABLE, format!("{v:?} starts at or past the committed length {committed}; the stream is {committed} bytes"))
                        .into_response();
                    set(&mut r, header::CONTENT_RANGE, &format!("bytes */{committed}"));
                    return Ok(finish(r));
                }
            }
        }
        None if committed <= MAX_RESPONSE => (StatusCode::OK, 0, committed.saturating_sub(1)),
        None => {
            let mut r = teach(StatusCode::PAYLOAD_TOO_LARGE, format!("the stream is {committed} bytes; a response carries at most {MAX_RESPONSE}: send Range: bytes=0-{}", MAX_RESPONSE - 1)).into_response();
            r = finish(r);
            return Ok(r);
        }
    };
    let len = if committed == 0 { 0 } else { end - start + 1 };
    let path = commit.dir.join(match stream {
        "samples" => modgrad_obs::SAMPLES_FILE,
        s => modgrad_obs::JSONL_FILES[STREAMS.iter().position(|x| *x == s).unwrap_or(0)],
    });
    let file = if len == 0 { None } else { Some(std::fs::File::open(&path).map_err(|e| ApiError::Bad(format!("cannot read {stream}: {e}")))?) };
    let body = Body::from_stream(pages(file, start, len));
    let mut r = Response::new(body);
    *r.status_mut() = status;
    set(&mut r, header::CONTENT_TYPE, "application/x-ndjson");
    set(&mut r, header::CONTENT_LENGTH, &len.to_string());
    if status == StatusCode::PARTIAL_CONTENT {
        set(&mut r, header::CONTENT_RANGE, &format!("bytes {start}-{end}/{committed}"));
    }
    Ok(finish(r))
}

/// `GET /api/v1/runs/<run>/raw/<stream>/url`: a URL that reads `stream`
/// with no credential until it expires or the project's epoch moves. Guarded
/// like the read itself (a signed URL does not mint more signed URLs).
pub async fn get_raw_url(st: &AppState, run: &str, stream: &str, h: &HeaderMap) -> Result<Response, ApiError> {
    st.guard(h, run)?;
    if !STREAMS.contains(&stream) {
        return Err(teach(StatusCode::NOT_FOUND, format!("no raw stream {stream:?}: one of {}", STREAMS.join(", "))));
    }
    if !st.read.snapshot().runs.contains_key(run) {
        return Err(ApiError::NotFound);
    }
    let mut r = axum::Json(json!({
        "url": crate::files::signed_raw_url(&st.base_url(h), run, stream),
        "expires_unix": (modgrad_obs::now_unix() + crate::files::DOWNLOAD_TTL).floor(),
    }))
    .into_response();
    set(&mut r, header::CACHE_CONTROL, "no-store");
    Ok(r)
}

// ------------------------------------------------------------------ manifest

/// A small JSON file, or `None` when absent, unparsable or over `cap`.
fn small_json(path: &Path, cap: u64) -> (Option<Value>, bool) {
    let Ok(f) = File::open(path) else { return (None, false) };
    let mut buf = Vec::new();
    if f.take(cap + 1).read_to_end(&mut buf).is_err() {
        return (None, false);
    }
    if buf.len() as u64 > cap {
        return (None, true);
    }
    (crate::bounded::parse_one(&buf, &crate::bounded::Limits::EMBEDDED).ok(), false) // limited while parsing (review r17, R17-01)
}

fn unix_mtime(p: &Path) -> Option<f64> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().map(crate::live::unix_of)
}

/// Read-budget bytes one manifest holds while it is built (review r15: not while it is sent): the key file read whole
/// (<= [`MAX_KEYS_FILE`]), its two split copies, `config.json` / `summary.json` as parsed text,
/// and the output (review r14: pages built with no bound at all, 48 in parallel were an OOM).
pub const MANIFEST_CHARGE: u64 = 16 << 20;
/// What a page of manifests holds: it stops at [`LIST_PAGE_BYTES`] but the manifest that crosses
/// the line is whole, so the output can be about twice that, plus one manifest's working set.
pub const PAGE_CHARGE: u64 = 32 << 20;
/// In-flight bytes a page sets aside (a single manifest starts from `read::SMALL_BODY` and grows) before it takes the read budget (review r15),
/// cut to what the answer uses. A page stops at [`LIST_PAGE_BYTES`] and the manifest that crosses
/// the line is whole, so 12 MiB covers it; more is taken at once or the request gets 503.
const SEND_RESERVE: usize = 12 << 20;

/// `GET /api/v1/runs/<run>/manifest`.
pub async fn get_manifest(st: &AppState, run: &str, h: &HeaderMap) -> Result<Response, ApiError> {
    st.guard(h, run)?;
    let commit = st.read.snapshot().runs.get(run).cloned().ok_or(ApiError::NotFound)?;
    let (run2, epoch) = (run.to_string(), epoch(crate::account::project_of(run)));
    let body = tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
        let room = crate::read::reserve(crate::read::SMALL_BODY, crate::read::LOAD_WAIT).map_err(ApiError::Read)?;
        let _hold = crate::read::hold_for(MANIFEST_CHARGE).map_err(ApiError::Read)?;
        let mut out = Vec::new();
        manifest_into(&mut out, &run2, epoch, &commit).map_err(|e| ApiError::Bad(format!("cannot read the run: {e}")))?;
        room.seal(out).map_err(ApiError::Read)
    })
    .await
    .map_err(|e| ApiError::Bad(e.to_string()))??;
    let mut r = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    set(&mut r, header::CACHE_CONTROL, cache_policy(st, h, run));
    Ok(r)
}

/// Manifests in a page of `GET /api/v1/manifests`: the default, the most a request may ask for, and
/// the most bytes of manifests one page carries (a page stops early at it; `next_cursor` goes on).
pub const LIST_PAGE: usize = 100;
pub const LIST_PAGE_MAX: usize = 200;
pub const LIST_PAGE_BYTES: usize = 4 << 20;

/// `GET /api/v1/manifests?project=&filter=&cursor=&limit=`: the run list as manifest pages, for the
/// dashboard to build its catalogue from (design §3.4, slice 5). The same runs `/api/index` lists
/// ([`crate::http::Listing`]: one rule for both), by id order, `limit` (at most [`LIST_PAGE_MAX`])
/// manifests after `cursor` (the last id of the previous page). Manifests only: no JSONL is read,
/// so a page costs a few small files per run, whatever the runs hold, and there is no cap on the
/// number of runs the way `/api/index` has one. `{manifests, next_cursor, total, ...}`;
/// `next_cursor` is null on the last page.
pub async fn list_manifests(axum::extract::State(st): axum::extract::State<AppState>, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>, h: HeaderMap) -> Result<Response, ApiError> {
    let scope = crate::http::Listing::of(&st, &q, &h)?;
    let filter = q.get("filter").cloned().or_else(|| scope.project.as_ref().map(|p| format!("{p}/")));
    let ids = scope.ids(&st, filter.as_deref());
    let limit = match q.get("limit") {
        None => LIST_PAGE,
        Some(l) => l.parse::<usize>().map_err(|_| teach_list("limit must be a whole number"))?.clamp(1, LIST_PAGE_MAX),
    };
    let start = q.get("cursor").map_or(0, |c| ids.partition_point(|id| id.as_str() <= c.as_str()));
    let snap = st.read.snapshot();
    let todo: Vec<(String, crate::state::RunCommit)> = ids[start..].iter().take(limit).filter_map(|id| snap.runs.get(id).map(|c| (id.clone(), c.clone()))).collect();
    let total = ids.len();
    let generated = modgrad_obs::now_unix();
    let (project, dev) = (scope.project.clone(), st.auth.dev());
    // The page is written straight to bytes (no `Value` per manifest, review r14) under one
    // read-budget permit; the unsent bytes are set aside in the in-flight budget first, before the
    // read budget is taken, so waiting for room holds nothing (review r15).
    let body = tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
        let room = crate::read::reserve(SEND_RESERVE, crate::read::LOAD_WAIT).map_err(ApiError::Read)?;
        let _hold = crate::read::hold_for(PAGE_CHARGE).map_err(ApiError::Read)?;
        let (mut out, mut errors, mut last) = (Vec::with_capacity(64 << 10), Vec::new(), None::<String>);
        out.extend_from_slice(b"{\"generated_unix\":");
        serde_json::to_writer(&mut out, &generated).map_err(|e| ApiError::Bad(e.to_string()))?;
        out.extend_from_slice(b",\"manifests\":[");
        let mut first = true;
        for (id, commit) in todo {
            if out.len() >= LIST_PAGE_BYTES {
                break;
            }
            last = Some(id.clone());
            let mark = out.len();
            if !first {
                out.push(b',');
            }
            match manifest_into(&mut out, &id, epoch(crate::account::project_of(&id)), &commit) {
                Ok(()) => first = false,
                Err(e) => {
                    out.truncate(mark);
                    errors.push(json!({ "run": id, "error": e.to_string() }));
                }
            }
        }
        // the cursor is the last id looked at; none when nothing is left after it
        let next = last.filter(|l| ids.partition_point(|id| id.as_str() <= l.as_str()) < ids.len());
        out.extend_from_slice(b"],\"next_cursor\":");
        serde_json::to_writer(&mut out, &next).map_err(|e| ApiError::Bad(e.to_string()))?;
        let tail = json!({ "total": total, "errors": errors, "server": true, "project": project, "dev": dev });
        // `{"total":..}` minus its opening brace continues the object
        let tail = serde_json::to_vec(&tail).map_err(|e| ApiError::Bad(e.to_string()))?;
        out.push(b',');
        out.extend_from_slice(&tail[1..]);
        room.seal(out).map_err(ApiError::Read)
    })
    .await
    .map_err(|e| ApiError::Bad(e.to_string()))??;
    let mut r = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    set(&mut r, header::CACHE_CONTROL, "no-store");
    Ok(r)
}

fn teach_list(error: &str) -> ApiError {
    ApiError::Teach { status: StatusCode::BAD_REQUEST, error: error.into(), example: r#"curl "$OBS/api/v1/manifests?project=my-project&limit=100""# }
}

/// A string token of the key file's JSON array: the bytes from its opening quote to its closing
/// quote, or `None` if the file is not a well-formed array of strings.
struct KeyTokens<'a> {
    b: &'a [u8],
    at: usize,
    started: bool,
    done: bool,
}

impl<'a> KeyTokens<'a> {
    fn new(b: &'a [u8]) -> Option<Self> {
        std::str::from_utf8(b).ok()?;
        Some(KeyTokens { b, at: 0, started: false, done: false })
    }
    fn ws(&mut self) {
        while self.b.get(self.at).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }
    /// The next token; `Ok(None)` at the clean end of the array.
    fn next(&mut self) -> Result<Option<&'a [u8]>, ()> {
        if self.done {
            return Ok(None);
        }
        self.ws();
        if !self.started {
            if self.b.get(self.at) != Some(&b'[') {
                return Err(());
            }
            self.at += 1;
            self.started = true;
            self.ws();
            if self.b.get(self.at) == Some(&b']') {
                return self.end();
            }
        } else {
            match self.b.get(self.at) {
                Some(b']') => return self.end(),
                Some(b',') => {
                    self.at += 1;
                    self.ws();
                }
                _ => return Err(()),
            }
        }
        if self.b.get(self.at) != Some(&b'"') {
            return Err(());
        }
        let start = self.at;
        self.at += 1;
        loop {
            match self.b.get(self.at).copied().ok_or(())? {
                b'"' => {
                    self.at += 1;
                    return Ok(Some(&self.b[start..self.at]));
                }
                c if c < 0x20 => return Err(()),
                b'\\' => {
                    match self.b.get(self.at + 1).copied().ok_or(())? {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => self.at += 2,
                        b'u' => {
                            let h = self.b.get(self.at + 2..self.at + 6).ok_or(())?;
                            if !h.iter().all(u8::is_ascii_hexdigit) {
                                return Err(());
                            }
                            self.at += 6;
                        }
                        _ => return Err(()),
                    }
                }
                _ => self.at += 1,
            }
        }
    }
    fn end(&mut self) -> Result<Option<&'a [u8]>, ()> {
        self.at += 1;
        self.ws();
        self.done = true;
        if self.at == self.b.len() { Ok(None) } else { Err(()) }
    }
}

/// `{"metrics":[..],"arrays":[..]}` for the key file `b`, the tokens spliced from its bytes with
/// the `m:` / `a:` tag cut off (no `Value`, no `String` per key: review r14, a page of 4,096-key
/// runs was 5.2 MB of trees). `None` when the file is not a well-formed array of strings.
fn keys_object(b: &[u8]) -> Option<Vec<u8>> {
    let mut t = KeyTokens::new(b)?;
    let (mut m, mut a) = (Vec::with_capacity(b.len() / 2 + 16), Vec::with_capacity(16));
    while let Some(tok) = t.next().ok()? {
        // tok is `"m:...."`; the tag is two plain bytes after the quote, so the cut stays valid JSON
        let (dst, rest) = match tok.get(1..3) {
            Some(b"m:") => (&mut m, &tok[3..]),
            Some(b"a:") => (&mut a, &tok[3..]),
            _ => continue,
        };
        if !dst.is_empty() {
            dst.push(b',');
        }
        dst.push(b'"');
        dst.extend_from_slice(rest);
    }
    let mut out = Vec::with_capacity(m.len() + a.len() + 32);
    out.extend_from_slice(b"{\"metrics\":[");
    out.extend_from_slice(&m);
    out.extend_from_slice(b"],\"arrays\":[");
    out.extend_from_slice(&a);
    out.extend_from_slice(b"]}");
    Some(out)
}

/// A small file's bytes, or `None` when absent or unreadable; the flag says it was over `cap`.
fn small_bytes(path: &Path, cap: u64) -> (Option<Vec<u8>>, bool) {
    let Ok(f) = File::open(path) else { return (None, false) };
    let mut buf = Vec::new();
    if f.take(cap + 1).read_to_end(&mut buf).is_err() {
        return (None, false);
    }
    if buf.len() as u64 > cap {
        return (None, true);
    }
    (Some(buf), false)
}

/// Append the manifest of one run (module docs) to `out` as JSON. Nothing here parses a JSONL
/// file, and nothing builds a `Value` of the key set: `.keys.json` is spliced as bytes. The
/// two small files (<= [`MAX_META_FILE`]) are parsed one at a time and dropped. On error `out`
/// may hold a partial manifest: the caller truncates it.
pub fn manifest_into(out: &mut Vec<u8>, run: &str, epoch: u64, commit: &crate::state::RunCommit) -> std::io::Result<()> {
    let dir = &commit.dir;
    let (cfg, cfg_big) = small_json(&dir.join("config.json"), MAX_META_FILE);
    let (sum, sum_big) = small_json(&dir.join("summary.json"), MAX_META_FILE);
    let (keys_raw, keys_big) = small_bytes(&dir.join(modgrad_obs::KEYS_FILE), MAX_KEYS_FILE);
    let keys = keys_raw.as_deref().and_then(keys_object);
    drop(keys_raw);
    let mut committed = serde_json::Map::new();
    for s in STREAMS {
        committed.insert(s.into(), json!(committed_of(commit, s)?));
    }
    let cfg = cfg.unwrap_or(Value::Null);
    let updated = std::iter::once("summary.json")
        .chain(modgrad_obs::JSONL_FILES)
        .chain([modgrad_obs::SAMPLES_FILE])
        .filter_map(|f| unix_mtime(&dir.join(f)))
        .fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t))));
    let head = json!({
        "run": run,
        "epoch": epoch,
        "finished": commit.finished,
        "committed": committed,
        "name": cfg["name"],
    });
    let mut head = serde_json::to_vec(&head)?;
    head.pop(); // the closing brace: the rest continues the object
    out.extend_from_slice(&head);
    out.extend_from_slice(b",\"keys\":");
    out.extend_from_slice(keys.as_deref().unwrap_or(br#"{"metrics":[],"arrays":[]}"#));
    drop(keys);
    let mut tail = json!({
        "config": cfg["config"],
        "meta": cfg["meta"],
        "summary": sum.as_ref().map_or(Value::Null, |s| s["summary"].clone()),
        "start_unix": cfg["meta"]["start_unix"],
        "updated": updated,
    });
    if let Some(s) = &sum {
        for k in ["elapsed_s", "end_unix"] {
            if !s[k].is_null() {
                tail[k] = s[k].clone();
            }
        }
    }
    for (big, what) in [(cfg_big, "config"), (sum_big, "summary"), (keys_big, "keys")] {
        if big {
            tail[format!("{what}_omitted")] = json!(format!("{what} is over its size cap and is not in the manifest"));
        }
    }
    out.push(b',');
    let tail = serde_json::to_vec(&tail)?;
    out.extend_from_slice(&tail[1..]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_headers_parse() {
        assert_eq!(parse_range("bytes=0-99"), Ok(ByteRange::From(0, Some(99))));
        assert_eq!(parse_range("bytes=5-"), Ok(ByteRange::From(5, None)));
        assert_eq!(parse_range("bytes=-7"), Ok(ByteRange::Suffix(7)));
        assert_eq!(parse_range("bytes=99999999999999999999999-"), Ok(ByteRange::From(u64::MAX, None)));
        for bad in ["bytes=", "bytes=-", "bytes=a-b", "bytes=9-3", "bytes=0-1,5-6", "items=0-1", "0-1", "bytes=1", "bytes=--1", "bytes=-1-2"] {
            assert!(parse_range(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ranges_clip_to_committed_and_to_the_page() {
        let r = |r, c| resolve(r, c);
        assert_eq!(r(ByteRange::From(0, Some(9)), 100), Resolved::Part { start: 0, end: 9 });
        assert_eq!(r(ByteRange::From(90, Some(500)), 100), Resolved::Part { start: 90, end: 99 });
        assert_eq!(r(ByteRange::From(100, None), 100), Resolved::Unsatisfiable);
        assert_eq!(r(ByteRange::From(0, None), 0), Resolved::Unsatisfiable);
        assert_eq!(r(ByteRange::Suffix(10), 100), Resolved::Part { start: 90, end: 99 });
        assert_eq!(r(ByteRange::Suffix(1000), 100), Resolved::Part { start: 0, end: 99 });
        assert_eq!(r(ByteRange::Suffix(0), 100), Resolved::Unsatisfiable);
        let big = 3 * MAX_RESPONSE;
        assert_eq!(r(ByteRange::From(5, None), big), Resolved::Part { start: 5, end: 5 + MAX_RESPONSE - 1 });
        assert_eq!(r(ByteRange::Suffix(big), big), Resolved::Part { start: 0, end: MAX_RESPONSE - 1 });
        assert_eq!(r(ByteRange::From(u64::MAX - 1, None), u64::MAX), Resolved::Part { start: u64::MAX - 1, end: u64::MAX - 1 });
    }

    #[test]
    fn keys_are_spliced_from_bytes_like_the_parsed_split() {
        // review r14: the manifest's key lists come from the file's bytes, with the same result as a parse
        let cases = [
            r#"[]"#,
            r#" [ "m:loss" , "a:w/1", "m:q\"uote\\", "x:other", "m:\u00e9\n", "a:" ] "#,
            r#"["m:a","m:b","m:c"]"#,
        ];
        for c in cases {
            let got: Value = serde_json::from_slice(&keys_object(c.as_bytes()).unwrap()).unwrap();
            let all: Vec<String> = serde_json::from_str(c).unwrap();
            let pick = |t: &str| all.iter().filter_map(|k| k.strip_prefix(t)).map(String::from).collect::<Vec<_>>();
            assert_eq!(got, json!({ "metrics": pick("m:"), "arrays": pick("a:") }), "{c}");
        }
        for bad in [r#"["m:a""#, r#"["m:a",]"#, r#"{"m:a":1}"#, r#"["m:a"] x"#, "[\"m:a\nb\"]", r#"["m:\q"]"#, r#"["m:\u12"]"#, r#"[1]"#] {
            assert!(keys_object(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn raw_paths_split() {
        assert_eq!(split_raw("p/r/raw/metrics"), Some(("p/r", "metrics", false)));
        assert_eq!(split_raw("p/r/raw/metrics/url"), Some(("p/r", "metrics", true)));
        assert_eq!(split_raw("p/r/raw/"), None);
        assert_eq!(split_raw("raw/metrics"), None);
        assert_eq!(split_raw("p/r/history"), None);
    }

    #[test]
    fn samples_commit_stops_at_the_last_newline() {
        let d = std::env::temp_dir().join(format!("obs-raw-nl-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("s.jsonl");
        assert_eq!(last_newline_end(&p).unwrap(), 0);
        std::fs::write(&p, b"").unwrap();
        assert_eq!(last_newline_end(&p).unwrap(), 0);
        std::fs::write(&p, b"{\"a\":1}\n{\"b\":2").unwrap();
        assert_eq!(last_newline_end(&p).unwrap(), 8);
        std::fs::write(&p, b"no newline at all").unwrap();
        assert_eq!(last_newline_end(&p).unwrap(), 0);
        // a tail longer than the scan block
        let mut b = b"x\n".to_vec();
        b.extend(std::iter::repeat_n(b'y', 30_000));
        std::fs::write(&p, &b).unwrap();
        assert_eq!(last_newline_end(&p).unwrap(), 2);
        b.push(b'\n');
        std::fs::write(&p, &b).unwrap();
        assert_eq!(last_newline_end(&p).unwrap(), b.len() as u64);
    }
}
