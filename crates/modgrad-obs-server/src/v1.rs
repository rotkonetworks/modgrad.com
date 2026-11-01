//! The v1 HTTP ingest API: plain JSON, curl-friendly, forgiving,
//! authenticated. `GET /api/v1` serves [`API_TEXT`], the reference that
//! humans and agents read.
//!
//! Translation from request bodies to [`IngestRequest`]s is pure
//! ([`parse_log`], [`parse_text`], [`row_record`]); handlers only call it
//! and the services, so another transport (HTTP/3, MCP, SSH) reuses it.

use crate::auth::{ANON_PREFIX, Auth, AuthedRequest, AuthedResponse};
use crate::bounded::{self, Limits, ParseError};
use crate::http::{ApiError, AppState, parse_item};
use crate::ingest::IngestRequest;
use crate::state::{AUTO_STEP, Record};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State as AxState};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use modgrad_obs::Item;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use tower::ServiceExt;

type ApiResult = Result<Response, ApiError>;

/// The API reference, served as text/plain at `GET /api/v1`.
pub const API_TEXT: &str = include_str!("v1_api.txt");

/// A corrected example for log-shaped errors.
pub const EX_LOG: &str = r#"curl -X POST "$OBS/api/v1/runs/my-run/log" -H "Authorization: Bearer $MODGRAD_TOKEN" -d '{"step": 1, "loss": 0.52, "acc": "71.5%"}'"#;
pub const EX_TOKEN: &str = r#"curl -X POST "$OBS/api/v1/projects"   # -> {"token": "obsp_..."}; then send -H "Authorization: Bearer obsp_...""#;
pub const EX_TEXT: &str = r#"python train.py 2>&1 | curl -X POST "$OBS/api/v1/runs/my-run/text" -H "Authorization: Bearer $MODGRAD_TOKEN" --data-binary @-"#;
pub const EX_SAMPLES: &str = r#"curl -X POST "$OBS/api/v1/runs/my-run/samples" -H "Authorization: Bearer $MODGRAD_TOKEN" -d '{"step": 100, "key": "eval/gsm8k", "prompt": "2+2=", "completion": "4", "reward": 1.0}'"#;
pub const EX_BOARD: &str = r#"curl -X PUT "$OBS/api/v1/boards/my-board" -H "Authorization: Bearer $MODGRAD_TOKEN" -d '{"title": "loss", "panels": [{"query": "loss{run=~\"my-run\"}", "metric": "loss", "runs": ["my-run"]}]}'"#;
pub const EX_CREATE: &str = r#"curl -X POST "$OBS/api/v1/runs" -H "Authorization: Bearer $MODGRAD_TOKEN" -d '{"name": "my-run", "config": {"lr": 0.0003}}'"#;

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::Teach { status: StatusCode::BAD_REQUEST, error: m.into(), example: EX_LOG }
}

/// Everything one `log` body asks for, applied in this order: config,
/// records (rows then events), summary, finish.
#[derive(Debug, Clone, PartialEq)]
pub struct LogBody {
    pub config: Option<Value>,
    pub records: Vec<Record>,
    pub rows: usize,
    pub events: usize,
    pub summary: Option<Value>,
    /// `Some(summary)` to finish (summary may be `Null`).
    pub finish: Option<Value>,
    /// Keys whose values could not be read as numbers (dropped, reported).
    pub ignored: Vec<String>,
}

const ENVELOPE: [&str; 5] = ["rows", "events", "config", "summary", "finish"];

/// Parse a body: one JSON value, else NDJSON (one value per line), under [`Limits::LOG`].
pub fn parse_body(b: &[u8]) -> Result<Value, ApiError> {
    parse_body_with(b, &Limits::LOG)
}

/// [`parse_body`] under `lim`: the first limit the body passes ends the parse with a 413 (review
/// r16: a body of 131k tiny rows inflated to ~150 MB as a `Value`; see [`crate::bounded`]).
pub fn parse_body_with(b: &[u8], lim: &Limits) -> Result<Value, ApiError> {
    bounded::parse_limited(b, lim).map_err(|e| match e {
        ParseError::Limit(r) => ApiError::Teach { status: StatusCode::PAYLOAD_TOO_LARGE, error: r.to_string(), example: EX_LOG },
        ParseError::NotUtf8 => bad("the body is not UTF-8 text"),
        ParseError::Syntax(m) => bad(format!("the body is neither one JSON value nor NDJSON ({m}); for raw log text use POST /api/v1/runs/<id>/text")),
    })
}

impl From<bounded::Busy> for ApiError {
    fn from(_: bounded::Busy) -> ApiError {
        ApiError::Teach { status: StatusCode::SERVICE_UNAVAILABLE, error: "the server is parsing as many request bodies as it can; retry after a short backoff".into(), example: EX_LOG }
    }
}

/// The largest body the native POST routes read (the old `Bytes` default).
pub const MAX_BODY: usize = 2 << 20;
/// Bodies of `POST /api/v1/projects` are `{"name": ...}` and nothing else.
pub const MAX_PROJECT_BODY: usize = 4 << 10;

/// Read a request body, at most `limit` bytes, once the caller has been authorised (review r16:
/// the `Bytes` extractor read and the handler parsed before any credential was looked at).
/// A longer `Content-Length` is refused without reading.
pub(crate) async fn read_body(h: &HeaderMap, body: Body, limit: usize) -> Result<Bytes, ApiError> {
    let too_big = || ApiError::Teach { status: StatusCode::PAYLOAD_TOO_LARGE, error: format!("the body is at most {} KiB here", limit >> 10), example: EX_LOG };
    if crate::upload::content_length(h).ok().flatten().is_some_and(|n| n > limit as u64) {
        return Err(too_big());
    }
    axum::body::to_bytes(body, limit).await.map_err(|e| if e.to_string().contains("length limit") { too_big() } else { bad("the request body ended early or could not be read") })
}

/// What a write to run `run` needs from the headers and the path alone: a live token that may
/// write there. Checked before the body is read, so a caller without one never makes the server
/// buffer or parse anything (review r16, R16-01). `Authed` checks again with the same answer.
pub(crate) fn preauth(st: &AppState, token: &Option<String>, run: &str) -> Result<(), ApiError> {
    let cred = st.auth.cred(token.as_deref()).map_err(ApiError::Auth)?;
    let id = Auth::resolve(run, &cred);
    st.auth.check(&id, &cred).map_err(ApiError::Auth)?;
    if !crate::state::valid_run_name(&id) {
        return Err(ApiError::from_box(Box::new(crate::error::StateError::InvalidRunName(id))));
    }
    Ok(())
}

