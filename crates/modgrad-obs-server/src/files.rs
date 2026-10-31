//! The run file store: `PUT/GET /api/v1/runs/<run>/files/<path>` keeps
//! files under `<root>/runs/<run>/files/<path>` (where a local run's
//! `wandb.save` and artifacts go, so both layouts match).
//!
//! A write needs a token that may write the run (as `log`), or an upload URL
//! this server signed ([`signed_url`]; what the W&B door hands the wandb
//! SDK, whose PUTs carry no credentials). A read is guarded like every run
//! read. Paths are relative and plain: every component a normal name, none
//! starting with `.`, no `..`, no absolute paths. Bodies are capped per file
//! ([`MAX_FILE`]) and per run ([`MAX_RUN_FILES`]).
//!
//! Files are served as downloads (`application/octet-stream`, attachment,
//! nosniff, sandboxed), never as pages: an uploaded `.html` must not run
//! on this origin.

use crate::auth::Cred;
use crate::http::{ApiError, AppState};
use crate::ingest::IngestRequest;
use crate::state::Record;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use modgrad_obs::{Item, Tensor};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use tower::ServiceExt;

/// Largest single file (bytes).
pub const MAX_FILE: usize = 64 << 20;
/// Largest total under one run's `files/` (bytes).
pub const MAX_RUN_FILES: u64 = 1 << 30;
/// Longest stored path (bytes) and deepest nesting.
const MAX_PATH: usize = 512;
const MAX_DEPTH: usize = 16;
/// How long a signed upload URL stays valid (seconds).
pub const SIGNED_TTL: f64 = 6.0 * 3600.0;
/// How long a signed download URL stays valid (seconds).
pub const DOWNLOAD_TTL: f64 = 3600.0;
/// Image pixels a PNG upload may decode to (as the Python client's tensor cap).
const MAX_IMAGE_ELEMS: usize = 262_144;
/// A table event's text cap (as the Python client).
const MAX_TABLE_TEXT: usize = 64 << 10;
/// Largest table upload also turned into a data record (bigger ones are
/// stored as files only: parsing is the cost, not the text kept). A parsed table is about 45x
/// its text as a `Value` tree (review r13: a 4 MB table added 185 MB), so this keeps one parse
/// under about 25 MB.
const MAX_TABLE_PARSE: usize = 512 << 10;
/// What a new file is charged at least (bytes): its block and directories.
pub const MIN_FILE_CHARGE: u64 = 4096;
/// Most files under one run's `files/`.
pub const MAX_RUN_FILE_COUNT: usize = 10_000;

/// One upload at a time per project: the size, count and quota checks and
/// the write happen under it, so parallel uploads cannot each pass a check
/// that only one of them fits.
pub(crate) fn project_lock(project: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut m = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 10_000 {
        m.retain(|_, l| std::sync::Arc::strong_count(l) > 1);
    }
    m.entry(project.to_string()).or_default().clone()
}

/// (bytes, files) under `d`.
fn dir_usage(d: &Path) -> (u64, usize) {
    let (mut n, mut count) = (0, 0);
    let mut stack = vec![d.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&p) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => {
                    n += e.metadata().map(|m| m.len()).unwrap_or(0);
                    count += 1;
                }
                _ => {}
            }
        }
    }
    (n, count)
}

const EX_FILES: &str = r#"curl -X PUT "$OBS/api/v1/runs/my-project/my-run/files/ckpt/best.pt" -H "Authorization: Bearer $MODGRAD_TOKEN" --data-binary @best.pt"#;

fn teach(status: StatusCode, error: impl Into<String>) -> ApiError {
    ApiError::Teach { status, error: error.into(), example: EX_FILES }
}

