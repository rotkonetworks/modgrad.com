//! The W&B door: the unmodified `wandb` SDK pointed at this server
//! (`WANDB_BASE_URL=<server>`, `WANDB_API_KEY=<obsp_ project token>`) logs
//! into ordinary modgrad-obs runs. Only what the SDK calls is served (the
//! measured protocol is `clients/python/tests/wandb_compat/wandb_base_url_stub.py`):
//!
//! * `POST /graphql`: `UpsertBucket` (create/update a run: config, display
//!   name, tags, group, notes, job type), `RunResumeStatus` (resume),
//!   `CreateRunFiles` and the artifact chain (`CreateArtifact`,
//!   `CreateArtifactManifest`, `CreateArtifactFiles`, `CommitArtifact`), which
//!   hand out signed upload URLs into the run file store (`crate::files`);
//!   `Viewer`, `ServerFeaturesQuery` and a few lookups get minimal answers.
//!   `wandb.Api()` reads are `crate::wandb_read`; artifact lookups and
//!   downloads (`use_artifact`) `crate::wandb_artifacts`; sweeps and their
//!   agents `crate::wandb_sweep`. Anything else is a
//!   GraphQL error naming the operation.
//! * `POST /files/<entity>/<project>/<run>/file_stream`: history lines
//!   (`_step` = step, `_runtime` = t, inline histograms), the summary file,
//!   and `complete`/`exitcode` (finish).
//!
//! Mapping: the run is `<wandb project>/<wandb run id>`; the token decides
//! what may be written exactly as on the v1 API (a project token writes its
//! own project only, so `WANDB_PROJECT` must be the token's project, or be
//! left out). The entity is recorded but grants nothing. Every request
//! needs the token (HTTP Basic `api:<token>`, as the SDK sends it, or
//! Bearer); bodies are bounded.

use crate::auth::{AuthedRequest, Cred};
use crate::files::{clean_path, signed_url};
use crate::http::{ApiError, AppState};
use crate::ingest::IngestRequest;
use crate::read::{ReadRequest, ReadResponse};
use crate::state::{AUTO_STEP, Record, keep_hostnames};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State as AxState};
use axum::handler::Handler;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use base64::Engine;
use modgrad_obs::{Histogram, Item};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

/// Largest GraphQL body (bytes, after gzip).
pub const MAX_GQL: usize = 4 << 20;
/// Largest file_stream body (bytes, after gzip).
pub const MAX_STREAM: usize = 16 << 20;
/// Bodies over this many bytes are parsed a few at a time: a JSON tree costs
/// 10-30x its text, and a small gzip body inflates (review r9).
pub const BIG_BODY: usize = 1 << 20;
/// How many big bodies may be parsed at once, across all clients.
pub static BIG_PARSE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// A `file_stream` body: only what is used, typed, so the rest is skipped
/// without building a tree and non-string lines are refused early. Only the two files the server
/// reads are kept (`output.log` and the rest are skipped, not copied), each at most
/// [`MAX_STREAM_LINES`] lines: a gzip body of 1.3M tiny lines never becomes 1.3M strings (review r18).
#[derive(serde::Deserialize, Debug)]
struct StreamBody {
    #[serde(default, deserialize_with = "used_files")]
    files: std::collections::HashMap<String, StreamFile>,
    #[serde(default)]
    complete: Option<bool>,
    #[serde(default)]
    exitcode: Option<i64>,
}

#[derive(serde::Deserialize, Debug)]
struct StreamFile {
    #[serde(default, deserialize_with = "capped_lines")]
    content: Vec<String>,
}

/// Lines one file of a `file_stream` body may carry. The SDK sends at most ~10k items a push; a
/// body over this is refused (413) while it is read, before a line is copied past the cap or a
/// record is built (review r18, R18-01).
pub const MAX_STREAM_LINES: usize = 65_536;
const LINE_CAP_MSG: &str = "modgrad-obs: lines over the file_stream cap";

fn capped_lines<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = Vec<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an array of strings")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Vec<String>, A::Error> {
            let mut out = Vec::new();
            while let Some(l) = a.next_element::<String>()? {
                if out.len() >= MAX_STREAM_LINES {
                    return Err(serde::de::Error::custom(LINE_CAP_MSG));
                }
                out.push(l);
            }
            Ok(out)
        }
    }
    d.deserialize_seq(V)
}

fn used_files<'de, D: serde::Deserializer<'de>>(d: D) -> Result<std::collections::HashMap<String, StreamFile>, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = std::collections::HashMap<String, StreamFile>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object of files")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
            let mut out = Self::Value::new();
            while let Some(k) = a.next_key::<String>()? {
                if matches!(k.as_str(), "wandb-history.jsonl" | "wandb-summary.json") {
                    out.insert(k, a.next_value()?);
                } else {
                    a.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(out)
        }
    }
    d.deserialize_map(V)
}

/// History lines a resume sees.
const RESUME_TAIL: usize = 10;

pub(crate) type R<T> = Result<T, Response>;

pub(crate) fn gql_err(status: StatusCode, msg: impl Into<String>) -> Response {
    let msg = msg.into();
    let mut r = (status, axum::Json(json!({ "errors": [{ "message": msg }], "data": null }))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"modgrad-obs\""));
    }
    r
}

fn api_err(e: ApiError) -> Response {
    // the SDK shows this text to the user: say why for refusals the client can act on (a key or
    // bin cap, a quota, the disk floor, a bad run name); storage and server errors stay generic
    // (review r19: "request refused (400)" told a W&B user nothing)
    let reason = match &e {
        ApiError::Ingest(crate::error::IngestError::State(se)) if !matches!(se, crate::error::StateError::Io(_)) => Some(se.to_string()),
        ApiError::Auth(a) => Some(a.to_string()),
        ApiError::Bad(m) => Some(m.clone()),
        ApiError::Teach { error, .. } => Some(error.clone()),
        _ => None,
    };
    let status = e.into_response().status();
    gql_err(status, match (status, reason) {
        (StatusCode::UNAUTHORIZED, _) => "modgrad-obs: the API key is not a valid token for this server (WANDB_API_KEY=obsp_...)".to_string(),
        (s, Some(r)) if s.is_client_error() => format!("modgrad-obs: {}", r.chars().take(400).collect::<String>()),
        (s, _) => format!("modgrad-obs: request refused ({s})"),
    })
}

/// The caller: its credential and the token it sent.
pub(crate) struct Caller {
    pub(crate) cred: Cred,
    pub(crate) token: String,
}