/// A forgiving number: JSON numbers, bools (0/1), and strings like
/// `"3.4"`, `"7.5%"`, `"1e-3"`; `null`, `""`, `"nan"`, `"inf"` are gaps
/// (stored as null). `None` = not a number.
pub fn loose_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Null => Some(f64::NAN),
        Value::String(s) => {
            let t = s.trim().trim_end_matches('%').trim();
            match t.to_ascii_lowercase().as_str() {
                "" | "nan" | "inf" | "+inf" | "-inf" | "infinity" | "-infinity" | "none" | "null" => Some(f64::NAN),
                _ => t.parse::<f64>().ok().filter(|x| !x.is_nan() || t.eq_ignore_ascii_case("nan")),
            }
        }
        _ => None,
    }
}

fn loose_step(v: &Value) -> Result<u64, ApiError> {
    match loose_number(v) {
        Some(x) if x.is_finite() && x >= 0.0 && x.fract() == 0.0 && x < 9e15 => Ok(x as u64),
        _ => Err(bad(format!("step must be a non-negative integer (or left out to mean \"next\"), got {v}"))),
    }
}

/// Bytes in a flattened metric key (`a/b/c`). Each nested leaf copies its
/// prefix, so without a bound a long key over many leaves costs key x
/// leaves in memory for one row (review r8).
pub const MAX_KEY_LEN: usize = 256;
/// Leaves one row may flatten to.
pub const MAX_ROW_LEAVES: usize = 10_000;

/// Flatten `{"train": {"loss": 1}}` into `train/loss`; `{"histogram"}` and
/// `{"tensor"}` objects are items, not namespaces.
fn flatten_into(prefix: &str, v: &Value, depth: usize, items: &mut Vec<(String, Item)>, ignored: &mut Vec<String>) -> Result<(), ApiError> {
    if prefix.len() > MAX_KEY_LEN {
        return Err(bad(format!("a metric key is at most {MAX_KEY_LEN} bytes once flattened (a/b/c); got one of {} bytes", prefix.len())));
    }
    if items.len() + ignored.len() >= MAX_ROW_LEAVES {
        return Err(bad(format!("a row flattens to at most {MAX_ROW_LEAVES} values")));
    }
    match v {
        Value::Object(o) if o.contains_key("histogram") || o.contains_key("tensor") => items.push((prefix.to_string(), parse_item(v)?)),
        Value::Object(o) if depth < 4 => {
            for (k, x) in o {
                if prefix.len() + 1 + k.len() > MAX_KEY_LEN {
                    return Err(bad(format!("a metric key is at most {MAX_KEY_LEN} bytes once flattened (a/b/c)")));
                }
                flatten_into(&format!("{prefix}/{k}"), x, depth + 1, items, ignored)?;
            }
        }
        other => match loose_number(other) {
            Some(x) => items.push((prefix.to_string(), Item::Scalar(x))),
            None => ignored.push(prefix.to_string()),
        },
    }
    Ok(())
}

/// One row -> a `Log` record. `step` (or W&B's `_step`) is optional:
/// missing means "next" ([`AUTO_STEP`]). `t` is seconds since run start.
pub fn row_record(row: &Value, ignored: &mut Vec<String>) -> Result<Record, ApiError> {
    let o = row.as_object().ok_or_else(|| bad(format!("a row must be a JSON object like {{\"step\": 1, \"loss\": 0.5}}, got {row}")))?;
    let step = match o.get("step").or_else(|| o.get("_step")) {
        None | Some(Value::Null) => AUTO_STEP,
        Some(s) => loose_step(s)?,
    };
    let t = o.get("t").and_then(loose_number).filter(|x| x.is_finite());
    let mut items = Vec::new();
    let before = ignored.len();
    for (k, v) in o.iter().filter(|(k, _)| !matches!(k.as_str(), "step" | "_step" | "t" | "_timestamp" | "_runtime")) {
        flatten_into(k, v, 0, &mut items, ignored)?;
    }
    if items.is_empty() {
        let why = if ignored.len() > before { format!("none of its values are numbers ({})", ignored[before..].join(", ")) } else { "it has no metric keys".into() };
        return Err(bad(format!("row {row} has nothing to log: {why}")));
    }
    Ok(Record::Log { step, t, items })
}

fn event_record(e: &Value) -> Result<Record, ApiError> {
    let (step, text) = match e {
        Value::String(s) => (AUTO_STEP, s.clone()),
        Value::Object(o) => (
            match o.get("step") {
                None | Some(Value::Null) => AUTO_STEP,
                Some(s) => loose_step(s)?,
            },
            o.get("text").and_then(|t| t.as_str()).ok_or_else(|| bad("an event needs \"text\": {\"text\": \"checkpoint saved\", \"step\": 100}"))?.to_string(),
        ),
        other => return Err(bad(format!("an event is a string or {{\"step\"?, \"text\"}}, got {other}"))),
    };
    Ok(Record::Event { step, t: e.get("t").and_then(|t| t.as_f64()), text })
}

/// A `log` body -> what to do. Shapes: one row object, an array of rows
/// (or NDJSON), or an envelope with any of `rows`, `events`, `config`,
/// `summary`, `finish` (`true` or a summary object).
pub fn parse_log(body: &Value) -> Result<LogBody, ApiError> {
    let mut out = LogBody { config: None, records: Vec::new(), rows: 0, events: 0, summary: None, finish: None, ignored: Vec::new() };
    let is_env = |o: &Map<String, Value>| o.keys().any(|k| ENVELOPE.contains(&k.as_str())) && !o.contains_key("step");
    let (rows, env): (Vec<&Value>, Option<&Map<String, Value>>) = match body {
        Value::Array(a) => (a.iter().collect(), None),
        Value::Object(o) if is_env(o) => {
            if let Some(k) = o.keys().find(|k| !ENVELOPE.contains(&k.as_str())) {
                return Err(bad(format!("{k:?} is not an envelope key; an envelope has only rows, events, config, summary, finish. To log {k:?} as a metric put it in a row: {{\"rows\": [{{\"{k}\": 1.0}}]}}")));
            }
            let rows = match o.get("rows") {
                None | Some(Value::Null) => vec![],
                Some(Value::Array(a)) => a.iter().collect(),
                Some(r @ Value::Object(_)) => vec![r],
                Some(other) => return Err(bad(format!("rows must be an array of objects, got {other}"))),
            };
            (rows, Some(o))
        }
        Value::Object(_) => (vec![body], None),
        Value::Null => return Err(bad("the body is empty; send a row like {\"step\": 1, \"loss\": 0.5}")),
        other => return Err(bad(format!("expected a row like {{\"step\": 1, \"loss\": 0.5}}, an array of rows, or an envelope {{\"rows\": [...], \"finish\": true}}; got {other}"))),
    };
    for r in rows {
        out.records.push(row_record(r, &mut out.ignored)?);
        out.rows += 1;
    }
    let Some(env) = env else { return Ok(out) };
    match env.get("events") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => {
            for e in a {
                out.records.push(event_record(e)?);
                out.events += 1;
            }
        }
        Some(e) => {
            out.records.push(event_record(e)?);
            out.events += 1;
        }
    }
    for (k, slot) in [("config", &mut out.config), ("summary", &mut out.summary)] {
        match env.get(k) {
            None | Some(Value::Null) => {}
            Some(v @ Value::Object(_)) => *slot = Some(v.clone()),
            Some(other) => return Err(bad(format!("{k} must be an object like {{\"lr\": 0.0003}}, got {other}"))),
        }
    }
    out.finish = match env.get("finish") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(Value::Null),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        Some(other) => return Err(bad(format!("finish must be true or a summary object like {{\"exit_code\": 0}}, got {other}"))),
    };
    Ok(out)
}