/// A stored file path: relative, `/`-separated, every component a plain
/// name (no `.`/`..`, no leading `.`, no `\`, no control characters).
pub fn clean_path(p: &str) -> Result<String, String> {
    if p.is_empty() || p.len() > MAX_PATH {
        return Err(format!("a file path must be 1..{MAX_PATH} bytes"));
    }
    if p.starts_with('/') {
        return Err(format!("{p:?}: absolute paths are refused; send a path relative to the run's files"));
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > MAX_DEPTH {
        return Err(format!("{p:?}: deeper than {MAX_DEPTH} directories"));
    }
    for c in &parts {
        if c.is_empty() || *c == "." || *c == ".." || c.starts_with('.') {
            return Err(format!("{p:?}: every path component must be a plain name (no empty, '.', '..' or dot-file components)"));
        }
        if c.chars().any(|ch| ch.is_control() || ch == '\\' || ch == ':') {
            return Err(format!("{p:?}: control characters, '\\' and ':' are refused"));
        }
    }
    // belt and braces: the std parser must agree that it is all plain names
    if !Path::new(p).components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("{p:?}: not a plain relative path"));
    }
    Ok(p.to_string())
}

/// Split `<run>/files/<path>` where `<run>` is an existing run (run ids
/// contain `/`, and nested runs are refused, so at most one split fits).
pub fn split_files<'a>(st: &AppState, full: &'a str) -> Option<(&'a str, &'a str)> {
    let snap = st.read.snapshot();
    let mut from = 0;
    while let Some(i) = full[from..].find("/files/").map(|i| i + from) {
        let (run, rest) = (&full[..i], &full[i + "/files/".len()..]);
        if snap.runs.contains_key(run) {
            return Some((run, rest));
        }
        from = i + 1;
    }
    None
}

/// Does static path `rel` (under the store root) point into a run's
/// `files/`? Those are only served by [`get_file`].
pub fn under_run_files(st: &AppState, rel: &str) -> bool {
    rel.strip_prefix("runs/").is_some_and(|r| split_files(st, r).is_some())
}

fn key() -> &'static ring::hmac::Key {
    static K: OnceLock<ring::hmac::Key> = OnceLock::new();
    K.get_or_init(|| {
        let b = crate::auth::random_bytes(32).expect("/dev/urandom");
        ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &b)
    })
}

/// What a signed URL lets its holder do: a signature for one never works
/// for the other (the purpose is part of the signed message).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purpose {
    Upload,
    Download,
    /// A ranged read of one raw stream (`.../raw/<stream>`, see [`crate::raw`]);
    /// the signed "path" is the stream name.
    Raw,
}

fn sig_msg(purpose: Purpose, run: &str, path: &str, exp: u64) -> Vec<u8> {
    let p = match purpose {
        Purpose::Upload => "modgrad-upload",
        Purpose::Download => "modgrad-download",
        Purpose::Raw => "modgrad-raw",
    };
    // the project's epoch: bumped when a token of it is revoked, it is claimed, made private or
    // deleted, which voids every URL signed before (review r3b: they outlived those)
    let e = epoch(crate::account::project_of(run));
    format!("{p}\n{run}\n{path}\n{exp}\n{e}").into_bytes()
}

static EPOCHS: OnceLock<std::sync::Mutex<HashMap<String, u64>>> = OnceLock::new();

/// A project's signed-URL epoch (0 until first bumped). In memory: the
/// signing key is per process too, so a restart voids every URL anyway.
pub(crate) fn epoch(project: &str) -> u64 {
    EPOCHS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).get(project).copied().unwrap_or(0)
}