/// `Authorization: Basic base64(api:<token>)` (what the SDK sends) or `Bearer <token>`.
fn token_of(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, rest) = v.split_once(' ')?;
    let t = if scheme.eq_ignore_ascii_case("basic") {
        let raw = base64::engine::general_purpose::STANDARD.decode(rest.trim()).ok()?;
        let s = String::from_utf8(raw).ok()?;
        match s.split_once(':') {
            Some((_, pw)) => pw.to_string(),
            None => s,
        }
    } else if scheme.eq_ignore_ascii_case("bearer") {
        rest.trim().to_string()
    } else {
        return None;
    };
    (!t.is_empty()).then_some(t)
}

fn caller(st: &AppState, h: &HeaderMap) -> R<Caller> {
    let Some(token) = token_of(h) else {
        return Err(gql_err(StatusCode::UNAUTHORIZED, "modgrad-obs: send the project token as the API key (WANDB_API_KEY=obsp_...)"));
    };
    match st.auth.cred(Some(&token)) {
        Ok(Cred::None) => Err(gql_err(StatusCode::UNAUTHORIZED, "modgrad-obs: no credential")),
        Ok(cred) => Ok(Caller { cred, token }),
        Err(e) => Err(api_err(ApiError::Auth(e))),
    }
}

pub(crate) fn token_project(c: &Cred) -> String {
    match c {
        Cred::Project(p) => p.clone(),
        Cred::Run(r) => crate::account::project_of(r).to_string(),
        Cred::None => "uncategorized".into(),
    }
}

/// One run-id segment from a W&B name: `[A-Za-z0-9_.-]`, others become `-`;
/// never a dotfile (a leading `.` becomes `-`).
pub(crate) fn seg(s: &str) -> String {
    let mut o: String = s.trim().chars().take(128).map(|c| if c.is_ascii_alphanumeric() || "_.-".contains(c) { c } else { '-' }).collect();
    if o.starts_with('.') && o != "." && o != ".." {
        o.replace_range(..1, "-");
    }
    match o.as_str() {
        "" | "." | ".." => "-".into(),
        _ => o,
    }
}

/// (project, run id) for a W&B (project, run name); refuses what `c` may
/// not write. A missing project (or W&B's `uncategorized`) is the token's.
pub(crate) fn run_id(st: &AppState, c: &Caller, project: Option<&str>, name: &str) -> R<(String, String)> {
    let proj = match project.map(str::trim).filter(|p| !p.is_empty() && *p != "uncategorized") {
        Some(p) => seg(p),
        None => token_project(&c.cred),
    };
    let id = format!("{proj}/{}", seg(name));
    if !crate::state::valid_run_name(&id) {
        return Err(gql_err(StatusCode::BAD_REQUEST, format!("modgrad-obs: {id:?} is not a valid run id")));
    }
    st.auth.check(&id, &c.cred).map_err(|e| match e {
        crate::AuthError::Forbidden(_) => gql_err(
            StatusCode::FORBIDDEN,
            format!("modgrad-obs: this token is for project {:?}; set WANDB_PROJECT={:?} (or leave it out), or use a token for {proj:?}", token_project(&c.cred), token_project(&c.cred)),
        ),
        e => api_err(ApiError::Auth(e)),
    })?;
    Ok((proj, id))
}

/// A parse permit, waited for at most this long (then 503).
const PARSE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

async fn parse_permit() -> R<tokio::sync::SemaphorePermit<'static>> {
    match tokio::time::timeout(PARSE_WAIT, BIG_PARSE.acquire()).await {
        Ok(Ok(p)) => Ok(p),
        _ => Err(gql_err(StatusCode::SERVICE_UNAVAILABLE, "modgrad-obs: busy parsing large bodies; retry after a short backoff")),
    }
}

/// The body, gunzipped when `Content-Encoding: gzip`, at most `limit` bytes, and the permit a big
/// one (over [`BIG_BODY`], inflated or not) must hold while it is parsed. A gzip body inflates
/// 1000x: the permit is taken as soon as the inflated text passes [`BIG_BODY`], before the rest is
/// inflated, not after (review r15: 64 small bodies of zeros each inflated to 16 MiB with no bound).
async fn body_of(h: &HeaderMap, b: &Bytes, limit: usize) -> R<(Vec<u8>, Option<tokio::sync::SemaphorePermit<'static>>)> {
    let gz = h.get(header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("gzip"));
    let too_big = || gql_err(StatusCode::PAYLOAD_TOO_LARGE, format!("body over {} MiB", limit >> 20));
    if !gz {
        if b.len() > limit {
            return Err(too_big());
        }
        let permit = if b.len() > BIG_BODY { Some(parse_permit().await?) } else { None };
        return Ok((b.to_vec(), permit));
    }
    use std::io::Read;
    let bad = |e: std::io::Error| gql_err(StatusCode::BAD_REQUEST, format!("bad gzip body: {e}"));
    let mut dec = flate2::read::GzDecoder::new(&b[..]);
    let mut o = Vec::new();
    (&mut dec).take(BIG_BODY as u64 + 1).read_to_end(&mut o).map_err(bad)?;
    let mut permit = None;
    if o.len() > BIG_BODY {
        permit = Some(parse_permit().await?);
        (&mut dec).take((limit as u64 + 1).saturating_sub(o.len() as u64)).read_to_end(&mut o).map_err(bad)?;
    }
    if o.len() > limit {
        return Err(too_big());
    }
    Ok((o, permit))
}

/// JSON that may carry bare `NaN` / `Infinity` / `-Infinity` (made `null`), parsed under
/// [`crate::bounded::Limits::EMBEDDED`] after a size check: a line over the limits is `None`, like
/// a line that is not JSON (review r17, R17-01).
pub(crate) fn lenient(s: &str) -> Option<Value> {
    crate::bounded::parse_embedded_lenient(s, crate::bounded::EMBEDDED_MAX, &crate::bounded::Limits::EMBEDDED).ok()
}

/// A storage limit ([`crate::quota`]) as a GraphQL error the SDK shows.
pub(crate) fn quota_err(e: crate::auth::AuthError) -> Response {
    let code = if matches!(e, crate::auth::AuthError::DiskFull(_)) { StatusCode::INSUFFICIENT_STORAGE } else { StatusCode::PAYLOAD_TOO_LARGE };
    gql_err(code, format!("modgrad-obs: {e}"))
}

pub(crate) fn str_var<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

pub(crate) fn b64id(kind: &str, s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("{kind}:{s}"))
}

/// W&B config `{"k": {"value": v, "desc": ..}, "_wandb": ..}` -> `{"k": v}`.
pub fn unwrap_config(v: &Value) -> Map<String, Value> {
    let mut o = Map::new();
    if let Value::Object(m) = v {
        for (k, x) in m.iter().filter(|(k, _)| k.as_str() != "_wandb") {
            let val = match x {
                Value::Object(w) if w.contains_key("value") => w["value"].clone(),
                other => other.clone(),
            };
            o.insert(k.clone(), val);
        }
    }
    o
}