fn bad_sample(m: impl Into<String>) -> ApiError {
    ApiError::Teach { status: StatusCode::BAD_REQUEST, error: m.into(), example: EX_SAMPLES }
}

/// Field aliases a sample accepts (first is canonical).
const SAMPLE_TEXT: [(&str, &[&str]); 3] = [("completion", &["completion", "response", "output", "generation", "text"]), ("prompt", &["prompt", "input", "query"]), ("key", &["key", "name", "split"])];

/// One sample object -> a `Sample` record. `completion` (or `response`,
/// `output`, `generation`, `text`) is required; `step` optional (missing =
/// the run's last step); other unknown keys are kept under `meta`.
pub fn sample_record(v: &Value) -> Result<Record, ApiError> {
    let o = v.as_object().ok_or_else(|| bad_sample(format!("a sample is a JSON object like {{\"step\": 1, \"prompt\": \"...\", \"completion\": \"...\"}}, got {v}")))?;
    let step = match o.get("step").or_else(|| o.get("_step")) {
        None | Some(Value::Null) => AUTO_STEP,
        Some(s) => loose_step(s).map_err(|_| bad_sample(format!("step must be a non-negative integer (or left out to mean the run's last step), got {s}")))?,
    };
    let t = o.get("t").and_then(loose_number).filter(|x| x.is_finite());
    let mut text: [Option<String>; 3] = Default::default();
    let mut used: Vec<&str> = vec!["step", "_step", "t", "reward", "score", "meta"];
    for (i, (canon, aliases)) in SAMPLE_TEXT.iter().enumerate() {
        if let Some((k, x)) = aliases.iter().find_map(|k| o.get(*k).map(|x| (*k, x))) {
            used.push(k);
            text[i] = Some(match x {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            });
        } else if *canon == "completion" {
            return Err(bad_sample(format!("a sample needs \"completion\" (the generated text); got keys {:?}", o.keys().collect::<Vec<_>>())));
        }
    }
    let num = |k: &str| -> Result<Option<f64>, ApiError> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(x) => loose_number(x).map(|f| Some(f).filter(|f| f.is_finite())).ok_or_else(|| bad_sample(format!("{k} must be a number, got {x}"))),
        }
    };
    let (reward, score) = (num("reward")?, num("score")?);
    let mut meta = match o.get("meta") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(other) => Map::from_iter([("value".to_string(), other.clone())]),
    };
    for (k, x) in o.iter().filter(|(k, _)| !used.contains(&k.as_str())) {
        meta.insert(k.clone(), x.clone());
    }
    // review r13: a `meta` of a million zeros was a 2 MB line and a 32 MB tree in every reader
    if !meta.is_empty() && !modgrad_obs::meta_within_limits(&Value::Object(meta.clone())) {
        return Err(bad_sample(format!("meta (and the extra keys kept under it) may be at most {} KiB serialised and {} levels deep; put large payloads in a file (PUT .../files/<name>) and keep a reference in meta", modgrad_obs::MAX_SAMPLE_META_BYTES >> 10, modgrad_obs::MAX_META_DEPTH)));
    }
    let [completion, prompt, key] = text;
    let sample = modgrad_obs::Sample { key: key.unwrap_or_default(), prompt: prompt.unwrap_or_default(), completion: completion.unwrap_or_default(), reward, score, meta: (!meta.is_empty()).then_some(Value::Object(meta)) };
    Ok(Record::Sample { step, t, sample })
}

/// A `samples` body: one sample object, an array (or NDJSON), or
/// `{"samples": [...]}`.
pub fn parse_samples(body: &Value) -> Result<Vec<Record>, ApiError> {
    let items: Vec<&Value> = match body {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) if o.len() == 1 && o.contains_key("samples") => match &o["samples"] {
            Value::Array(a) => a.iter().collect(),
            other => vec![other],
        },
        Value::Object(_) => vec![body],
        Value::Null => return Err(bad_sample("the body is empty; send a sample like {\"step\": 1, \"prompt\": \"...\", \"completion\": \"...\"}")),
        other => return Err(bad_sample(format!("expected a sample object, an array of them, or {{\"samples\": [...]}}; got {other}"))),
    };
    if items.is_empty() {
        return Err(bad_sample("no samples in the body"));
    }
    items.into_iter().map(sample_record).collect()
}

/// A text line longer than this (after its last `\r`) is not tokenised: it counts as unparsed.
/// The tokens of a line cost far more than its bytes (review r16).
pub const MAX_TEXT_LINE: usize = 8 << 10;
/// A `text` body is stored in batches of at most this many records ...
pub const TEXT_BATCH_ROWS: usize = 4096;
/// ... or this many values.
pub const TEXT_BATCH_LEAVES: usize = 65_536;
/// What a `text` body reserves from the parse budget: a batch of records (~100 bytes a value)
/// and a line's tokens, whatever the body's size.
pub const TEXT_RESERVE: usize = 8 << 20;

/// Line-at-a-time text parsing via [`modgrad_obs::textlog::parse_line`],
/// for streams (the SSH door) as well as whole bodies ([`parse_text`]).
/// A line without a step takes the step of the last line that had one,
/// else "next".
#[derive(Debug, Default, Clone)]
pub struct TextParser {
    carry: Option<u64>,
}

/// What one line of log text was.
#[derive(Debug, Clone, PartialEq)]
pub enum TextLine {
    Row(Record),
    /// No metrics (blank lines and step-only lines included).
    Nothing,
    /// A non-empty line that is not a metric line.
    Unparsed,
}

impl TextParser {
    pub fn line(&mut self, l: &str) -> TextLine {
        match modgrad_obs::textlog::parse_line(l) {
            Some(r) => {
                if r.step.is_some() {
                    self.carry = r.step;
                }
                if r.values.is_empty() {
                    return TextLine::Nothing;
                }
                TextLine::Row(Record::Log { step: r.step.or(self.carry).unwrap_or(AUTO_STEP), t: None, items: r.values.into_iter().map(|(k, v)| (k, Item::Scalar(v))).collect() })
            }
            None if !l.trim().is_empty() => TextLine::Unparsed,
            None => TextLine::Nothing,
        }
    }
}