/// Void every URL signed for `project` so far.
pub fn bump_epoch(project: &str) {
    *EPOCHS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).entry(project.to_string()).or_default() += 1;
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Percent-encode one path for a URL (unreserved characters and `/` kept).
pub fn encode_path(p: &str) -> String {
    let mut o = String::with_capacity(p.len());
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// A URL that lets its holder PUT exactly `path` of `run` until it expires
/// (HMAC-SHA256 under a per-process key; a restart invalidates it).
pub fn signed_url(base: &str, run: &str, path: &str) -> String {
    sign(base, Purpose::Upload, run, path, SIGNED_TTL)
}

/// A URL that lets its holder GET exactly `path` of `run` for
/// [`DOWNLOAD_TTL`] seconds, with no other credential (what the W&B door
/// hands out as `directUrl`: the SDK fetches those without its API key).
pub fn signed_download_url(base: &str, run: &str, path: &str) -> String {
    sign(base, Purpose::Download, run, path, DOWNLOAD_TTL)
}

/// A URL that lets its holder GET ranges of one raw stream of `run`
/// (`metrics`, `arrays`, `events`, `samples`) for [`DOWNLOAD_TTL`] seconds,
/// with no other credential. Bound to (run, stream) and to the project's
/// epoch ([`bump_epoch`]): a visibility change, claim, token revocation or
/// delete voids it (design `obs-client-side.md` invariant 3).
pub fn signed_raw_url(base: &str, run: &str, stream: &str) -> String {
    format!("{base}/api/v1/runs/{}/raw/{stream}?{}", encode_path(run), sig_query(Purpose::Raw, run, stream, DOWNLOAD_TTL))
}

/// `exp=<unix>&sig=<hex>` for `path` of `run`.
fn sig_query(purpose: Purpose, run: &str, path: &str, ttl: f64) -> String {
    let exp = (modgrad_obs::now_unix() + ttl) as u64;
    let tag = ring::hmac::sign(key(), &sig_msg(purpose, run, path, exp));
    format!("exp={exp}&sig={}", hex(tag.as_ref()))
}

fn sign(base: &str, purpose: Purpose, run: &str, path: &str, ttl: f64) -> String {
    format!("{base}/api/v1/runs/{}/files/{}?{}", encode_path(run), encode_path(path), sig_query(purpose, run, path, ttl))
}

pub(crate) fn verify_sig(purpose: Purpose, run: &str, path: &str, q: &HashMap<String, String>) -> Result<(), ApiError> {
    let what = match purpose {
        Purpose::Upload => "upload",
        Purpose::Download => "download",
        Purpose::Raw => "raw-range",
    };
    let denied = || ApiError::Auth(crate::AuthError::Forbidden(format!("this {what} URL is not valid for this path, or it expired")));
    let exp: u64 = q.get("exp").and_then(|e| e.parse().ok()).ok_or_else(denied)?;
    if (exp as f64) < modgrad_obs::now_unix() {
        return Err(denied());
    }
    let sig = q.get("sig").ok_or_else(denied)?;
    let bytes: Vec<u8> = (0..sig.len() / 2).filter_map(|i| sig.get(2 * i..2 * i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect();
    if sig.len() != 64 || bytes.len() != 32 {
        return Err(denied());
    }
    ring::hmac::verify(key(), &sig_msg(purpose, run, path, exp), &bytes).map_err(|_| denied())
}


/// Write `bytes` to `<run dir>/files/<path>` (temp file + rename), refusing
/// anything that would leave the run's files directory.
fn store(run_dir: &Path, path: &str, bytes: &[u8]) -> Result<PathBuf, ApiError> {
    let base = run_dir.join("files");
    std::fs::create_dir_all(&base).map_err(|e| ApiError::Bad(format!("cannot create the run's files directory: {e}")))?;
    let full = base.join(path);
    let parent = full.parent().unwrap_or(&base).to_path_buf();
    std::fs::create_dir_all(&parent).map_err(|e| teach(StatusCode::CONFLICT, format!("cannot create {path:?}: {e}")))?;
    // no component may be a symlink out of the store
    let (cb, cp) = (base.canonicalize(), parent.canonicalize());
    match (cb, cp) {
        (Ok(b), Ok(p)) if p.starts_with(&b) => {}
        _ => return Err(teach(StatusCode::BAD_REQUEST, format!("{path:?} leaves the run's files"))),
    }
    if std::fs::symlink_metadata(&full).is_ok_and(|m| !m.is_file()) {
        return Err(teach(StatusCode::CONFLICT, format!("{path:?} exists and is not a file")));
    }
    let old = std::fs::metadata(&full).ok();
    let (used, count) = dir_usage(&base);
    if used.saturating_sub(old.as_ref().map_or(0, |m| m.len())) + bytes.len() as u64 > MAX_RUN_FILES {
        return Err(teach(StatusCode::PAYLOAD_TOO_LARGE, format!("the run's files would exceed {} MiB", MAX_RUN_FILES >> 20)));
    }
    if old.is_none() && count >= MAX_RUN_FILE_COUNT {
        return Err(teach(StatusCode::PAYLOAD_TOO_LARGE, format!("a run holds at most {MAX_RUN_FILE_COUNT} files")));
    }
    let name = full.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    // unique per write: two uploads of one path never share a temp file
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = parent.join(format!(".{name}.tmp{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &full)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ApiError::Bad(format!("cannot store {path:?}: {e}"))
    })?;
    Ok(full)
}

/// `PUT /api/v1/runs/<run>/files/<path>` (the run must exist).
pub async fn put_file(st: &AppState, full: &str, q: &HashMap<String, String>, h: &HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    if body.len() > MAX_FILE {
        return Err(teach(StatusCode::PAYLOAD_TOO_LARGE, format!("a file is at most {} MiB", MAX_FILE >> 20)));
    }
    let signed = q.contains_key("sig");
    // a token resolves `<run>` like the other run endpoints; a signed URL names the full id
    let cred = if signed { None } else { Some(st.auth.cred(crate::v1::bearer(h).as_deref()).map_err(ApiError::Auth)?) };
    // a project token may leave its project out of the run id, as with log
    let prefixed = match &cred {
        Some(Cred::Project(p)) if split_files(st, full).is_none() => format!("{p}/{full}"),
        _ => full.to_string(),
    };
    let Some((run, path)) = split_files(st, &prefixed) else {
        // authorise first: whether a run exists is not for strangers to test (review r8)
        match &cred {
            None => verify_sig(Purpose::Upload, &prefixed, "", q)?,
            Some(c) => st.auth.check(&prefixed, c).map_err(ApiError::Auth)?,
        }
        return Err(teach(StatusCode::NOT_FOUND, format!("no run for {full:?}: PUT /api/v1/runs/<existing run>/files/<path>")));
    };
    let path = clean_path(path).map_err(|e| teach(StatusCode::BAD_REQUEST, e))?;
    match &cred {
        None => verify_sig(Purpose::Upload, run, &path, q)?,
        Some(c) => st.auth.check(run, c).map_err(ApiError::Auth)?,
    }
    let dir = st.read.snapshot().runs.get(run).map(|c| c.dir.clone()).ok_or(ApiError::NotFound)?;
    let project = crate::account::project_of(run).to_string();
    let lock = project_lock(&project);
    let _held = lock.lock().await;
    // an overwrite is charged its growth only (review r4b)
    // a new file costs at least a block (and its directories): empty files and deep paths are
    // not free (review r5: 300 empty uploads made 4,503 directories charged 0 bytes)
    let existed = dir.join("files").join(&path).exists();
    let old = std::fs::metadata(dir.join("files").join(&path)).map_or(0, |m| m.len());
    let grow = if existed { (body.len() as u64).saturating_sub(old) } else { (body.len() as u64).max(MIN_FILE_CHARGE) };
    st.auth.quota.check(&st.auth, &project, grow, false, 0).map_err(ApiError::Auth)?;
    let (run, n) = (run.to_string(), body.len());
    let p2 = path.clone();
    let d2 = dir.clone();
    let b2 = body.clone();
    tokio::task::spawn_blocking(move || store(&d2, &p2, &b2)).await.map_err(|e| ApiError::Bad(e.to_string()))??;
    st.auth.quota.note(&project, grow);
    drop(_held);
    // W&B media become data as well as files
    // a table is parsed into a JSON tree: a few at a time when big (review r9)
    let _permit = if body.len() > crate::wandb::BIG_BODY && path.ends_with(".json") { crate::wandb::BIG_PARSE.acquire().await.ok() } else { None };
    if let Some(rec) = media_record(&path, &body) {
        // a decoded image or table is written as data too: check and count it like any write
        let req = IngestRequest::Rows { run: run.clone(), records: vec![rec] };
        let n = crate::quota::approx_bytes(&req);
        st.auth.quota.check(&st.auth, &project, n, false, 0).map_err(ApiError::Auth)?;
        st.ingest.clone().oneshot(req).await.map_err(|e| ApiError::Ingest(crate::IngestError::classify(e)))?;
        st.auth.quota.note(&project, n);
    }
    Ok((StatusCode::OK, axum::Json(json!({ "run": run, "path": path, "bytes": n }))).into_response())
}

/// `GET /api/v1/runs/<run>/files/<path>`: the file as a download. Guarded
/// like every run read, or by a download URL this server signed for
/// exactly this path ([`signed_download_url`]).
pub async fn get_file(st: &AppState, full: &str, q: &HashMap<String, String>, h: &HeaderMap) -> Result<Response, ApiError> {
    let Some((run, path)) = split_files(st, full) else {
        // a missing run answers like a present one the caller may not read (review r8)
        if q.contains_key("sig") {
            verify_sig(Purpose::Download, full, "", q)?;
        } else {
            st.guard(h, crate::account::project_of(full))?;
        }
        return Err(ApiError::NotFound);
    };
    let path = clean_path(path).map_err(|_| ApiError::NotFound)?;
    if q.contains_key("sig") {
        verify_sig(Purpose::Download, run, &path, q)?;
    } else {
        st.guard(h, run)?;
    }
    let dir = st.read.snapshot().runs.get(run).map(|c| c.dir.join("files")).ok_or(ApiError::NotFound)?;
    let full = dir.join(&path);
    let bytes = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
        // refuse symlinks and anything outside the store
        let m = std::fs::symlink_metadata(&full)?;
        if !m.is_file() || !full.canonicalize()?.starts_with(dir.canonicalize()?) {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        std::fs::read(&full)
    })
    .await
    .map_err(|e| ApiError::Bad(e.to_string()))?
    .map_err(|_| ApiError::NotFound)?;
    let name: String = path.rsplit('/').next().unwrap_or("file").chars().filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).collect();
    let mut r = (StatusCode::OK, bytes).into_response();
    let hd = r.headers_mut();
    hd.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    hd.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    hd.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", if name.is_empty() { "file" } else { &name })) {
        hd.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(r)
}

/// `<key>_<step>_<hash><suffix>` -> (key, step), as wandb names media files.
fn media_key_step(rel: &str, suffix: &str) -> Option<(String, u64)> {
    let stem = rel.strip_suffix(suffix)?;
    let mut it = stem.rsplitn(3, '_');
    let (_hash, step, key) = (it.next()?, it.next()?, it.next()?);
    Some((key.to_string(), step.parse().ok()?)).filter(|(k, _)| !k.is_empty())
}

/// Remove upload temp files (`.<name>.tmp<pid>-<seq>`) left under the runs'
/// `files/` by a crash: they count against quotas and file caps (review r9).
/// Run once at startup; this process's own temp files are left alone, so it
/// may run beside uploads. Returns how many went.
pub fn sweep_temp_files(root: &std::path::Path) -> usize {
    fn stale(n: &str) -> bool {
        let Some(i) = n.rfind(".tmp") else { return false };
        let tail = &n[i + 4..];
        n.starts_with('.')
            && tail.split_once('-').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) && a.parse::<u32>().ok() != Some(std::process::id()))
    }
    let mut gone = 0;
    let mut stack = vec![root.join("runs")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() && stale(&e.file_name().to_string_lossy()) && std::fs::remove_file(e.path()).is_ok() {
                gone += 1;
            }
        }
    }
    gone
}