pub(crate) fn wrap_config(c: &Value) -> String {
    let m: Map<String, Value> = c.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), json!({ "value": v }))).collect()).unwrap_or_default();
    Value::Object(m).to_string()
}

/// A W&B summary without its internals (`_step`, `_runtime`, `_wandb`, ...)
/// and without media references (`{"_type": ...}`).
pub fn clean_summary(v: &Value) -> Map<String, Value> {
    let mut o = Map::new();
    if let Value::Object(m) = v {
        for (k, x) in m {
            if k.starts_with('_') || x.get("_type").is_some() {
                continue;
            }
            o.insert(k.clone(), x.clone());
        }
    }
    o
}

/// `{"_type": "histogram", "values", "bins" | "packedBins"}` -> a histogram
/// (checked here: one bad record would refuse the whole append).
fn histogram(o: &Map<String, Value>) -> Option<Histogram> {
    let counts: Vec<f32> = o.get("values")?.as_array()?.iter().map(|x| x.as_f64().map(|f| f as f32)).collect::<Option<_>>()?;
    let edges: Vec<f64> = match (o.get("bins"), o.get("packedBins")) {
        (Some(b), _) => b.as_array()?.iter().map(Value::as_f64).collect::<Option<_>>()?,
        (None, Some(p)) => {
            let (min, size, n) = (p.get("min")?.as_f64()?, p.get("size")?.as_f64()?, p.get("count")?.as_u64()? as usize);
            (0..=n.min(1 << 16)).map(|i| min + i as f64 * size).collect()
        }
        _ => return None,
    };
    (!counts.is_empty() && edges.len() == counts.len() + 1 && edges.iter().all(|e| e.is_finite()) && counts.iter().all(|c| c.is_finite())).then_some(Histogram { edges, counts })
}

/// Text an event keeps of one string value (as the Python client's `key: value`).
const MAX_TEXT: usize = 2000;

fn flatten(prefix: &str, v: &Value, depth: usize, items: &mut Vec<(String, Item)>, texts: &mut Vec<String>) {
    // keys and leaves bounded before anything copies a prefix (review r8); W&B rows past them
    // lose the excess silently, as the SDK cannot be told
    if prefix.len() > crate::v1::MAX_KEY_LEN || items.len() + texts.len() >= crate::v1::MAX_ROW_LEAVES {
        return;
    }
    match v {
        Value::Number(n) => {
            if let Some(x) = n.as_f64() {
                items.push((prefix.to_string(), Item::Scalar(x)));
            }
        }
        Value::Bool(b) => items.push((prefix.to_string(), Item::Scalar(if *b { 1.0 } else { 0.0 }))),
        // None / NaN / inf: a gap, as on the v1 API
        Value::Null => items.push((prefix.to_string(), Item::Scalar(f64::NAN))),
        Value::String(s) if matches!(s.as_str(), "NaN" | "nan" | "Infinity" | "-Infinity" | "inf" | "-inf") => items.push((prefix.to_string(), Item::Scalar(f64::NAN))),
        Value::String(s) => texts.push(format!("{prefix}: {s}").chars().take(MAX_TEXT).collect()),
        Value::Object(o) if o.get("_type").and_then(Value::as_str) == Some("histogram") => {
            if let Some(h) = histogram(o) {
                items.push((prefix.to_string(), Item::Histogram(h)));
            }
        }
        // media references: the data arrives as an upload (crate::files); the
        // reference is kept as an event so a key whose file is shared (W&B
        // uploads identical tables once) still shows where its data is
        Value::Object(o) if o.contains_key("_type") => {
            let keep: Map<String, Value> = o.iter().filter(|(k, _)| matches!(k.as_str(), "_type" | "path" | "caption" | "filenames" | "captions" | "nrows" | "ncols" | "count")).map(|(k, v)| (k.clone(), v.clone())).collect();
            texts.push(format!("media {prefix} {}", Value::Object(keep)).chars().take(MAX_TEXT).collect());
        }
        Value::Object(o) if depth < 4 => {
            for (k, x) in o {
                if prefix.len() + 1 + k.len() > crate::v1::MAX_KEY_LEN {
                    continue;
                }
                flatten(&format!("{prefix}/{k}"), x, depth + 1, items, texts);
            }
        }
        _ => {}
    }
}

/// One `wandb-history.jsonl` line -> a `Log` record of its numbers (if
/// any) and an event per string value.
pub fn history_records(line: &str) -> Vec<Record> {
    let Some(Value::Object(o)) = lenient(line) else { return vec![] };
    let step = match o.get("_step").and_then(Value::as_f64) {
        Some(s) if s >= 0.0 && s.fract() == 0.0 && s < 9e15 => s as u64,
        _ => AUTO_STEP,
    };
    let t = o.get("_runtime").and_then(Value::as_f64).filter(|t| t.is_finite());
    let (mut items, mut texts) = (Vec::new(), Vec::new());
    for (k, x) in o.iter().filter(|(k, _)| !matches!(k.as_str(), "_step" | "_runtime" | "_timestamp" | "_wandb")) {
        flatten(k, x, 0, &mut items, &mut texts);
    }
    let mut out = Vec::new();
    if !items.is_empty() {
        out.push(Record::Log { step, t, items });
    }
    out.extend(texts.into_iter().map(|text| Record::Event { step, t, text }));
    out
}

/// `wandb-history.jsonl` lines as batches of records, built one batch at a time: each holds fewer
/// than [`crate::v1::TEXT_BATCH_ROWS`] records or [`crate::v1::TEXT_BATCH_LEAVES`] values, plus the
/// records of the one line that crossed the mark (review r18, R18-01). Order is the lines' order.
pub(crate) struct HistoryBatches<'a> {
    lines: std::slice::Iter<'a, String>,
}

impl<'a> HistoryBatches<'a> {
    pub(crate) fn new(lines: &'a [String]) -> Self {
        HistoryBatches { lines: lines.iter() }
    }
}

impl Iterator for HistoryBatches<'_> {
    type Item = Vec<Record>;
    fn next(&mut self) -> Option<Vec<Record>> {
        let (mut batch, mut leaves) = (Vec::new(), 0usize);
        for l in self.lines.by_ref() {
            for r in history_records(l) {
                leaves += if let Record::Log { items, .. } = &r { items.len() } else { 1 };
                batch.push(r);
            }
            if batch.len() >= crate::v1::TEXT_BATCH_ROWS || leaves >= crate::v1::TEXT_BATCH_LEAVES {
                return Some(batch);
            }
        }
        (!batch.is_empty()).then_some(batch)
    }
}