/// Raw log text -> rows (see [`TextParser`]); the step carry starts fresh
/// for each body. Returns (records, lines, unparsed non-empty lines).
pub fn parse_text(text: &str) -> (Vec<Record>, usize, Vec<String>) {
    let mut p = TextParser::default();
    let mut recs = Vec::new();
    let mut unparsed = Vec::new();
    let mut lines = 0;
    for l in text.lines() {
        lines += 1;
        match p.line(l) {
            TextLine::Row(r) => recs.push(r),
            TextLine::Unparsed => unparsed.push(l.to_string()),
            TextLine::Nothing => {}
        }
    }
    (recs, lines, unparsed)
}

pub(crate) fn bearer(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let t = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")).unwrap_or(v).trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// `scheme://host[/prefix]` the client used (honours X-Forwarded-*,
/// including X-Forwarded-Prefix from a proxy that mounts this server
/// under a path, e.g. `/app`).
pub fn base_url(h: &HeaderMap) -> String {
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(|s| s.split(',').next().unwrap_or("").trim().to_string());
    let host = get("x-forwarded-host").or_else(|| get("host")).unwrap_or_else(|| "localhost".into());
    let proto = get("x-forwarded-proto").unwrap_or_else(|| "http".into());
    let prefix = get("x-forwarded-prefix").map(|p| p.trim_end_matches('/').to_string()).filter(|p| p.starts_with('/') && p[1..].split('/').all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b)))).unwrap_or_default();
    format!("{proto}://{host}{prefix}")
}

pub fn run_url(base: &str, run: &str) -> String {
    format!("{base}/#run={}", run.replace('/', "%2F"))
}

async fn call(st: &AppState, token: &Option<String>, req: IngestRequest) -> Result<AuthedResponse, ApiError> {
    st.authed().oneshot(AuthedRequest { token: token.clone(), cred: None, req }).await.map_err(ApiError::from_box)
}

/// The id a create gets when no name is given: `run-<UTC stamp>-<4 hex>`.
pub fn auto_name(unix: f64, suffix: &str) -> String {
    let s = unix.max(0.0) as i64;
    let (days, rem) = (s.div_euclid(86400), s.rem_euclid(86400));
    // civil_from_days (H. Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("run-{y:04}{m:02}{d:02}-{:02}{:02}{:02}-{suffix}", rem / 3600, rem / 60 % 60, rem % 60)
}

pub(crate) fn suffix() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    format!("{:04x}", (n ^ (n >> 16)) & 0xffff)
}

fn str_field(o: &Map<String, Value>, k: &str) -> Result<Option<String>, ApiError> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(v) => Err(ApiError::Teach { status: StatusCode::BAD_REQUEST, error: format!("{k} must be a string, got {v}"), example: EX_CREATE }),
    }
}

fn written(base: &str, a: &AuthedResponse, extra: Value) -> Value {
    let mut v = json!({ "run": a.run, "created": a.created, "dashboard": run_url(base, &a.run) });
    if let Some(t) = &a.token {
        v["token"] = json!(t);
        v["token_note"] = json!("run token for this run only; shown once");
    }
    if let Value::Object(m) = extra {
        for (k, x) in m {
            v[k] = x;
        }
    }
    v
}

async fn create(AxState(st): AxState<AppState>, h: HeaderMap, body: Body) -> ApiResult {
    // a token first (a create names its run in the body, so only the credential can be checked
    // here; `Authed` checks the name), then the body (review r16)
    let token = bearer(&h);
    if !st.auth.dev() && matches!(st.auth.cred(token.as_deref()).map_err(ApiError::Auth)?, crate::auth::Cred::None) {
        return Err(ApiError::Auth(crate::AuthError::Unauthorized));
    }
    let body = read_body(&h, body, MAX_BODY).await?;
    let _parse = bounded::reserve(body.len(), &Limits::LOG).await?;
    let b = parse_body(&body)?;
    let b = if b.is_null() { json!({}) } else { b };
    let o = b.as_object().ok_or_else(|| ApiError::Teach { status: StatusCode::BAD_REQUEST, error: format!("the create body must be an object {{name?, project?, config?, meta?}}, got {b}"), example: EX_CREATE })?;
    let (name, project) = (str_field(o, "name")?, str_field(o, "project")?);
    let name = name.unwrap_or_else(|| auto_name(modgrad_obs::now_unix(), &suffix()));
    let name = match (&project, name.contains('/')) {
        (Some(p), false) => format!("{p}/{name}"),
        _ => name,
    };
    let req = IngestRequest::CreateRun { name, project, config: o.get("config").cloned().unwrap_or(json!({})), meta: o.get("meta").cloned() };
    let a = call(&st, &token, req).await?;
    let base = st.base_url(&h);
    let v = written(&base, &a, json!({ "log": format!("{base}/api/v1/runs/{}/log", a.run), "text": format!("{base}/api/v1/runs/{}/text", a.run) }));
    Ok((if a.created { StatusCode::CREATED } else { StatusCode::OK }, axum::Json(v)).into_response())
}

pub const EX_PROJECT: &str = r#"curl -X POST "$OBS/api/v1/projects" -d '{"name": "my-experiments"}'   # -> anon-my-experiments-<16 hex>; the body is optional"#;

/// `POST /api/v1/projects`, body optional: `{"name": "coldstart"}` makes
/// `anon-coldstart-<16 hex>` (the random part keeps it unlisted).
async fn new_project(AxState(st): AxState<AppState>, peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>, h: HeaderMap, body: Body) -> ApiResult {
    let teach = |e: String| ApiError::Teach { status: StatusCode::BAD_REQUEST, error: e, example: EX_PROJECT };
    // the rate limit needs only the address: a caller already over it is refused before its body is
    // read or parsed (review r16, R16-01: this route is tokenless, and parsed first). The count is
    // taken below, once the body is good, so a malformed body is not charged as before.
    let ip = crate::portal::client_ip(peer.map(|c| c.0), &h);
    let limited = || ApiError::Teach {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: format!("too many new anonymous projects from this address (at most {} an hour); reuse your project token, or sign in for projects of your own", crate::portal::ANON_PER_IP_HOUR),
        example: EX_PROJECT,
    };
    if st.auth.anon_projects() && !st.portal.anon_open(&ip, modgrad_obs::now_unix()) {
        return Err(limited());
    }
    let body = read_body(&h, body, MAX_PROJECT_BODY).await?;
    let label = match parse_body_with(&body, &Limits::PORTAL)? {
        Value::Null => None,
        Value::Object(o) => match o.iter().find(|(k, _)| k.as_str() != "name") {
            Some((k, _)) => return Err(teach(format!("{k:?} is not a field here; the only one is \"name\" (optional)"))),
            None => str_field(&o, "name")?.filter(|n| !n.trim().is_empty()).map(|n| crate::auth::anon_label(&n).map_err(teach)).transpose()?,
        },
        other => return Err(teach(format!("the body is optional; if sent it is {{\"name\": \"...\"}}, got {other}"))),
    };
    if st.auth.anon_projects() && !st.portal.allow_anon(&ip, modgrad_obs::now_unix()) {
        return Err(limited());
    }
    let p = st.auth.new_anon_project_named(label.as_deref()).map_err(ApiError::Auth)?;
    let base = st.base_url(&h);
    let v = json!({
        "project": p.project,
        "token": p.token,
        "board": format!("{base}/#project={}", p.project),
        "claim": format!("{base}/api/v1/claim/{}", p.claim),
        "expires_unix": p.expires_unix,
        "next": format!("curl -X POST \"{base}/api/v1/runs/my-run/log\" -H \"Authorization: Bearer {}\" -d '{{\"loss\": 0.5}}'", p.token),
        "note": "keep the token secret: it writes to this project. The board URL is unguessable but not private; anyone with it can read.",
    });
    Ok((StatusCode::CREATED, axum::Json(v)).into_response())
}