/// A wandb media upload as a record: `media/table/<key>_<step>_<h>.table.json`
/// becomes a `table <key> <json>` event (the Python client's table form),
/// `media/images/<key>_<step>_<h>.png` an image tensor under `<key>`.
pub fn media_record(path: &str, body: &[u8]) -> Option<Record> {
    if let Some((key, step)) = path.strip_prefix("media/table/").and_then(|r| media_key_step(r, ".table.json")) {
        if body.len() > MAX_TABLE_PARSE {
            return None;
        }
        let v: Value = serde_json::from_slice(body).ok()?;
        let mut t = json!({ "columns": v.get("columns").cloned().unwrap_or(json!([])), "data": v.get("data").cloned().unwrap_or(json!([])) });
        let mut text = format!("table {key} {t}");
        if text.len() > MAX_TABLE_TEXT {
            // drop rows until it fits, and say how many went
            let rows = t["data"].as_array().cloned().unwrap_or_default();
            let mut keep = rows.len();
            while keep > 0 && text.len() > MAX_TABLE_TEXT {
                keep /= 2;
                t["data"] = json!(rows[..keep]);
                t["dropped_rows"] = json!(rows.len() - keep);
                text = format!("table {key} {t}");
            }
            if text.len() > MAX_TABLE_TEXT {
                return None;
            }
        }
        return Some(Record::Event { step, t: None, text });
    }
    if let Some((key, step)) = path.strip_prefix("media/images/").and_then(|r| media_key_step(r, ".png")) {
        let tensor = decode_png(body)?;
        return Some(Record::Log { step, t: None, items: vec![(key, Item::Tensor(tensor))] });
    }
    None
}