pub(crate) async fn send(st: &AppState, c: &Caller, req: IngestRequest) -> R<crate::AuthedResponse> {
    st.authed().oneshot(AuthedRequest { token: Some(c.token.clone()), cred: Some(c.cred.clone()), req }).await.map_err(|e| api_err(ApiError::from_box(e)))
}

pub(crate) async fn read(st: &AppState, req: ReadRequest) -> Option<ReadResponse> {
    st.read.clone().oneshot(req).await.ok()
}

pub(crate) fn exists(st: &AppState, id: &str) -> bool {
    st.read.snapshot().runs.contains_key(id)
}

/// A run's history length, and its last `tail` rows as W&B lines (`_step`,
/// `_runtime`, finite values); only those rows are built.
async fn history_tail(st: &AppState, id: &str, tail: usize) -> (usize, Vec<Value>) {
    let Some(ReadResponse::History(b)) = read(st, ReadRequest::History { run: id.to_string(), keys: vec![], range: 0..u64::MAX, stride: 1 }).await else { return (0, vec![]) };
    let n = b.steps.len();
    let rows = (n.saturating_sub(tail)..n)
        .map(|i| {
            let mut m = Map::new();
            m.insert("_step".into(), json!(b.steps[i]));
            if b.t[i].is_finite() {
                m.insert("_runtime".into(), json!(b.t[i]));
            }
            for (k, col) in &b.columns {
                if col[i].is_finite() {
                    m.insert(k.clone(), json!(col[i]));
                }
            }
            Value::Object(m)
        })
        .collect();
    (n, rows)
}

/// What the run's `config.json` says: (config, meta.extra).
async fn stored(st: &AppState, id: &str) -> (Value, Value) {
    match read(st, ReadRequest::Config(id.to_string())).await {
        Some(ReadResponse::Config(v)) => (v.get("config").cloned().unwrap_or(json!({})), v.pointer("/meta/extra").cloned().unwrap_or(json!({}))),
        _ => (json!({}), json!({})),
    }
}

pub(crate) fn project_json(proj: &str, entity: &str) -> Value {
    json!({ "id": b64id("Project", proj), "name": proj, "entity": { "id": b64id("Entity", entity), "name": entity } })
}

async fn bucket(st: &AppState, id: &str, proj: &str, entity: &str, resume: bool) -> Value {
    let (config, extra) = stored(st, id).await;
    let name = id.rsplit('/').next().unwrap_or(id);
    let (lines, rows) = history_tail(st, id, if resume { RESUME_TAIL } else { 0 }).await;
    let mut b = json!({
        "id": b64id("Run", id), "name": name, "displayName": extra.get("display_name").cloned().unwrap_or(json!(name)),
        "description": extra.get("notes").cloned().unwrap_or(Value::Null), "config": wrap_config(&config), "sweepName": null,
        "project": project_json(proj, entity), "historyLineCount": lines,
    });
    if resume {
        let summary = match read(st, ReadRequest::Summary(id.to_string())).await {
            Some(ReadResponse::Summary(Some(s))) => s.get("summary").cloned().unwrap_or(json!({})),
            _ => json!({}),
        };
        let mut tail: Vec<String> = rows.iter().map(Value::to_string).collect();
        // a step holding only arrays (a histogram, an image) is a logged step
        // too: the SDK resumes after the last `_step` it sees
        let last_row = rows.last().and_then(|r| r["_step"].as_u64());
        let dir = st.read.snapshot().runs.get(id).map(|c| c.dir.clone());
        if let Some(last) = dir.and_then(|d| crate::state::last_logged_step(&d)).filter(|l| last_row.is_none_or(|r| *l > r)) {
            tail.push(json!({ "_step": last }).to_string());
        }
        b["summaryMetrics"] = json!(summary.to_string());
        b["logLineCount"] = json!(0);
        b["eventsLineCount"] = json!(0);
        b["historyTail"] = json!(json!(tail).to_string());
        b["eventsTail"] = json!("[]");
        b["tags"] = extra.get("tags").cloned().unwrap_or(json!([]));
        b["notes"] = extra.get("notes").cloned().unwrap_or(Value::Null);
        b["wandbConfig"] = json!(json!({ "t": null }).to_string());
    }
    b
}

/// `meta.extra` fields an UpsertBucket sets (only the non-null ones).
fn meta_patch(v: &Value, proj: &str) -> Map<String, Value> {
    let mut m = Map::new();
    for (var, key) in [("displayName", "display_name"), ("groupName", "group"), ("notes", "notes"), ("jobType", "job_type"), ("sweep", "sweep_id"), ("program", "program")] {
        if let Some(s) = str_var(v, var) {
            m.insert(key.into(), json!(s));
        }
    }
    if !m.contains_key("notes") {
        if let Some(d) = str_var(v, "description") {
            m.insert("notes".into(), json!(d));
        }
    }
    if let Some(t) = v.get("tags").and_then(Value::as_array) {
        m.insert("tags".into(), json!(t.iter().filter_map(Value::as_str).collect::<Vec<_>>()));
    }
    // the entity echoed back is the project; only a real one is worth keeping
    if let Some(e) = str_var(v, "entity").filter(|e| !e.is_empty() && *e != proj) {
        m.insert("entity".into(), json!(e));
    }
    m
}

/// W&B's `define_metric` definitions (config `_wandb.m`, proto field
/// numbers: 1 name, 2 glob, 4 step metric, 5 its 1-based index in the list,
/// 7 summaries) in readable form.
pub fn metric_defs(raw_config: &Value) -> Option<Value> {
    let m = raw_config.pointer("/_wandb/value/m")?.as_array()?;
    let name = |d: &Value| d.get("1").or_else(|| d.get("2")).and_then(Value::as_str).map(String::from);
    let out: Vec<Value> = m
        .iter()
        .map(|d| {
            let mut o = Map::new();
            match (d.get("1").and_then(Value::as_str), d.get("2").and_then(Value::as_str)) {
                (Some(n), _) => o.insert("name".into(), json!(n)),
                (None, Some(g)) => o.insert("glob".into(), json!(g)),
                _ => None,
            };
            let step = d.get("4").and_then(Value::as_str).map(String::from).or_else(|| d.get("5").and_then(Value::as_u64).and_then(|i| m.get((i as usize).checked_sub(1)?)).and_then(name));
            if let Some(sm) = step {
                o.insert("step_metric".into(), json!(sm));
            }
            let summ: Vec<Value> = d.get("7").and_then(Value::as_array).map(|a| a.iter().map(|x| match x.as_u64() {
                Some(1) => json!("min"),
                Some(2) => json!("max"),
                Some(3) => json!("mean"),
                Some(4) => json!("best"),
                Some(5) => json!("last"),
                Some(6) => json!("none"),
                _ => x.clone(),
            }).collect()).unwrap_or_default();
            if !summ.is_empty() {
                o.insert("summary".into(), json!(summ));
            }
            Value::Object(o)
        })
        .collect();
    (!out.is_empty()).then_some(Value::Array(out))
}