/// `GET /api/v1/claim/<c>`, the claim link `POST /api/v1/projects` prints: JSON for curl and agents;
/// a browser (it asks for HTML) is sent to the app's claim page, `/claim#<c>`, whatever `<c>` is (no
/// oracle beyond the JSON's). The token moves into a fragment, which no request carries; the page takes
/// it out of the URL and its history entry as it loads. The Location is relative (`../../../`), so it
/// lands on the app under a reverse-proxy mount and never on another host.
async fn claim(AxState(st): AxState<AppState>, Path(c): Path<String>, h: HeaderMap) -> ApiResult {
    // only where a built app is served (obs/web/dist: index.html), not a store root's static dashboard
    let app = st.static_dir.as_ref().is_some_and(|d| d.join("index.html").is_file() && d.canonicalize().ok() != st.read.snapshot().root.canonicalize().ok());
    if app && !crate::onboard::wants_text(&h) && is_claim_token(&c) {
        let mut r = axum::response::Redirect::to(&format!("../../../claim#{c}")).into_response();
        r.headers_mut().insert(axum::http::header::VARY, axum::http::HeaderValue::from_static("Accept"));
        r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
        r.headers_mut().insert(axum::http::header::REFERRER_POLICY, axum::http::HeaderValue::from_static("no-referrer"));
        return Ok(r);
    }
    let project = st.auth.claim_project(&c).ok_or(ApiError::NotFound)?;
    Ok(axum::Json(json!({ "project": project, "claimed": st.auth.owned(&project).is_some(), "how": "open this link in a browser to claim it there; or sign in (any method) and POST /api/v1/me/claim {\"project\", \"token\"} with this claim token or the project token" })).into_response())
}

/// `obsc_` and 48 lowercase hex digits: the shape [`crate::auth::Auth::new_anon_project_named`] issues.
fn is_claim_token(c: &str) -> bool {
    c.strip_prefix("obsc_").is_some_and(|x| x.len() == 48 && x.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// Split `<run>/<action>` (run ids contain `/`).
fn split_action<'a>(path: &'a str, actions: &[&str]) -> Option<(&'a str, &'a str)> {
    let (run, action) = path.trim_matches('/').rsplit_once('/')?;
    (actions.contains(&action) && !run.is_empty()).then_some((run, action))
}

async fn post_dispatch(AxState(st): AxState<AppState>, Path(path): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: Body) -> ApiResult {
    let Some((run, action)) = split_action(&path, &["log", "text", "finish", "samples"]) else {
        return Err(ApiError::Teach { status: StatusCode::NOT_FOUND, error: format!("no POST endpoint /api/v1/runs/{path}; the run actions are .../log, .../text, .../samples and .../finish"), example: EX_LOG });
    };
    let token = bearer(&h);
    // authorise from the headers and the path, then read, then parse under a reservation (review r16)
    preauth(&st, &token, run)?;
    let body = read_body(&h, body, MAX_BODY).await?;
    let _parse = if action == "text" { bounded::reserve_bytes(TEXT_RESERVE).await? } else { bounded::reserve(body.len(), &Limits::LOG).await? };
    let base = st.base_url(&h);
    let mut req_run = run.to_string();
    let mut last: Option<AuthedResponse> = None;
    let mut created = false;
    let mut minted = None;
    // every call goes through Authed; the first one auto-creates the run
    let mut send = async |req: IngestRequest, req_run: &mut String| -> Result<(), ApiError> {
        let a = call(&st, &token, req).await?;
        created |= a.created;
        if a.token.is_some() {
            minted = a.token.clone();
        }
        *req_run = a.run.clone();
        last = Some(a);
        Ok(())
    };
    let report = match action {
        "text" => {
            let text = std::str::from_utf8(&body).map_err(|_| ApiError::Teach { status: StatusCode::BAD_REQUEST, error: "the body is not UTF-8 text".into(), example: EX_TEXT })?;
            let keep_unparsed = q.get("events").is_some_and(|v| v == "unparsed");
            let finish = q.get("finish").is_some_and(|v| matches!(v.as_str(), "" | "1" | "true" | "yes"));
            // line by line, sent in batches: a body of 500k one-value lines never holds 500k records
            // (review r16); a line over MAX_TEXT_LINE is kept as unparsed text, not tokenised
            let mut parser = TextParser::default();
            let (mut lines, mut rows, mut unparsed, mut leaves) = (0usize, 0usize, 0usize, 0usize);
            let mut sample: Vec<String> = Vec::new();
            let mut batch: Vec<Record> = Vec::new();
            let mut sent = false;
            for l in text.lines() {
                lines += 1;
                let line = if l.rsplit('\r').next().unwrap_or(l).len() > MAX_TEXT_LINE { TextLine::Unparsed } else { parser.line(l) };
                match line {
                    TextLine::Row(r) => {
                        rows += 1;
                        leaves += if let Record::Log { items, .. } = &r { items.len() } else { 1 };
                        batch.push(r);
                    }
                    TextLine::Unparsed => {
                        unparsed += 1;
                        if sample.len() < 3 {
                            sample.push(l.chars().take(2000).collect());
                        }
                        if keep_unparsed {
                            leaves += 1;
                            batch.push(Record::Event { step: AUTO_STEP, t: None, text: l.chars().take(2000).collect() });
                        }
                    }
                    TextLine::Nothing => {}
                }
                if batch.len() >= TEXT_BATCH_ROWS || leaves >= TEXT_BATCH_LEAVES {
                    send(IngestRequest::Rows { run: req_run.clone(), records: std::mem::take(&mut batch) }, &mut req_run).await?;
                    (sent, leaves) = (true, 0);
                }
            }
            // always sent, so even a body with no metric lines creates the run
            if !sent || !batch.is_empty() {
                send(IngestRequest::Rows { run: req_run.clone(), records: batch }, &mut req_run).await?;
            }
            if finish {
                send(IngestRequest::Finish { run: req_run.clone(), summary: Value::Null }, &mut req_run).await?;
            }
            json!({ "lines": lines, "rows": rows, "unparsed": unparsed, "unparsed_sample": sample, "unparsed_stored_as_events": keep_unparsed, "finished": finish })
        }
        "samples" => {
            let records = parse_samples(&parse_body(&body)?)?;
            let n = records.len();
            send(IngestRequest::Rows { run: req_run.clone(), records }, &mut req_run).await?;
            json!({ "samples": n })
        }
        "finish" => {
            let summary = match parse_body(&body)? {
                Value::Object(mut o) if o.len() == 1 && o.contains_key("summary") => o.remove("summary").unwrap(),
                v @ (Value::Object(_) | Value::Null) => v,
                other => return Err(bad(format!("a finish body is an optional object merged into the summary, like {{\"exit_code\": 0}}; got {other}"))),
            };
            send(IngestRequest::Finish { run: req_run.clone(), summary }, &mut req_run).await?;
            json!({ "finished": true })
        }
        _ => {
            let lb = parse_log(&parse_body(&body)?)?;
            if let Some(config) = lb.config {
                send(IngestRequest::Config { run: req_run.clone(), config }, &mut req_run).await?;
            }
            if !lb.records.is_empty() {
                send(IngestRequest::Rows { run: req_run.clone(), records: lb.records }, &mut req_run).await?;
            }
            if let Some(summary) = lb.summary {
                send(IngestRequest::Summary { run: req_run.clone(), summary }, &mut req_run).await?;
            }
            let finished = lb.finish.is_some();
            if let Some(summary) = lb.finish {
                send(IngestRequest::Finish { run: req_run.clone(), summary }, &mut req_run).await?;
            }
            let mut v = json!({ "rows": lb.rows, "events": lb.events, "finished": finished });
            if !lb.ignored.is_empty() {
                v["ignored"] = json!(lb.ignored);
                v["ignored_note"] = json!("these keys had values that are not numbers and were not stored");
            }
            v
        }
    };
    let Some(mut a) = last else { return Err(bad("nothing to do: the body held no rows, events, config, summary or finish")) };
    a.created = created;
    a.token = minted;
    Ok(axum::Json(written(&base, &a, report)).into_response())
}

/// Which messages a stream subscriber sees: explicit runs, one project,
/// or everything except anonymous projects.
#[derive(Clone)]
enum Filter {
    Runs(Vec<String>),
    Project(String),
    Public,
}

impl Filter {
    fn keeps(&self, run: &str) -> bool {
        match self {
            Filter::Runs(r) => r.iter().any(|x| x == run),
            Filter::Project(p) => run.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('/')),
            Filter::Public => !run.starts_with(ANON_PREFIX),
        }
    }
}