/// PNG -> pixels `[H, W, C]` (or `[H, W]`), 8-bit, at most [`MAX_IMAGE_ELEMS`].
fn decode_png(b: &[u8]) -> Option<Tensor> {
    let mut dec = png::Decoder::new_with_limits(std::io::Cursor::new(b), png::Limits { bytes: 16 << 20 });
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().ok()?;
    let (w, h) = (r.info().width as usize, r.info().height as usize);
    // the header's size decides the buffer: refuse it before allocating (a 69-byte PNG claiming
    // 10^6 x 2*10^9 pixels aborted the process: review r8)
    let (ct, _) = r.output_color_type();
    if w.checked_mul(h).and_then(|n| n.checked_mul(ct.samples())).is_none_or(|n| n > MAX_IMAGE_ELEMS) || r.output_buffer_size() > MAX_IMAGE_ELEMS * 2 {
        return None;
    }
    let mut buf = vec![0u8; r.output_buffer_size()];
    let f = r.next_frame(&mut buf).ok()?;
    let c = f.color_type.samples();
    if w * h * c > MAX_IMAGE_ELEMS || f.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let data: Vec<f32> = buf[..w * h * c].iter().map(|&x| x as f32).collect();
    Some(Tensor { shape: if c == 1 { vec![h, w] } else { vec![h, w, c] }, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(clean_path("ckpt/best.pt").unwrap(), "ckpt/best.pt");
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a/./b", "a//b", ".env", "a/.git/config", "a\\b", "c:x", "a/\u{0}b", "x/"] {
            assert!(clean_path(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(clean_path(&"a/".repeat(20)).is_err());
        assert_eq!(encode_path("media/a b/x%.png"), "media/a%20b/x%25.png");
    }

    #[test]
    fn media_names() {
        assert_eq!(media_key_step("eval/samples_6_f374adaa48585f6f5534.table.json", ".table.json"), Some(("eval/samples".into(), 6)));
        assert_eq!(media_key_step("img_12_d63.png", ".png"), Some(("img".into(), 12)));
        assert_eq!(media_key_step("x.png", ".png"), None);
        let r = media_record("media/table/tbl_3_abc.table.json", br#"{"columns":["a"],"data":[[1]],"_type":"table"}"#).unwrap();
        assert!(matches!(r, Record::Event { step: 3, ref text, .. } if text == r#"table tbl {"columns":["a"],"data":[[1]]}"#));
    }

    #[test]
    fn signed_urls_die_with_their_epoch() {
        let u = signed_download_url("http://x", "epochp/r", "a.bin");
        let q: HashMap<String, String> = u.split_once('?').unwrap().1.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        assert!(verify_sig(Purpose::Download, "epochp/r", "a.bin", &q).is_ok());
        bump_epoch("epochp");
        assert!(verify_sig(Purpose::Download, "epochp/r", "a.bin", &q).is_err(), "revoked with its project's epoch");
        assert!(verify_sig(Purpose::Download, "epochp/r", "b.bin", &q).is_err());
    }

}