fn entity_of(v: &Value, key: &str, proj: &str) -> String {
    str_var(v, key).filter(|e| !e.is_empty()).map(seg).unwrap_or_else(|| proj.to_string())
}

async fn upsert_bucket(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let name = match str_var(v, "name").filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None => crate::v1::auto_name(modgrad_obs::now_unix(), &crate::v1::suffix()),
    };
    let (proj, id) = run_id(st, c, str_var(v, "project"), &name)?;
    let raw = str_var(v, "config").and_then(lenient);
    let config = raw.as_ref().map(unwrap_config);
    let mut patch = meta_patch(v, &proj);
    if let Some(defs) = raw.as_ref().and_then(metric_defs) {
        patch.insert("define_metric".into(), defs);
    }
    if !exists(st, &id) {
        patch.insert("source".into(), json!("wandb"));
        if let Some(h) = str_var(v, "host").filter(|_| keep_hostnames()) {
            patch.insert("hostname".into(), json!(h));
        }
        if let Some(g) = str_var(v, "commit") {
            patch.insert("git".into(), json!(g));
        }
        let config = Value::Object(config.unwrap_or_default());
        send(st, c, IngestRequest::CreateRun { name: id.clone(), project: Some(proj.clone()), config, meta: Some(Value::Object(patch)) }).await?;
    } else {
        if let Some(cfg) = config.filter(|c| !c.is_empty()) {
            send(st, c, IngestRequest::Config { run: id.clone(), config: Value::Object(cfg) }).await?;
        }
        if !patch.is_empty() {
            send(st, c, IngestRequest::Meta { run: id.clone(), extra: Value::Object(patch) }).await?;
        }
    }
    if let Some(s) = str_var(v, "summaryMetrics").and_then(lenient).map(|s| clean_summary(&s)).filter(|s| !s.is_empty()) {
        send(st, c, IngestRequest::Summary { run: id.clone(), summary: Value::Object(s) }).await?;
    }
    let entity = entity_of(v, "entity", &proj);
    Ok(json!({ "upsertBucket": { "bucket": bucket(st, &id, &proj, &entity, false).await, "inserted": true } }))
}

async fn resume_status(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let name = str_var(v, "name").ok_or_else(|| gql_err(StatusCode::BAD_REQUEST, "RunResumeStatus needs name"))?;
    let (proj, id) = run_id(st, c, str_var(v, "project"), name)?;
    let entity = entity_of(v, "entity", &proj);
    let mut model = project_json(&proj, &entity);
    model["bucket"] = if exists(st, &id) { bucket(st, &id, &proj, &entity, true).await } else { Value::Null };
    Ok(json!({ "model": model }))
}

/// `wandb.alert(...)`: an `alert[<severity>] <title>: <text>` event (the
/// Python client's form); nothing is sent anywhere.
async fn alert(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let name = str_var(v, "runName").ok_or_else(|| gql_err(StatusCode::BAD_REQUEST, "NotifyScriptableRunAlert needs runName"))?;
    let (_, id) = run_id(st, c, str_var(v, "projectName"), name)?;
    let (title, text) = (str_var(v, "title").unwrap_or(""), str_var(v, "text").unwrap_or(""));
    let ev: String = format!("alert[{}] {title}{}", str_var(v, "severity").unwrap_or("INFO"), if text.is_empty() { String::new() } else { format!(": {text}") }).chars().take(MAX_TEXT).collect();
    send(st, c, IngestRequest::Rows { run: id, records: vec![Record::Event { step: AUTO_STEP, t: None, text: ev }] }).await?;
    Ok(json!({ "notifyScriptableRunAlert": { "success": true } }))
}

async fn create_run_files(st: &AppState, c: &Caller, v: &Value, base: &str) -> R<Value> {
    let name = str_var(v, "run").ok_or_else(|| gql_err(StatusCode::BAD_REQUEST, "CreateRunFiles needs run"))?;
    let (_, id) = run_id(st, c, str_var(v, "project"), name)?;
    if !exists(st, &id) {
        return Err(gql_err(StatusCode::NOT_FOUND, format!("modgrad-obs: no run {id:?}")));
    }
    let files: Vec<Value> = v
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).filter_map(|f| clean_path(f).ok()).map(|f| json!({ "name": f, "uploadUrl": signed_url(base, &id, &f) })).collect())
        .unwrap_or_default();
    Ok(json!({ "createRunFiles": { "runID": b64id("Run", &id), "uploadHeaders": [], "files": files } }))
}

// ------------------------------------------------------------- artifacts

/// An artifact's opaque id carries what later calls need: (run, collection,
/// type, digest). Decoding it is never trusted alone: the run is checked
/// against the caller's token on every call.
fn artifact_id(run: &str, coll: &str, ty: &str, digest: &str, step: Option<u64>) -> String {
    let step = step.map_or(String::new(), |s| s.to_string());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!([run, coll, ty, digest, step]).to_string())
}

struct Art {
    run: String,
    coll: String,
    ty: String,
    digest: String,
    /// The history step it was logged at (`""` = unknown).
    step: String,
}

impl Art {
    fn dir(&self) -> String {
        format!("artifacts/{}/{}", seg(&self.coll), seg(&self.digest.chars().take(16).collect::<String>()))
    }
}

fn art_of(st: &AppState, c: &Caller, id: Option<&str>) -> R<Art> {
    let bad = || gql_err(StatusCode::BAD_REQUEST, "modgrad-obs: unknown artifact id");
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id.filter(|i| i.len() <= 4096).ok_or_else(bad)?).map_err(|_| bad())?;
    let v: Vec<String> = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let [run, coll, ty, digest, step]: [String; 5] = v.try_into().map_err(|_| bad())?;
    st.auth.check(&run, &c.cred).map_err(|_| gql_err(StatusCode::FORBIDDEN, "modgrad-obs: this token may not write that artifact's run"))?;
    if !exists(st, &run) {
        return Err(bad());
    }
    Ok(Art { run, coll, ty, digest, step })
}