/// Also drops runs of private projects the viewer cannot read, checked per
/// message (a project may turn private while a stream is open).
fn sse(st: &AppState, filter: Filter, h: &HeaderMap, slot: crate::portal::StreamSlot) -> Response {
    use tokio::sync::broadcast::error::RecvError;
    let viewer = crate::portal::viewer(st, h);
    let mut rx = st.live.subscribe(); // before hello, so nothing falls in between
    let auth = st.auth.clone();
    let v2 = viewer.clone();
    let filter = move |r: &str| filter.keeps(r) && auth.readable_run(r, &v2).ok();
    let f2 = filter.clone();
    let hello = st.live.hello(&move |r: &str| f2(r));
    // the credential the stream was opened with is checked again as it runs: a revoked token or
    // an ended session closes it (review r3b: it kept streaming a private project)
    let (st2, h2) = (st.clone(), h.clone());
    let still = move || crate::portal::viewer(&st2, &h2) == viewer;
    let stream = async_stream::stream! {
        let _slot = slot;
        let mut checked = std::time::Instant::now();
        yield Ok::<Event, std::convert::Infallible>(Event::default().event("hello").data(hello.to_string()));
        loop {
            match rx.recv().await {
                Ok(m) => {
                    if checked.elapsed() > std::time::Duration::from_secs(10) {
                        checked = std::time::Instant::now();
                        if !still() {
                            yield Ok(Event::default().event("revoked").data(json!({ "error": "this stream's credential was revoked or its session ended" }).to_string()));
                            break;
                        }
                    }
                    if filter(&m.run) {
                        yield Ok(Event::default().event(m.kind.name()).data(m.data.to_string()));
                    }
                }
                Err(RecvError::Lagged(_)) => yield Ok(Event::default().event("resync").data(json!({ "unix": modgrad_obs::now_unix() }).to_string())),
                Err(RecvError::Closed) => break,
            }
        }
    };
    let mut r = Sse::new(stream).keep_alive(KeepAlive::default()).into_response();
    // tell buffering reverse proxies (nginx) to pass events through
    r.headers_mut().insert("x-accel-buffering", header::HeaderValue::from_static("no"));
    r
}

async fn stream_all(AxState(st): AxState<AppState>, peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> ApiResult {
    let slot = stream_slot(&st, peer, &h)?;
    let f = if let Some(r) = q.get("runs") {
        Filter::Runs(r.split(',').filter(|s| !s.is_empty()).map(String::from).collect())
    } else if let Some(p) = q.get("project") {
        st.guard(&h, p)?;
        Filter::Project(p.clone())
    } else {
        Filter::Public
    };
    Ok(sse(&st, f, &h, slot))
}

/// One of the client's live-stream slots, or 429.
fn stream_slot(st: &AppState, peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>, h: &HeaderMap) -> Result<crate::portal::StreamSlot, ApiError> {
    st.portal.stream_slot(&crate::portal::client_ip(peer.map(|c| c.0), h)).ok_or_else(|| ApiError::Teach {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: format!("at most {} live streams per client", crate::portal::STREAMS_PER_CLIENT),
        example: EX_LOG,
    })
}

async fn get_dispatch(st: AxState<AppState>, peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>, Path(path): Path<String>, q: Query<HashMap<String, String>>, h: HeaderMap) -> ApiResult {
    use crate::http as hh;
    if crate::files::split_files(&st.0, &path).is_some() {
        return crate::files::get_file(&st.0, &path, &q.0, &h).await;
    }
    if let Some((run, stream, url)) = crate::raw::split_raw(&path) {
        return if url { crate::raw::get_raw_url(&st.0, run, stream, &h).await } else { crate::raw::get_raw(&st.0, run, stream, &q.0, &h).await };
    }
    let Some((run, action)) = split_action(&path, &["stream", "history", "config", "summary", "events", "samples", "manifest"]) else {
        return Err(ApiError::Teach { status: StatusCode::NOT_FOUND, error: format!("no GET endpoint /api/v1/runs/{path}; the run reads are .../history, .../config, .../summary, .../events, .../samples, .../manifest, .../raw/<stream> and .../stream"), example: r#"curl "$OBS/api/v1/runs/my-project/my-run/history?keys=loss&from=0""# });
    };
    let run = Path(run.to_string());
    match action {
        "stream" => {
            st.0.guard(&h, &run.0)?;
            let slot = stream_slot(&st.0, peer, &h)?;
            Ok(sse(&st.0, Filter::Runs(vec![run.0]), &h, slot))
        }
        "manifest" => crate::raw::get_manifest(&st.0, &run.0, &h).await,
        "history" => hh::history(st, run, q, h).await,
        "config" => hh::config(st, run, h).await,
        "summary" => hh::summary(st, run, h).await,
        "samples" => {
            st.0.guard(&h, &run.0)?;
            samples(&st.0, run.0, &q.0).await
        }
        _ => hh::events(st, run, h).await,
    }
}

/// `PUT /api/v1/runs/<run>/files/<path>`: the run file store (`crate::files`).
async fn put_dispatch(AxState(st): AxState<AppState>, Path(path): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: axum::body::Body) -> ApiResult {
    crate::files::put_file(&st, &path, &q, &h, body).await
}

/// `GET /api/v1/runs/<id>/samples?from=&to=&key=&limit=`.
async fn samples(st: &AppState, run: String, q: &HashMap<String, String>) -> ApiResult {
    use crate::read::{ReadRequest, ReadResponse};
    let p = |k: &str, d: u64| q.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
    let req = ReadRequest::Samples { run, range: p("from", 0)..p("to", u64::MAX), key: q.get("key").filter(|k| !k.is_empty()).cloned(), limit: p("limit", 5000).clamp(1, 100_000) as usize };
    match st.read.clone().oneshot(req).await.map_err(ApiError::Read)? {
        ReadResponse::Samples { json, hold } => Ok(([(header::CONTENT_TYPE, "application/json")], crate::read::seal(json, &hold).await.map_err(ApiError::Read)?).into_response()),
        _ => Err(ApiError::NotFound),
    }
}

// ----------------------------------------------------------------- boards

/// `PUT /api/v1/boards/<name>`: store a board (any JSON object; the
/// dashboard reads `{title, panels: [{query, metric, runs}]}`). A project
/// token stores it as `<project>/<name>`; a tokenless write needs `--dev`.
/// The server only keeps the JSON; it never evaluates the queries.
/// Largest board (bytes) and most boards per project.
pub const MAX_BOARD: usize = 1 << 20;
pub const MAX_BOARDS: usize = 200;

async fn put_board(AxState(st): AxState<AppState>, Path(name): Path<String>, h: HeaderMap, body: Body) -> ApiResult {
    let teach = |status, error: String| ApiError::Teach { status, error, example: EX_BOARD };
    let Some(dir) = st.boards.clone() else { return Err(teach(StatusCode::NOT_FOUND, "this server does not store boards".into())) };
    if name.contains('/') || !crate::state::valid_run_name(&name) {
        return Err(teach(StatusCode::BAD_REQUEST, format!("board name {name:?} must be one segment of [A-Za-z0-9_.-]")));
    }
    let id = match st.auth.cred(bearer(&h).as_deref()).map_err(ApiError::Auth)? {
        crate::auth::Cred::Project(p) => format!("{p}/{name}"),
        crate::auth::Cred::None if st.auth.dev() => name.clone(),
        crate::auth::Cred::None => return Err(ApiError::Auth(crate::AuthError::Unauthorized)),
        crate::auth::Cred::Run(_) => return Err(ApiError::Auth(crate::AuthError::Forbidden("boards need a project token (obsp_…), not a run token".into()))),
    };
    // the credential is checked above, from the headers; now the body, at most MAX_BOARD, parsed
    // under the board limits (depth too, while parsing) and a reservation (review r16)
    let body = read_body(&h, body, MAX_BOARD).await.map_err(|e| match e {
        ApiError::Teach { status: StatusCode::PAYLOAD_TOO_LARGE, .. } => teach(StatusCode::PAYLOAD_TOO_LARGE, format!("a board is at most {} KiB", MAX_BOARD >> 10)),
        e => e,
    })?;
    let _parse = bounded::reserve(body.len(), &Limits::BOARD).await?;
    let b = parse_body_with(&body, &Limits::BOARD)?;
    if !b.is_object() {
        return Err(teach(StatusCode::BAD_REQUEST, format!("a board body is a JSON object, got {}", if b.is_null() { "nothing".into() } else { b.to_string().chars().take(80).collect::<String>() })));
    }
    if crate::quota::depth(&b) > crate::quota::MAX_DEPTH {
        return Err(teach(StatusCode::BAD_REQUEST, format!("a board nests at most {} levels", crate::quota::MAX_DEPTH)));
    }
    let path = dir.join(format!("{id}.json"));
    // boards count against the project's storage, and a project holds a bounded number
    if let Some((project, _)) = id.split_once('/') {
        let pdir = dir.join(project);
        let n = std::fs::read_dir(&pdir).map(|r| r.count()).unwrap_or(0);
        if !path.exists() && n >= MAX_BOARDS {
            return Err(teach(StatusCode::PAYLOAD_TOO_LARGE, format!("a project holds at most {MAX_BOARDS} boards")));
        }
        // an overwrite is charged its growth only (review r4b: re-saving a board was a false 413)
        let grow = (body.len() as u64).saturating_sub(std::fs::metadata(&path).map_or(0, |m| m.len()));
        st.auth.quota.check(&st.auth, project, grow, false, 0).map_err(ApiError::Auth)?;
        st.auth.quota.note(project, grow);
    }
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap_or(&dir))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&b).unwrap_or_default())?;
        std::fs::rename(&tmp, &path)
    };
    write().map_err(|e| ApiError::Bad(format!("cannot store board {id}: {e}")))?;
    let base = st.base_url(&h);
    Ok(axum::Json(json!({ "board": id, "url": format!("{base}/#board={id}"), "get": format!("{base}/api/v1/boards/{id}") })).into_response())
}

/// `GET /api/v1/boards/<name | project/name>`: the stored board JSON.
async fn get_board(AxState(st): AxState<AppState>, Path(id): Path<String>, h: HeaderMap) -> ApiResult {
    let Some(dir) = st.boards.clone() else { return Err(ApiError::NotFound) };
    if id.split('/').count() > 2 || !crate::state::valid_run_name(&id) {
        return Err(ApiError::NotFound);
    }
    if id.contains('/') {
        st.guard(&h, &id)?;
    }
    // the bytes as written: the board was parsed under the board limits when it was stored, so it is
    // not parsed again here (review r17, R17-10)
    let b = std::fs::read(dir.join(format!("{id}.json"))).map_err(|_| ApiError::NotFound)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], b).into_response())
}