async fn create_artifact(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let i = v.get("input").cloned().unwrap_or(Value::Null);
    let run = str_var(&i, "runName").ok_or_else(|| gql_err(StatusCode::BAD_REQUEST, "modgrad-obs: artifacts are stored with a run; log it from inside a run"))?;
    let (_, id) = run_id(st, c, str_var(&i, "projectName"), run)?;
    if !exists(st, &id) {
        return Err(gql_err(StatusCode::NOT_FOUND, format!("modgrad-obs: no run {id:?}")));
    }
    // the version record holds the description and metadata: capped, and counted
    let rec = json!({ "description": i.get("description"), "metadata": i.get("metadata"), "aliases": i.get("aliases") });
    // the version record and its directory: at least a block (review r5)
    let n = crate::quota::check_merge("artifact description and metadata", &rec).map_err(quota_err)?.max(crate::files::MIN_FILE_CHARGE as usize);
    let project = crate::account::project_of(&id).to_string();
    st.auth.quota.check(&st.auth, &project, n as u64, false, 0).map_err(quota_err)?;
    st.auth.quota.note(&project, n as u64);
    let coll = str_var(&i, "artifactCollectionName").unwrap_or("artifact");
    let (ty, digest) = (str_var(&i, "artifactTypeName").unwrap_or("unspecified"), str_var(&i, "digest").unwrap_or("nodigest"));
    let aid = artifact_id(&id, coll, ty, digest, i.get("historyStep").and_then(Value::as_u64));
    // the version's record, beside its files (crate::wandb_artifacts)
    let rel = Art { run: id.clone(), coll: coll.into(), ty: ty.into(), digest: digest.into(), step: String::new() }.dir();
    let dir = st.read.snapshot().runs.get(&id).map(|c| c.dir.clone()).ok_or_else(|| gql_err(StatusCode::NOT_FOUND, "modgrad-obs: no such run"))?;
    let (id2, i2) = (id.clone(), i.clone());
    tokio::task::spawn_blocking(move || crate::wandb_artifacts::record_pending(&dir, &rel, &id2, &i2))
        .await
        .map_err(|e| gql_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| gql_err(StatusCode::INTERNAL_SERVER_ERROR, format!("modgrad-obs: cannot record the artifact: {e}")))?;
    Ok(json!({ "createArtifact": { "artifact": { "id": aid, "state": "PENDING", "artifactSequence": { "id": b64id("Sequence", &format!("{id}/{coll}")), "latestArtifact": null } } } }))
}

async fn artifact_manifest(st: &AppState, c: &Caller, v: &Value, base: &str, op: &str) -> R<Value> {
    let a = art_of(st, c, str_var(v, "artifactID"))?;
    let name = clean_path(str_var(v, "name").unwrap_or("wandb_manifest.json")).map_err(|e| gql_err(StatusCode::BAD_REQUEST, e))?;
    let path = format!("{}/{name}", a.dir());
    let mut file = json!({ "id": b64id("File", &path) });
    if v.get("includeUpload").and_then(Value::as_bool).unwrap_or(true) {
        file["uploadUrl"] = json!(signed_url(base, &a.run, &path));
        file["uploadHeaders"] = json!([]);
    }
    let key = if op == "UpdateArtifactManifest" { "updateArtifactManifest" } else { "createArtifactManifest" };
    Ok(json!({ key: { "artifactManifest": { "id": b64id("Manifest", &path), "file": file } } }))
}

async fn create_artifact_files(st: &AppState, c: &Caller, v: &Value, base: &str) -> R<Value> {
    let files = v.pointer("/input/artifactFiles").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut edges = Vec::new();
    for f in &files {
        let a = art_of(st, c, str_var(f, "artifactID"))?;
        let name = clean_path(str_var(f, "name").unwrap_or("")).map_err(|e| gql_err(StatusCode::BAD_REQUEST, e))?;
        let path = format!("{}/{name}", a.dir());
        edges.push(json!({ "node": {
            "id": b64id("File", &path), "name": name, "displayName": name, "storagePath": path,
            "uploadUrl": signed_url(base, &a.run, &path), "uploadHeaders": [], "uploadMultipartUrls": null,
            "artifact": { "id": str_var(f, "artifactID") },
        } }));
    }
    Ok(json!({ "createArtifactFiles": { "files": { "edges": edges } } }))
}

async fn commit_artifact(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let aid = str_var(v, "artifactID");
    let a = art_of(st, c, aid)?;
    let proj = crate::account::project_of(&a.run).to_string();
    let dir = st.read.snapshot().runs.get(&a.run).map(|c| c.dir.clone()).ok_or_else(|| gql_err(StatusCode::NOT_FOUND, "modgrad-obs: no such run"))?;
    let (snap, c2, rel, p2) = (st.read.snapshot(), Caller { cred: c.cred.clone(), token: String::new() }, a.dir(), proj.clone());
    let version = tokio::task::spawn_blocking(move || crate::wandb_artifacts::commit(&snap, &c2, &p2, &dir, &rel))
        .await
        .map_err(|e| gql_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| gql_err(StatusCode::BAD_REQUEST, format!("modgrad-obs: {e}")))?;
    let text = format!("artifact log {proj}/{}:v{version} type={} digest={} files={}", a.coll, a.ty, a.digest.chars().take(12).collect::<String>(), a.dir());
    send(st, c, IngestRequest::Rows { run: a.run.clone(), records: vec![Record::Event { step: a.step.parse().unwrap_or(AUTO_STEP), t: None, text }] }).await?;
    Ok(json!({ "commitArtifact": { "artifact": { "id": aid, "digest": a.digest } } }))
}

// ------------------------------------------------------------- handlers

/// The operation's name: `operationName`, else the first `query X` / `mutation X`.
fn op_name(q: &Value) -> String {
    if let Some(n) = q.get("operationName").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    let text = q.get("query").and_then(Value::as_str).unwrap_or("");
    for kw in ["query", "mutation"] {
        let mut from = 0;
        while let Some(i) = text[from..].find(kw).map(|i| i + from) {
            let before_ok = i == 0 || !text.as_bytes()[i - 1].is_ascii_alphanumeric();
            let rest = &text[i + kw.len()..];
            let name: String = rest.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if before_ok && rest.starts_with(char::is_whitespace) && !name.is_empty() {
                return name;
            }
            from = i + kw.len();
        }
    }
    String::new()
}