async fn api_text() -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], API_TEXT).into_response()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1", get(api_text))
        .route("/api/v1/", get(api_text))
        .route("/api/v1/projects", post(new_project))
        .route("/api/v1/claim/:claim", get(claim))
        .route("/api/v1/runs", post(create))
        .route("/api/v1/stream", get(stream_all))
        .route("/api/v1/manifests", get(crate::raw::list_manifests))
        .route("/api/v1/runs/*path", post(post_dispatch).get(get_dispatch).put(put_dispatch))
        .route("/api/v1/boards/*name", put(put_board).get(get_board))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_err(v: Value) -> String {
        match parse_log(&v) {
            Err(ApiError::Teach { error, .. }) => error,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn names_and_split() {
        assert_eq!(auto_name(1_760_140_800.0, "beef"), "run-20251011-000000-beef");
        assert_eq!(auto_name(951_782_400.0 + 3661.0, "0"), "run-20000229-010101-0");
        assert_eq!(split_action("p/r/log", &["log"]), Some(("p/r", "log")));
        assert_eq!(split_action("log", &["log"]), None);
        assert_eq!(split_action("p/r/zap", &["log"]), None);
    }

    #[test]
    fn forgiving_rows() {
        let lb = parse_log(&json!({"loss": "3.4", "acc": "7.5%", "lr": 3e-4, "gap": "nan", "inf": "inf", "ok": true, "train": {"loss": 1, "sub": {"x": 2}}, "note": "hello"})).unwrap();
        let Record::Log { step, items, .. } = &lb.records[0] else { panic!() };
        assert_eq!(*step, AUTO_STEP, "missing step means next");
        let get = |k: &str| items.iter().find(|(x, _)| x == k).map(|(_, v)| if let Item::Scalar(s) = v { *s } else { panic!() });
        assert_eq!(get("loss"), Some(3.4));
        assert_eq!(get("acc"), Some(7.5));
        assert!(get("gap").unwrap().is_nan() && get("inf").unwrap().is_nan());
        assert_eq!(get("ok"), Some(1.0));
        assert_eq!(get("train/loss"), Some(1.0));
        assert_eq!(get("train/sub/x"), Some(2.0));
        assert_eq!(lb.ignored, vec!["note".to_string()]);
        // string steps, _step alias
        let Record::Log { step, .. } = &parse_log(&json!({"step": "12", "x": 1})).unwrap().records[0] else { panic!() };
        assert_eq!(*step, 12);
        let Record::Log { step, .. } = &parse_log(&json!({"_step": 5.0, "x": 1})).unwrap().records[0] else { panic!() };
        assert_eq!(*step, 5);
    }

    #[test]
    fn body_shapes() {
        assert_eq!(parse_log(&json!([{"step": 1, "x": 1}, {"x": 2}])).unwrap().rows, 2);
        let env = parse_log(&json!({"rows": [{"step": 7, "x": 1}], "events": ["hi", {"step": 2, "text": "ckpt"}], "config": {"lr": 1}, "summary": {"best": 1}, "finish": {"exit_code": 0}})).unwrap();
        assert_eq!((env.rows, env.events, env.records.len()), (1, 2, 3));
        assert_eq!(env.finish, Some(json!({"exit_code": 0})));
        assert_eq!(parse_log(&json!({"finish": true})).unwrap().finish, Some(Value::Null));
        // a row that happens to have a key named like an envelope key still works with a step
        assert_eq!(parse_log(&json!({"step": 1, "summary": 3})).unwrap().rows, 1);
    }

    #[test]
    fn errors_teach() {
        assert!(log_err(json!({"step": -1, "loss": 1})).contains("non-negative"));
        assert!(log_err(json!({"step": 1, "loss": "high"})).contains("loss"));
        assert!(log_err(json!({"step": 1})).contains("no metric keys"));
        assert!(log_err(json!({"rows": [], "bogus": 1})).contains("\"bogus\""));
        assert!(log_err(json!(5)).contains("expected a row"));
        assert!(log_err(Value::Null).contains("empty"));
    }

    #[test]
    fn text_bodies() {
        let (recs, lines, unparsed) = parse_text("starting\nstep 10: loss 2.5\nval_acc: 0.5\n[epoch 1/3] train_loss: 0.4\n");
        assert_eq!((lines, unparsed), (4, vec!["starting".to_string()]));
        let steps: Vec<u64> = recs.iter().map(|r| if let Record::Log { step, .. } = r { *step } else { panic!() }).collect();
        assert_eq!(steps, vec![10, 10, 10], "lines without a step carry the last step in the body");
        let (recs, ..) = parse_text("loss=1.0\n");
        assert!(matches!(&recs[0], Record::Log { step, .. } if *step == AUTO_STEP));
    }

    #[test]
    fn sample_bodies() {
        let r = parse_samples(&json!({"step": "5", "prompt": "q", "response": "a", "reward": "0.5", "temperature": 0.7, "meta": {"id": 3}})).unwrap();
        let Record::Sample { step, sample, .. } = &r[0] else { panic!() };
        assert_eq!((*step, sample.prompt.as_str(), sample.completion.as_str(), sample.reward), (5, "q", "a", Some(0.5)));
        assert_eq!(sample.meta, Some(json!({"id": 3, "temperature": 0.7})), "unknown keys go to meta");
        assert_eq!(parse_samples(&json!({"samples": [{"completion": "x"}, {"completion": "y", "key": "eval"}]})).unwrap().len(), 2);
        let Record::Sample { step, .. } = &parse_samples(&json!([{"completion": "x"}])).unwrap()[0] else { panic!() };
        assert_eq!(*step, AUTO_STEP);
        let err = |v: Value| match parse_samples(&v) { Err(ApiError::Teach { error, .. }) => error, other => panic!("{other:?}") };
        assert!(err(json!({"prompt": "q"})).contains("completion"));
        assert!(err(json!({"completion": "x", "reward": "high"})).contains("reward"));
        assert!(err(json!([])).contains("no samples"));
    }

    #[test]
    fn ndjson_and_loose_numbers() {
        assert_eq!(parse_body(b"{\"step\":1,\"x\":1}\n\n{\"step\":2,\"x\":2}\n").unwrap().as_array().unwrap().len(), 2);
        assert!(parse_body(b"{nope").is_err());
        assert_eq!(loose_number(&json!(" 1e-3 ")), Some(1e-3));
        assert_eq!(loose_number(&json!("abc")), None);
        assert_eq!(loose_number(&json!([1])), None);
    }
}