async fn graphql(AxState(st): AxState<AppState>, h: HeaderMap, body: Bytes) -> Response {
    let c = match caller(&st, &h) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (b, _permit) = match body_of(&h, &body, MAX_GQL).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    // the tree is built under the limits and a reservation, whatever the body's size (review r16:
    // below 1 MiB it was an unbudgeted `Value`)
    let _parse = match crate::bounded::reserve(b.len(), &crate::bounded::Limits::GRAPHQL).await {
        Ok(r) => r,
        Err(_) => return gql_err(StatusCode::SERVICE_UNAVAILABLE, "modgrad-obs: busy parsing request bodies; retry after a short backoff"),
    };
    let q = match crate::bounded::parse_one(&b, &crate::bounded::Limits::GRAPHQL) {
        Ok(q) => q,
        Err(crate::bounded::ParseError::Limit(r)) => return gql_err(StatusCode::PAYLOAD_TOO_LARGE, format!("modgrad-obs: {r}")),
        Err(_) => return gql_err(StatusCode::BAD_REQUEST, "the body is not a GraphQL JSON request"),
    };
    let op = op_name(&q);
    let v = q.get("variables").cloned().filter(Value::is_object).unwrap_or(json!({}));
    let base = st.base_url(&h);
    let me = token_project(&c.cred);
    let query = q.get("query").and_then(Value::as_str).unwrap_or("");
    // the operation and its size, not its variables (whole configs, notes)
    tracing::debug!(op = %op, var_bytes = v.to_string().len(), "wandb: GraphQL");
    let data: R<Value> = match op.as_str() {
        "Viewer" => Ok(json!({ "viewer": { "id": b64id("User", &me), "entity": me, "username": me, "email": null, "flags": "{}", "teams": { "edges": [] } } })),
        "GetDefaultEntity" => Ok(json!({ "viewer": { "id": b64id("User", &me), "entity": me } })),
        "ServerFeaturesQuery" => Ok(json!({ "serverInfo": { "features": [] } })),
        "OrganizationCoreWeaveOrganizationID" => Ok(json!({ "entity": { "organization": null } })),
        "ArtifactType" => Ok(json!({ "project": { "artifact": null } })),
        "UpsertBucket" => upsert_bucket(&st, &c, &v).await,
        "RunResumeStatus" => resume_status(&st, &c, &v).await,
        "NotifyScriptableRunAlert" => alert(&st, &c, &v).await,
        "CreateRunFiles" => create_run_files(&st, &c, &v, &base).await,
        "CreateArtifact" => create_artifact(&st, &c, &v).await,
        "CreateArtifactManifest" | "UpdateArtifactManifest" => artifact_manifest(&st, &c, &v, &base, &op).await,
        "CreateArtifactFiles" => create_artifact_files(&st, &c, &v, &base).await,
        "CommitArtifact" => commit_artifact(&st, &c, &v).await,
        other => {
            let d = match crate::wandb_read::dispatch(&st, &c, other, &v, query, &base).await {
                Some(d) => Some(d),
                None => match crate::wandb_artifacts::dispatch(&st, &c, other, &v, &base).await {
                    Some(d) => Some(d),
                    None => crate::wandb_sweep::dispatch(&st, &c, other, &v).await,
                },
            };
            match d {
                Some(d) => d,
                None => {
                    let shown: String = query.chars().take(400).collect();
                    tracing::info!(op = other, query = %shown, "wandb: unsupported GraphQL operation");
                    return gql_err(StatusCode::OK, format!("modgrad-obs: the W&B operation {other:?} is not supported by this server"));
                }
            }
        }
    };
    match data {
        Ok(d) => axum::Json(json!({ "data": d })).into_response(),
        Err(r) => r,
    }
}

async fn file_stream(AxState(st): AxState<AppState>, Path((_entity, project, run)): Path<(String, String, String)>, h: HeaderMap, body: Bytes) -> Response {
    let res: R<Response> = async {
        let c = caller(&st, &h)?;
        let (b, _permit) = body_of(&h, &body, MAX_STREAM).await?;
        // its lines are copied out as strings: reserve for them (review r16)
        let _parse = crate::bounded::reserve(b.len(), &crate::bounded::Limits::LOG).await.map_err(|_| gql_err(StatusCode::SERVICE_UNAVAILABLE, "modgrad-obs: busy parsing request bodies; retry after a short backoff"))?;
        let (_, id) = run_id(&st, &c, Some(&project), &run)?;
        let q: StreamBody = serde_json::from_slice(&b).map_err(|e| {
            if e.to_string().contains(LINE_CAP_MSG) {
                gql_err(StatusCode::PAYLOAD_TOO_LARGE, format!("modgrad-obs: a file_stream file carries at most {MAX_STREAM_LINES} lines per push; send smaller pushes"))
            } else {
                gql_err(StatusCode::BAD_REQUEST, "file_stream: the body is not a file_stream JSON object (files: {name: {offset, content: [lines]}})")
            }
        })?;
        drop(b);
        let lines = |f: &str| -> &[String] { q.files.get(f).map_or(&[], |x| x.content.as_slice()) };
        // history lines become records lazily and are stored in batches, in order: a line that
        // expands (a wide object) or many tiny ones never hold more than a batch of records (review r18)
        for records in HistoryBatches::new(lines("wandb-history.jsonl")) {
            send(&st, &c, IngestRequest::Rows { run: id.clone(), records }).await?;
        }
        if let Some(s) = lines("wandb-summary.json").last().and_then(|l| lenient(l)).map(|s| clean_summary(&s)).filter(|s| !s.is_empty()) {
            send(&st, &c, IngestRequest::Summary { run: id.clone(), summary: Value::Object(s) }).await?;
        }
        if q.complete == Some(true) {
            let summary = match q.exitcode {
                Some(code) => json!({ "exit_code": code }),
                None => Value::Null,
            };
            send(&st, &c, IngestRequest::Finish { run: id.clone(), summary }).await?;
        }
        Ok(axum::Json(json!({ "exitcode": null, "limits": {} })).into_response())
    }
    .await;
    res.unwrap_or_else(|r| r)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/graphql", post(graphql.layer(DefaultBodyLimit::max(MAX_GQL))))
        .route("/files/:entity/:project/:run/file_stream", post(file_stream.layer(DefaultBodyLimit::max(MAX_STREAM))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gz(n: usize) -> (HeaderMap, Bytes) {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&vec![b' '; n]).unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        (h, Bytes::from(e.finish().unwrap()))
    }

    /// Review r15: a gzip body that inflates past `BIG_BODY` holds the parse permit, a small one does not,
    /// and one past the limit is refused having inflated at most the limit.
    #[tokio::test]
    async fn gzip_bodies_take_the_parse_permit_when_they_inflate_big() {
        let (h, b) = gz(1000);
        let (out, permit) = body_of(&h, &b, MAX_STREAM).await.unwrap();
        assert_eq!((out.len(), permit.is_none()), (1000, true));
        let (h, b) = gz(4 << 20);
        assert!(b.len() < 100 << 10, "the bomb is small on the wire");
        let (out, permit) = body_of(&h, &b, MAX_STREAM).await.unwrap();
        assert_eq!((out.len(), permit.is_some()), (4 << 20, true));
        drop(permit);
        let (h, b) = gz(MAX_STREAM + 1000);
        assert_eq!(body_of(&h, &b, MAX_STREAM).await.unwrap_err().status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(BIG_PARSE.available_permits(), 2);
    }

    /// Review r19: a refusal the W&B user can act on says why; server errors stay generic.
    #[test]
    fn refusals_say_why() {
        let body = |r: Response| async move {
            let b = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
            serde_json::from_slice::<Value>(&b).unwrap()["errors"][0]["message"].as_str().unwrap().to_string()
        };
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let cap = api_err(ApiError::Ingest(crate::error::IngestError::State(crate::error::StateError::Obs("a run has at most 4096 distinct metric and array keys".into()))));
        assert_eq!(cap.status(), StatusCode::BAD_REQUEST);
        assert!(rt.block_on(body(cap)).contains("at most 4096 distinct"));
        let io = api_err(ApiError::Ingest(crate::error::IngestError::State(crate::error::StateError::Io(std::sync::Arc::new(std::io::Error::other("/var/lib/secret/path"))))));
        let m = rt.block_on(body(io));
        assert!(!m.contains("/var/lib"), "{m}");
    }

    /// Review r18 (R18-01): history lines become records a batch at a time, in order, and a body of
    /// many lines past the cap is refused while it is read.
    #[test]
    fn history_lines_are_batched_and_capped() {
        let lines: Vec<String> = (0..3 * crate::v1::TEXT_BATCH_ROWS + 5).map(|i| format!(r#"{{"_step":{i},"a":0}}"#)).collect();
        let batches: Vec<Vec<Record>> = HistoryBatches::new(&lines).collect();
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), vec![crate::v1::TEXT_BATCH_ROWS, crate::v1::TEXT_BATCH_ROWS, crate::v1::TEXT_BATCH_ROWS, 5]);
        let steps: Vec<u64> = batches.iter().flatten().map(|r| if let Record::Log { step, .. } = r { *step } else { u64::MAX }).collect();
        assert!(steps.iter().copied().eq(0..lines.len() as u64), "rows keep their order");
        // wide lines: a batch closes on values, so it holds at most one line past the mark
        let wide = format!("{{{}}}", (0..9999).map(|i| format!(r#""k{i}":0"#)).collect::<Vec<_>>().join(","));
        let wl = vec![wide; 20];
        let n: Vec<usize> = HistoryBatches::new(&wl).map(|b| b.iter().map(|r| if let Record::Log { items, .. } = r { items.len() } else { 1 }).sum()).collect();
        assert!(n.iter().all(|&v| v < crate::v1::TEXT_BATCH_LEAVES + 9999), "{n:?}");
        assert!(n.len() > 1);
        assert!(HistoryBatches::new(&[]).next().is_none());
        // the cap
        let body = |k: usize| format!(r#"{{"files":{{"wandb-history.jsonl":{{"offset":0,"content":[{}]}},"output.log":{{"content":[1,2]}}}},"complete":true}}"#, vec![r#""{}""#; k].join(","));
        assert_eq!(serde_json::from_str::<StreamBody>(&body(MAX_STREAM_LINES)).unwrap().files["wandb-history.jsonl"].content.len(), MAX_STREAM_LINES);
        let e = serde_json::from_str::<StreamBody>(&body(MAX_STREAM_LINES + 1)).unwrap_err();
        assert!(e.to_string().contains(LINE_CAP_MSG), "{e}");
    }

    #[test]
    fn config_and_summary() {
        let c = unwrap_config(&json!({"lr": {"value": 0.1, "desc": null}, "_wandb": {"value": {"t": 1}}, "raw": 3}));
        assert_eq!(Value::Object(c), json!({"lr": 0.1, "raw": 3}));
        let s = clean_summary(&json!({"_step": 5, "_wandb": {"runtime": 0}, "loss": 0.2, "img": {"_type": "image-file"}, "val": {"min": 0.3}}));
        assert_eq!(Value::Object(s), json!({"loss": 0.2, "val": {"min": 0.3}}));
    }

    #[test]
    fn history_lines() {
        let r = history_records(r#"{"_step":5,"_runtime":0.12,"_timestamp":1.7e9,"h":{"_type":"histogram","values":[1,2],"bins":[0,1,2]},"img":{"_type":"image-file","path":"x"},"a":{"b":1},"n":NaN,"s":"text"}"#);
        assert!(matches!(&r[1], Record::Event { step: 5, text, .. } if text == r#"media img {"_type":"image-file","path":"x"}"#), "media references become events");
        assert!(matches!(&r[2], Record::Event { step: 5, text, .. } if text == "s: text"), "strings become events");
        let Record::Log { step, t, items } = r[0].clone() else { panic!() };
        assert_eq!((step, t), (5, Some(0.12)));
        let keys: Vec<&str> = items.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["a/b", "h", "n"]);
        assert!(matches!(&items[1].1, Item::Histogram(h) if h.edges == vec![0.0, 1.0, 2.0]));
        assert!(matches!(history_records(r#"{"_step":6,"tbl":{"_type":"table-file"}}"#).as_slice(), [Record::Event { .. }]), "media-only rows are not metric rows");
        assert!(history_records(r#"{"_step":1,"h":{"_type":"histogram","values":[1],"bins":[0,1,2]}}"#).is_empty(), "a malformed histogram is dropped, not sent");
        let p = history_records(r#"{"_step":0,"h":{"_type":"histogram","values":[1,2],"packedBins":{"min":0,"size":0.5,"count":2}}}"#).remove(0);
        assert!(matches!(p, Record::Log { ref items, .. } if matches!(&items[0].1, Item::Histogram(h) if h.edges == vec![0.0, 0.5, 1.0])));
    }

    #[test]
    fn define_metric() {
        let raw = json!({"_wandb": {"value": {"m": [{"1": "epoch", "6": [3], "7": []}, {"1": "val/loss", "7": [1]}, {"2": "val/*", "5": 1, "6": [1]}]}}});
        assert_eq!(metric_defs(&raw), Some(json!([{"name": "epoch"}, {"name": "val/loss", "summary": ["min"]}, {"glob": "val/*", "step_metric": "epoch"}])));
        assert_eq!(metric_defs(&json!({"lr": {"value": 1}})), None);
    }

    #[test]
    fn names() {
        assert_eq!(op_name(&json!({"query": "query ArtifactType($entity: String) { x }"})), "ArtifactType");
        assert_eq!(op_name(&json!({"query": "#graphql\n  query Runs($p: String!) {}"})), "Runs");
        assert_eq!(op_name(&json!({"operationName": "Viewer", "query": "query Other {}"})), "Viewer");
        assert_eq!(seg("my proj/../x"), "my-proj-..-x");
        assert_eq!(seg(".."), "-");
        assert_eq!(lenient(r#"{"a":NaN,"b":"NaN","c":-Infinity}"#), Some(json!({"a": null, "b": "NaN", "c": null})));
    }
}
