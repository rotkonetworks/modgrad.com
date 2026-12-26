//! Thin HTTP adapter (axum): every handler only translates between HTTP
//! and an [`IngestRequest`] or [`ReadRequest`]. No logic lives here that a
//! W&B-compatible adapter would have to duplicate.

use crate::auth::{Auth, AuthError, Authed};
use crate::error::{IngestError, ReadError};
use crate::live::Live;
use crate::ingest::{IngestRequest, IngestResponse, IngestService};
use crate::read::{ReadRequest, ReadResponse, ReadState};
use crate::wire::{self, Frame, FrameData};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State as AxState};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use modgrad_obs::{Histogram, Item, Tensor};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use tower::ServiceExt;

#[derive(Clone)]
pub struct AppState {
    pub ingest: IngestService,
    pub read: ReadState,
    /// Directory served for non-API paths (dashboard.html, pkg/); None = API only.
    pub static_dir: Option<PathBuf>,
    /// Write tokens for the v1 API (and the dev-mode switch).
    pub auth: Auth,
    /// Change feed behind the SSE endpoints.
    pub live: Live,
    /// Where `PUT /api/v1/boards/<name>` stores board JSON; None = no boards.
    pub boards: Option<PathBuf>,
    /// `--mcp`: this server's own loopback base URL, which the hosted MCP
    /// endpoint's tools call; None = no `/mcp` route.
    pub mcp_self: Option<String>,
    /// `--public-url`: the base of links in responses (and the SSH door's
    /// output); None = the request's Host / X-Forwarded-* headers.
    pub public_url: Option<String>,
    /// Sign-in: the mailer, email rate limits, the SSH login command.
    pub portal: crate::portal::Portal,
    /// The caches behind `GET /api/v1/explore` (per server, not per process).
    pub explore: crate::explore::Explore,
    /// The index behind `GET /api/v1/trials` (see [`crate::trials`]).
    pub trials: crate::trials::Trials,
}

impl AppState {
    /// Wire the v1 extras around an ingest/read pair (spawns the [`Live`] task).
    pub fn new(ingest: IngestService, read: ReadState, static_dir: Option<PathBuf>, auth: Auth) -> AppState {
        let live = Live::spawn(read.clone());
        AppState { ingest, read, static_dir, auth, live, boards: None, mcp_self: None, public_url: None, portal: Default::default(), explore: Default::default(), trials: Default::default() }
    }
    /// Store boards under `dir` (`<obs root>/boards`, the same place
    /// `modgrad mcp --dir` writes them).
    pub fn with_boards(mut self, dir: PathBuf) -> AppState {
        self.boards = Some(dir);
        self
    }
    /// Serve the hosted MCP endpoint at `/mcp`; `self_url` is how this
    /// process reaches its own HTTP API (e.g. `http://127.0.0.1:8790`).
    pub fn with_mcp(mut self, self_url: String) -> AppState {
        self.mcp_self = Some(self_url);
        self
    }
    /// Links in responses start with `url` (e.g. `https://obs.example.org`).
    pub fn with_public_url(mut self, url: String) -> AppState {
        self.public_url = Some(url.trim_end_matches('/').to_string());
        self
    }
    /// Send sign-in emails through `m` (default: [`crate::mail::LogMailer`]).
    pub fn with_mailer(mut self, m: std::sync::Arc<dyn crate::mail::Mailer>) -> AppState {
        self.portal.mailer = m;
        self
    }
    /// The SSH sign-in command the sign-in page shows (`ssh <host> login`).
    pub fn with_ssh_login(mut self, command: String) -> AppState {
        self.portal.ssh_login = Some(command);
        self
    }
    /// Offer sign-in with Hugging Face / GitHub through the identity broker on this unix socket
    /// (docs/design/obs-external-identity.md §5); `broker_uid` is the UID it must run as.
    pub fn with_idp_broker(mut self, socket: PathBuf, broker_uid: u32) -> AppState {
        self.portal.ext = Some(crate::extid::ExtIdp::new(crate::broker::Client::new(socket, broker_uid)));
        self
    }
    /// Refuse (401/403) a read of a private project the request does not cover.
    pub fn guard(&self, h: &HeaderMap, run_or_project: &str) -> Result<(), ApiError> {
        use crate::account::Access;
        let project = crate::account::project_of(run_or_project);
        // a run token reads its own run of a private project (and nothing else of it)
        let viewer = crate::portal::viewer(self, h);
        if run_or_project.contains('/') && matches!(&viewer.cred, crate::auth::Cred::Run(r) if r == run_or_project) {
            return Ok(());
        }
        match crate::portal::access(self, h, project) {
            Access::Open | Access::Allowed => Ok(()),
            a => Err(ApiError::Private { project: project.to_string(), signed_out: a == Access::SignedOut }),
        }
    }
    /// The base of links in a response to a request with headers `h`.
    pub fn base_url(&self, h: &HeaderMap) -> String {
        self.public_url.clone().unwrap_or_else(|| crate::v1::base_url(h))
    }
    /// The ingest service behind write authorisation.
    pub fn authed(&self) -> Authed {
        Authed { auth: self.auth.clone(), read: self.read.clone(), inner: self.ingest.clone() }
    }
}

#[derive(Debug)]
pub enum ApiError {
    /// An error that says what was wrong and shows a corrected request.
    Teach { status: StatusCode, error: String, example: &'static str },
    Auth(AuthError),
    Ingest(IngestError),
    Read(ReadError),
    Bad(String),
    NotFound,
    /// A private project; `signed_out` = the request brought no session or token.
    Private { project: String, signed_out: bool },
}

impl IntoResponse for ApiError {
    /// Every error body is `{error, example, help, message}`: what was
    /// wrong, a corrected request, where the reference is, and both as one
    /// plain-text paragraph (for agents that only show text).
    fn into_response(self) -> Response {
        use crate::error::StateError as S;
        use crate::v1::{EX_CREATE, EX_LOG, EX_TOKEN};
        const EX_READ: &str = r#"curl "$OBS/api/index"   # lists runs; then GET /api/runs/<id with / as %2F>/metrics/<key>"#;
        const EX_START: &str = r#"curl "$OBS/llms.txt"   # quickstart: get a token, send metrics, finish, verify; full API: curl "$OBS/api/v1""#;
        const EX_PRIVATE: &str = r#"curl "$OBS/api/v1/runs/my-project/my-run/history" -H "Authorization: Bearer $MODGRAD_TOKEN""#;
        let (code, msg, example) = match &self {
            ApiError::Private { project, signed_out: true } => (StatusCode::UNAUTHORIZED, format!("project {project:?} is private: sign in as its owner, or send a token for it (Authorization: Bearer obsp_…)"), EX_PRIVATE),
            ApiError::Private { project, signed_out: false } => (StatusCode::FORBIDDEN, format!("project {project:?} is private and this session or token does not cover it"), EX_PRIVATE),
            ApiError::Teach { status, error, example } => (*status, error.clone(), *example),
            ApiError::Bad(m) => (StatusCode::BAD_REQUEST, m.clone(), EX_LOG),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found; new here? GET /llms.txt is the quickstart".into(), EX_START),
            ApiError::Auth(e @ (AuthError::Unauthorized | AuthError::Expired)) => (StatusCode::UNAUTHORIZED, e.to_string(), EX_TOKEN),
            ApiError::Auth(e @ AuthError::Forbidden(_)) => (StatusCode::FORBIDDEN, e.to_string(), EX_LOG),
            ApiError::Auth(e @ AuthError::Conflict(_)) => (StatusCode::CONFLICT, e.to_string(), EX_CREATE),
            ApiError::Auth(e @ AuthError::Quota(_)) => (StatusCode::PAYLOAD_TOO_LARGE, e.to_string(), EX_START),
            ApiError::Auth(e @ AuthError::DiskFull(_)) => (StatusCode::INSUFFICIENT_STORAGE, e.to_string(), EX_START),
            ApiError::Auth(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), EX_LOG),
            ApiError::Read(e @ (ReadError::UnknownRun(_) | ReadError::UnknownKey { .. })) => (StatusCode::NOT_FOUND, e.to_string(), EX_READ),
            ApiError::Read(e @ (ReadError::TooLarge { .. } | ReadError::LoadTooLarge { .. } | ReadError::Estimate { .. } | ReadError::TooManySteps { .. })) => (StatusCode::PAYLOAD_TOO_LARGE, e.to_string(), EX_READ),
            ApiError::Read(e @ ReadError::Busy) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string(), EX_READ),
            ApiError::Read(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), EX_READ),
            ApiError::Ingest(e @ IngestError::State(S::UnknownRun(_))) => (StatusCode::NOT_FOUND, e.to_string(), EX_LOG),
            ApiError::Ingest(e @ IngestError::State(S::InvalidRunName(_) | S::Obs(_))) => (StatusCode::BAD_REQUEST, e.to_string(), EX_LOG),
            ApiError::Ingest(e @ IngestError::Overloaded) => (StatusCode::SERVICE_UNAVAILABLE, format!("{e}; retry after a short backoff"), EX_LOG),
            ApiError::Ingest(e @ IngestError::Timeout) => (StatusCode::GATEWAY_TIMEOUT, format!("{e}; retry after a short backoff"), EX_LOG),
            ApiError::Ingest(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), EX_LOG),
        };
        let help = "start with GET /llms.txt (quickstart); GET /api/v1 is the full API reference ($OBS is the server URL, $MODGRAD_TOKEN your token)";
        let mut body = json!({ "error": msg, "example": example, "help": help, "message": format!("{msg}\nExample: {example}\nHelp: {help}") });
        if let ApiError::Private { signed_out, .. } = &self {
            body["code"] = json!(if *signed_out { "signed_out" } else { "forbidden" });
        }
        if let ApiError::Auth(AuthError::Quota(_)) = &self {
            body["code"] = json!("quota_exceeded");
        }
        if let ApiError::Auth(AuthError::DiskFull(_)) = &self {
            body["code"] = json!("insufficient_storage");
        }
        let mut r = (code, axum::Json(body)).into_response();
        if code == StatusCode::INSUFFICIENT_STORAGE {
            r.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from_static("300"));
        }
        if code == StatusCode::UNAUTHORIZED {
            r.headers_mut().insert(header::WWW_AUTHENTICATE, header::HeaderValue::from_static("Bearer"));
        }
        r
    }
}

impl ApiError {
    /// Recover the typed error from an [`Authed`] / ingest stack error.
    pub fn from_box(e: crate::BoxError) -> ApiError {
        match e.downcast::<AuthError>() {
            Ok(a) => ApiError::Auth(*a),
            Err(e) => ApiError::Ingest(IngestError::classify(e)),
        }
    }
}

type ApiResult = Result<Response, ApiError>;

async fn ingest(st: &AppState, req: IngestRequest) -> Result<IngestResponse, ApiError> {
    st.ingest.clone().oneshot(req).await.map_err(|e| ApiError::Ingest(IngestError::classify(e)))
}

async fn read(st: &AppState, req: ReadRequest) -> Result<ReadResponse, ApiError> {
    st.read.clone().oneshot(req).await.map_err(ApiError::Read)
}

fn ok_json(v: Value) -> ApiResult {
    Ok(axum::Json(v).into_response())
}

fn wants_frames(h: &HeaderMap) -> bool {
    h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains(wire::CONTENT_TYPE))
}

fn frames_response(bytes: impl Into<axum::body::Bytes>) -> Response {
    let bytes: axum::body::Bytes = bytes.into();
    ([(header::CONTENT_TYPE, wire::CONTENT_TYPE)], bytes).into_response()
}

/// `[f64]` as a JSON array with `null` for NaN/inf, serialised straight to the output: no
/// `Value` per cell (review r13: the columns were built as trees after the permit was dropped).
pub(crate) struct Nums<'a>(pub &'a [f64]);

impl serde::Serialize for Nums<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(self.0.len()))?;
        for &x in self.0 {
            if x.is_finite() {
                seq.serialize_element(&x)?;
            } else {
                seq.serialize_element(&())?;
            }
        }
        seq.end()
    }
}

/// `{key: [..]}` over a history block's columns.
struct Columns<'a>(&'a [(String, Vec<f64>)]);

impl serde::Serialize for Columns<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, c) in self.0 {
            m.serialize_entry(k, &Nums(c))?;
        }
        m.end()
    }
}

#[derive(serde::Serialize)]
struct HistoryOut<'a> {
    run: &'a str,
    steps: &'a [u64],
    t: Nums<'a>,
    columns: Columns<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unknown_keys: Option<&'a [&'a str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keys: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

/// A JSON body of `v`, built under `hold` (the read-budget permit) and charged to the in-flight
/// budget before it is returned (review r15: the permit no longer waits for the send).
async fn held_json<T: serde::Serialize>(v: &T, cells: usize, hold: &crate::read::Hold) -> ApiResult {
    let mut buf = Vec::with_capacity(cells.saturating_mul(12).min(64 << 20));
    serde_json::to_writer(&mut buf, v).map_err(|e| ApiError::Bad(e.to_string()))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], crate::read::seal(buf, hold).await.map_err(ApiError::Read)?).into_response())
}

/// JSON item -> [`Item`]: a number, `{"histogram":{"edges","counts"}}`,
/// or `{"tensor":{"shape", "data" | "b64"}}`.
pub(crate) fn parse_item(v: &Value) -> Result<Item, ApiError> {
    if let Some(x) = v.as_f64() {
        return Ok(Item::Scalar(x));
    }
    if v.is_null() {
        return Ok(Item::Scalar(f64::NAN));
    }
    if let Some(h) = v.get("histogram") {
        let edges: Vec<f64> = serde_json::from_value(h["edges"].clone()).map_err(|e| ApiError::Bad(format!("histogram.edges: {e}")))?;
        let counts: Vec<f32> = serde_json::from_value(h["counts"].clone()).map_err(|e| ApiError::Bad(format!("histogram.counts: {e}")))?;
        return Ok(Item::Histogram(Histogram { edges, counts }));
    }
    if let Some(t) = v.get("tensor") {
        let shape: Vec<usize> = serde_json::from_value(t["shape"].clone()).map_err(|e| ApiError::Bad(format!("tensor.shape: {e}")))?;
        if shape.len() > modgrad_obs::MAX_SHAPE_DIMS {
            return Err(ApiError::Bad(format!("tensor.shape has {} dimensions, over the cap of {}; drop size-1 dimensions (review r13)", shape.len(), modgrad_obs::MAX_SHAPE_DIMS)));
        }
        return Ok(Item::Tensor(Tensor { shape, data: parse_data(t)? }));
    }
    Err(ApiError::Bad(format!("unsupported item value: {v}")))
}

fn parse_data(v: &Value) -> Result<Vec<f32>, ApiError> {
    if let Some(b) = v.get("b64").and_then(|b| b.as_str()) {
        let bytes = base64::engine::general_purpose::STANDARD.decode(b).map_err(|e| ApiError::Bad(format!("b64: {e}")))?;
        if bytes.len() % 4 != 0 {
            return Err(ApiError::Bad("b64 length not a multiple of 4".into()));
        }
        return Ok(bytes.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect());
    }
    serde_json::from_value(v["data"].clone()).map_err(|e| ApiError::Bad(format!("data: {e}")))
}

fn opt_t(v: &Value) -> Option<f64> {
    v.get("t").and_then(|t| t.as_f64())
}

fn step_of(v: &Value) -> Result<u64, ApiError> {
    v["step"].as_u64().ok_or_else(|| ApiError::Bad("step (non-negative integer) required".into()))
}

// ------------------------------------------------------------ ingest routes

/// A JSON body for the `--dev` routes, read and parsed under the bounds of [`crate::bounded`]
/// (review r16: `Json<Value>` built any tree up to 2 MiB). An empty body is `Null`. The
/// reservation lives as long as the handler.
struct Lim(Value, crate::bounded::Reservation);

#[axum::async_trait]
impl axum::extract::FromRequest<AppState> for Lim {
    type Rejection = ApiError;
    async fn from_request(req: axum::extract::Request, _: &AppState) -> Result<Lim, ApiError> {
        let (parts, body) = req.into_parts();
        let bytes = crate::v1::read_body(&parts.headers, body, crate::v1::MAX_BODY).await?;
        let r = crate::bounded::reserve(bytes.len(), &crate::bounded::Limits::DEV).await?;
        Ok(Lim(crate::v1::parse_body_with(&bytes, &crate::bounded::Limits::DEV)?, r))
    }
}

async fn create_run(AxState(st): AxState<AppState>, Lim(b, _parse): Lim) -> ApiResult {
    let name = b["name"].as_str().ok_or_else(|| ApiError::Bad("name required".into()))?.to_string();
    let project = b["project"].as_str().map(String::from);
    match ingest(&st, IngestRequest::CreateRun { name, project, config: b.get("config").cloned().unwrap_or(Value::Null), meta: b.get("meta").cloned() }).await? {
        IngestResponse::Created { run } => Ok((StatusCode::CREATED, axum::Json(json!({ "run": run }))).into_response()),
        other => ok_json(json!({ "response": format!("{other:?}") })),
    }
}

fn log_request(run: &str, b: &Value) -> Result<IngestRequest, ApiError> {
    let items = b["items"].as_object().ok_or_else(|| ApiError::Bad("items object required".into()))?;
    let items = items.iter().map(|(k, v)| Ok((k.clone(), parse_item(v)?))).collect::<Result<Vec<_>, ApiError>>()?;
    Ok(IngestRequest::Log { run: run.to_string(), step: step_of(b)?, t: opt_t(b), items })
}

/// Body: one `{step, t?, items}` or an array of them. An array is sent as
/// concurrent requests so the batch layer can group them into one append.
async fn log(AxState(st): AxState<AppState>, Path(run): Path<String>, Lim(b, _parse): Lim) -> ApiResult {
    let bodies: Vec<Value> = match b {
        Value::Array(a) => a,
        one => vec![one],
    };
    let reqs = bodies.iter().map(|b| log_request(&run, b)).collect::<Result<Vec<_>, _>>()?;
    let n = reqs.len();
    let mut set = tokio::task::JoinSet::new();
    for (i, r) in reqs.into_iter().enumerate() {
        let st = st.clone();
        set.spawn(async move { (i, ingest(&st, r).await) });
    }
    while let Some(res) = set.join_next().await {
        let (_, r) = res.map_err(|e| ApiError::Bad(e.to_string()))?;
        r?;
    }
    ok_json(json!({ "accepted": n }))
}

async fn log_array(AxState(st): AxState<AppState>, Path(run): Path<String>, Lim(b, _parse): Lim) -> ApiResult {
    let shape: Vec<usize> = serde_json::from_value(b["shape"].clone()).map_err(|e| ApiError::Bad(format!("shape: {e}")))?;
    let labels = match b.get("labels") {
        Some(l) if !l.is_null() => Some(parse_data(l)?),
        _ => None,
    };
    let req = IngestRequest::LogArray {
        run,
        step: step_of(&b)?,
        t: opt_t(&b),
        key: b["key"].as_str().ok_or_else(|| ApiError::Bad("key required".into()))?.to_string(),
        kind: b["kind"].as_str().unwrap_or("tensor").to_string(),
        shape,
        data: parse_data(&b)?,
        labels,
    };
    ingest(&st, req).await?;
    ok_json(json!({ "accepted": 1 }))
}

async fn event(AxState(st): AxState<AppState>, Path(run): Path<String>, Lim(b, _parse): Lim) -> ApiResult {
    let text = b["text"].as_str().ok_or_else(|| ApiError::Bad("text required".into()))?.to_string();
    ingest(&st, IngestRequest::Event { run, step: step_of(&b)?, t: opt_t(&b), text }).await?;
    ok_json(json!({ "accepted": 1 }))
}

async fn finish(AxState(st): AxState<AppState>, Path(run): Path<String>, Lim(body, _parse): Lim) -> ApiResult {
    let summary = body.get("summary").cloned().unwrap_or(Value::Null);
    ingest(&st, IngestRequest::Finish { run, summary }).await?;
    ok_json(json!({ "finished": true }))
}

// ------------------------------------------------------------ read routes

/// Runs one index response lists: in one project, and across projects.
pub const MAX_INDEX_PROJECT: usize = 2000;
pub const MAX_INDEX_ALL: usize = 200;

/// Which runs a listing request may show: the project it is scoped to (the `project` query, else
/// the one its project token names) and the viewer. `/api/index` and `/api/v1/manifests` both
/// list through this, so what one shows the other shows (and no more).
pub(crate) struct Listing {
    pub project: Option<String>,
    viewer: crate::account::Viewer,
}

impl Listing {
    /// Resolve the scope of a request and refuse (401/403) a project it may not read.
    pub fn of(st: &AppState, q: &HashMap<String, String>, h: &HeaderMap) -> Result<Listing, ApiError> {
        // anonymous projects are listed only when asked for by name (their board
        // URL) or by a project token, which scopes the list to its project
        let project = q.get("project").cloned().or_else(|| match st.auth.cred(crate::v1::bearer(h).as_deref()) {
            Ok(crate::auth::Cred::Project(p)) => Some(p),
            _ => None,
        });
        if let Some(p) = &project {
            st.guard(h, p)?;
        }
        // private projects only for their owner or a token for them
        Ok(Listing { project, viewer: crate::portal::viewer(st, h) })
    }

    pub fn keeps(&self, st: &AppState, id: &str) -> bool {
        let listed = match &self.project {
            Some(p) => id.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('/')),
            None => !id.starts_with(crate::auth::ANON_PREFIX),
        };
        listed && st.auth.readable_run(id, &self.viewer).ok()
    }

    /// Ids of the snapshot's runs this request lists, sorted; `filter` is the `filter` query.
    pub fn ids(&self, st: &AppState, filter: Option<&str>) -> Vec<String> {
        let snap = st.read.snapshot();
        let mut ids: Vec<String> = snap.runs.keys().filter(|id| filter.is_none_or(|f| id.contains(f)) && self.keeps(st, id)).cloned().collect();
        ids.sort();
        ids
    }
}

pub(crate) async fn index(AxState(st): AxState<AppState>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> ApiResult {
    let scope = Listing::of(&st, &q, &h)?;
    let project = scope.project.clone();
    // pick the runs from the snapshot first (names only), so nothing that will not be shown is
    // loaded; a listing across projects is capped (review r3b: it parsed every run on the server)
    let filter = q.get("filter").cloned().or_else(|| project.as_ref().map(|p| format!("{p}/")));
    let snap = st.read.snapshot();
    // `?id=<run>`: that run's entry alone (an exact id, not a substring filter; review r14: a
    // caller that wanted one entry got every run whose id contains its name)
    let mut ids = match q.get("id") {
        Some(id) => {
            let known = st.read.snapshot().runs.contains_key(id.as_str());
            if known && (scope.keeps(&st, id) || st.guard(&h, id).is_ok()) { vec![id.clone()] } else { Vec::new() }
        }
        None => scope.ids(&st, filter.as_deref()),
    };
    let total = ids.len();
    let cap = if project.is_some() { MAX_INDEX_PROJECT } else { MAX_INDEX_ALL };
    if ids.len() > cap {
        // the most recently written ones (metrics file time)
        let when = |id: &String| std::fs::metadata(snap.runs[id].dir.join("metrics.jsonl")).and_then(|m| m.modified()).ok();
        ids.sort_by_cached_key(|id| std::cmp::Reverse(when(id)));
        ids.truncate(cap);
        ids.sort();
    }
    let asked = ids.len();
    match read(&st, ReadRequest::ListRuns { filter: None, only: Some(ids) }).await? {
        ReadResponse::Runs(runs) => {
            // the entries are spliced in as the text they were cached as (review r13)
            let rest = json!({ "generated_unix": modgrad_obs::now_unix(), "total": total, "truncated": runs.len() < asked, "errors": [], "server": true, "project": project, "dev": st.auth.dev() }).to_string();
            let mut body = String::with_capacity(runs.iter().map(|r| r.len() + 1).sum::<usize>() + rest.len() + 16);
            body.push_str("{\"runs\":[");
            for (i, r) in runs.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(r);
            }
            body.push_str("],");
            body.push_str(&rest[1..]);
            Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
        }
        _ => Err(ApiError::NotFound),
    }
}

pub(crate) async fn config(AxState(st): AxState<AppState>, Path(run): Path<String>, h: HeaderMap) -> ApiResult {
    st.guard(&h, &run)?;
    match read(&st, ReadRequest::Config(run)).await? {
        ReadResponse::Config(v) => ok_json(v),
        _ => Err(ApiError::NotFound),
    }
}

pub(crate) async fn summary(AxState(st): AxState<AppState>, Path(run): Path<String>, h: HeaderMap) -> ApiResult {
    st.guard(&h, &run)?;
    match read(&st, ReadRequest::Summary(run)).await? {
        ReadResponse::Summary(v) => ok_json(v.unwrap_or(Value::Null)),
        _ => Err(ApiError::NotFound),
    }
}

pub(crate) async fn events(AxState(st): AxState<AppState>, Path(run): Path<String>, h: HeaderMap) -> ApiResult {
    st.guard(&h, &run)?;
    match read(&st, ReadRequest::Events(run)).await? {
        ReadResponse::Events(v) => ok_json(json!(v)),
        _ => Err(ApiError::NotFound),
    }
}

fn range_of(q: &HashMap<String, String>) -> std::ops::Range<u64> {
    let p = |k: &str, d: u64| q.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
    p("from", 0)..p("to", u64::MAX)
}

/// Keys one history request may ask for.
pub const MAX_HISTORY_KEYS: usize = 256;
/// Steps one arrays request may list.
pub const MAX_ARRAY_STEPS: usize = 1000;

/// `?keys=a,b&from=&to=&stride=`; JSON `{steps,t,columns:{k:[…]}}` or frames.
pub(crate) async fn history(AxState(st): AxState<AppState>, Path(run): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> ApiResult {
    st.guard(&h, &run)?;
    // each asked key is a full column: once each, and a bounded number (review r8)
    let mut keys: Vec<String> = Vec::new();
    for k in q.get("keys").map(|k| k.split(',').filter(|s| !s.is_empty())).into_iter().flatten() {
        if !keys.iter().any(|x| x == k) {
            keys.push(k.to_string());
        }
    }
    if keys.len() > MAX_HISTORY_KEYS {
        return Err(ApiError::Bad(format!("at most {MAX_HISTORY_KEYS} keys per request")));
    }
    let stride = q.get("stride").and_then(|s| s.parse().ok()).unwrap_or(1);
    let asked = keys.clone();
    let ReadResponse::History(b) = read(&st, ReadRequest::History { run: run.clone(), keys, range: range_of(&q), stride }).await? else { return Err(ApiError::NotFound) };
    // asked-for keys the run does not have (no column is built for them): an error when none
    // exist, else listed
    let unknown: Vec<&str> = asked.iter().map(String::as_str).filter(|k| !b.known.iter().any(|x| x == k)).collect();
    if !unknown.is_empty() && unknown.len() == asked.len() && !b.known.is_empty() {
        return Err(ApiError::Teach { status: StatusCode::NOT_FOUND, error: unknown_keys_message(&run, &unknown, &b.known), example: r#"curl "$OBS/api/v1/runs/my-project/my-run/history"   # no ?keys= returns every key"# });
    }
    if wants_frames(&h) {
        let n = b.steps.len();
        let mut frames = vec![
            Frame { name: "step".into(), shape: vec![n], data: FrameData::F64(b.steps.iter().map(|&s| s as f64).collect()) },
            Frame { name: "t".into(), shape: vec![n], data: FrameData::F64(b.t.clone()) },
        ];
        for (k, col) in &b.columns {
            frames.push(Frame { name: k.clone(), shape: vec![n], data: FrameData::F32(col.iter().map(|&v| v as f32).collect()) });
        }
        return Ok(frames_response(crate::read::seal(wire::encode(&frames, json!({ "run": run })), &b.hold).await.map_err(ApiError::Read)?));
    }
    let miss = !unknown.is_empty();
    let out = HistoryOut {
        run: &run,
        steps: &b.steps,
        t: Nums(&b.t),
        columns: Columns(&b.columns),
        unknown_keys: miss.then_some(&unknown[..]),
        keys: miss.then_some(&b.known[..]),
        note: miss.then(|| unknown_keys_message(&run, &unknown, &b.known)),
    };
    // the permit covers the columns and the text built from them; the send is charged apart (review r15)
    held_json(&out, b.steps.len() * (b.columns.len() + 1), &b.hold).await
}

/// How a printed name becomes a key, for matching a caller's guess:
/// lower case, runs of anything but `[a-z0-9/.]` -> `_`.
fn key_shape(k: &str) -> String {
    let mut out = String::new();
    for c in k.trim().chars().map(|c| c.to_ascii_lowercase()) {
        if c.is_ascii_alphanumeric() || c == '/' || c == '.' {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// "run r has no key "train loss" (did you mean "train_loss"?); its keys: …"
fn unknown_keys_message(run: &str, unknown: &[&str], known: &[String]) -> String {
    let guesses: Vec<String> = unknown.iter().map(|u| match known.iter().find(|k| key_shape(k) == key_shape(u)) {
        Some(k) => format!("{u:?} (did you mean {k:?}?)"),
        None => format!("{u:?}"),
    }).collect();
    const MAX: usize = 50;
    let list: Vec<&str> = known.iter().take(MAX).map(String::as_str).collect();
    let more = if known.len() > MAX { format!(" … and {} more", known.len() - MAX) } else { String::new() };
    format!("run {run} has no key {}; its keys: {}{more}. Printed names become keys in lower case with spaces and '-' as '_' (\"train loss\" -> train_loss); JSON keys are kept as sent, nested objects joined with '/'", guesses.join(", "), list.join(", "))
}

/// Same schema as the static `metrics/<key>.json`. `?max_points=N` picks
/// every k-th row (selection, not averaging) so at most ~N come back.
pub(crate) async fn metric(AxState(st): AxState<AppState>, Path((run, key)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> ApiResult {
    st.guard(&h, &run)?;
    let ReadResponse::History(full) = read(&st, ReadRequest::History { run: run.clone(), keys: vec![key.clone()], range: range_of(&q), stride: 1 }).await? else { return Err(ApiError::NotFound) };
    let n = full.steps.len();
    let stride = q.get("max_points").and_then(|m| m.parse::<usize>().ok()).filter(|&m| m > 0).map(|m| n.div_ceil(m)).unwrap_or(1).max(1);
    // an unknown key has no column (review r8): a 404, not a panic (review r10)
    let Some((_, col)) = full.columns.first() else { return Err(ApiError::Read(ReadError::UnknownKey { run, key })) };
    let pick: Vec<usize> = (0..n).filter(|i| i % stride == 0 || i + 1 == n).collect();
    #[derive(serde::Serialize)]
    struct MetricOut<'a> {
        key: &'a str,
        step: Vec<u64>,
        value: Nums<'a>,
        stride: usize,
    }
    let value: Vec<f64> = pick.iter().map(|&i| col[i]).collect();
    held_json(&MetricOut { key: &key, step: pick.iter().map(|&i| full.steps[i]).collect(), value: Nums(&value), stride }, pick.len() * 2, &full.hold).await
}

/// Same schema as the static `arrays/<key>.json` (plus `offset`).
/// `?steps=1,2&lo=&hi=&max_steps=`; frames when asked.
pub(crate) async fn arrays(AxState(st): AxState<AppState>, Path((run, key)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> ApiResult {
    st.guard(&h, &run)?;
    let steps: Option<std::collections::BTreeSet<u64>> = q.get("steps").map(|s| s.split(',').filter_map(|x| x.parse().ok()).take(MAX_ARRAY_STEPS).collect());
    let index_range = match (q.get("lo").and_then(|v| v.parse().ok()), q.get("hi").and_then(|v| v.parse().ok())) {
        (None, None) => None,
        (lo, hi) => Some(lo.unwrap_or(0)..hi.unwrap_or(usize::MAX)),
    };
    let ReadResponse::Arrays { key, mut blocks } = read(&st, ReadRequest::Arrays { run: run.clone(), key, steps, index_range }).await? else { return Err(ApiError::NotFound) };
    if let Some(m) = q.get("max_steps").and_then(|m| m.parse::<usize>().ok()).filter(|&m| m >= 2) {
        let n = blocks.len();
        if n > m {
            let mut keep: Vec<usize> = (0..m - 1).map(|i| i * (n - 1) / (m - 1)).collect();
            keep.push(n - 1);
            keep.dedup();
            blocks = keep.into_iter().map(|i| blocks[i].clone()).collect();
        }
    }
    if wants_frames(&h) {
        let frames: Vec<Frame> = blocks.iter().map(|b| Frame { name: format!("{key}@{}", b.step), shape: if b.offset == 0 && modgrad_obs::shape_len(&b.shape) == Some(b.data.len()) { b.shape.clone() } else { vec![b.data.len()] }, data: FrameData::F32(b.data.clone()) }).collect();
        let meta = json!({ "run": run, "key": key, "kind": blocks.first().map(|b| b.kind.clone()), "steps": blocks.iter().map(|b| b.step).collect::<Vec<_>>(), "offsets": blocks.iter().map(|b| b.offset).collect::<Vec<_>>(), "shapes": blocks.iter().map(|b| b.shape.clone()).collect::<Vec<_>>() });
        return Ok(frames_response(wire::encode(&frames, meta)));
    }
    let kind = blocks.first().map(|b| b.kind.clone()).unwrap_or_default();
    let mut v = json!({
        "key": key, "kind": kind,
        "step": blocks.iter().map(|b| b.step).collect::<Vec<_>>(),
        "shape": blocks.iter().map(|b| b.shape.clone()).collect::<Vec<_>>(),
        "offset": blocks.iter().map(|b| b.offset).collect::<Vec<_>>(),
        "b64": blocks.iter().map(|b| modgrad_obs::encode_f32(&b.data)).collect::<Vec<_>>(),
    });
    if kind == "histogram" {
        v["edges"] = json!(blocks.iter().map(|b| b.edges.clone()).collect::<Vec<_>>());
    }
    if blocks.iter().any(|b| b.labels.is_some()) {
        v["labels_b64"] = json!(blocks.iter().map(|b| b.labels.as_ref().map(|l| modgrad_obs::encode_f32(l))).collect::<Vec<_>>());
    }
    ok_json(v)
}

// ------------------------------------------------------------ static files

fn content_type(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => "application/octet-stream",
    }
}

/// Paths the app routes itself (the sign-in links point at `/login`);
/// they serve the same page as `/`.
const APP_PATHS: &[&str] = &[
    "login", "account", "claim", "explore", "trials", "new",
    "runs", "arrays", "cross", "samples", "evals", "chase", "research",
];

const VIEW_TABS: &[&str] = &["runs", "arrays", "cross", "samples", "evals", "chase", "research"];

fn has_asset_ext(s: &str) -> bool {
    s.ends_with(".json") || s.ends_with(".js") || s.ends_with(".mjs") || s.ends_with(".wasm") || s.ends_with(".css")
}

fn is_spa_route(rel: &str) -> bool {
    if rel.is_empty() || APP_PATHS.contains(&rel) {
        return true;
    }
    let segs: Vec<&str> = rel.split('/').collect();
    if segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return false;
    }
    match segs.as_slice() {
        ["p", proj] => *proj != "api" && !has_asset_ext(proj),
        ["p", proj, tab] => *proj != "api" && VIEW_TABS.contains(tab),
        ["b", board] => !has_asset_ext(board),
        ["b", _board, tab] => VIEW_TABS.contains(tab),
        ["u", handle] => !has_asset_ext(handle),
        ["trials", _proj, slug] => !has_asset_ext(slug),
        ["r", rest @ ..] if (1..=4).contains(&rest.len()) => {
            if rest.iter().any(|s| *s == "api" || has_asset_ext(s)) {
                return false;
            }
            if rest.len() == 4 && !VIEW_TABS.contains(&rest[3]) {
                return false;
            }
            true
        }
        _ => false,
    }
}

/// First path segments that are never a W&B entity: the server's own routes and the app's and a
/// store root's static directories.
const NOT_ENTITIES: &[&str] = &[
    "api", "auth", "files", "graphql", "mcp", "docs", "assets", "pkg", "pkg-mt",
    "runs", "boards", "login", "account", "claim", "static",
    "p", "r", "b", "u", "explore", "trials", "new", "arrays", "cross", "samples", "evals", "chase", "research",
];

/// The board a link printed by the `wandb` SDK means, as a path relative to that link
/// (crate::wandb): `<entity>/<project>/runs/<id>` ("View run at") is the run on its project's
/// board, `<entity>/<project>` ("View project at") the project's board. `None` for anything else:
/// the project must be a project name (`anon-…` or [`crate::account::check_project_name`]), the
/// entity a plain name and not one of [`NOT_ENTITIES`], the run id one run-name segment. The
/// target is relative, so it lands on the app under any reverse-proxy mount and never on another host.
pub fn wandb_link(rel: &str) -> Option<String> {
    let segs: Vec<&str> = rel.split('/').collect();
    let plain = |s: &str| !s.is_empty() && s.len() <= 128 && !s.starts_with('.') && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c));
    let project = |p: &str| crate::account::check_project_name_anon(p) || crate::account::check_project_name(p).is_ok();
    let (entity, proj) = (*segs.first()?, *segs.get(1)?);
    if !plain(entity) || NOT_ENTITIES.contains(&entity) || !project(proj) {
        return None;
    }
    match segs[2..] {
        [] => Some(format!("../#project={proj}")),
        ["runs", id] if plain(id) && crate::state::valid_run_name(&format!("{proj}/{id}")) => Some(format!("../../../#project={proj}&run={proj}/{id}")),
        _ => None,
    }
}

async fn static_file(AxState(st): AxState<AppState>, method: axum::http::Method, uri: Uri, h: HeaderMap) -> ApiResult {
    let rel = uri.path().trim_start_matches('/');
    // `/` for a client that did not ask for HTML (curl, agents' fetchers):
    // the plain-text quickstart; browsers get the app, which links to it too
    let root_page = rel.is_empty();
    if root_page && (st.static_dir.is_none() || crate::onboard::wants_text(&h)) {
        return Ok(crate::onboard::quickstart(&st, &h));
    }
    let Some(root) = &st.static_dir else { return Err(ApiError::NotFound) };
    // one spelling per file: no empty, `.` or `..` segments, before any check reads the path
    // (`Path::components` drops `//` and `/./`, so `runs/p/r//files/x.html` would pass the
    // checks below as written and still open the file)
    if !rel.is_empty() && rel.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(ApiError::NotFound);
    }
    // a browser following a link the wandb SDK printed (`View run at <server>/<entity>/<project>/runs/<id>`):
    // the board. Only where no route answered and no file is, for GET/HEAD from a browser
    if (method == axum::http::Method::GET || method == axum::http::Method::HEAD) && !crate::onboard::wants_text(&h) {
        if let Some(to) = wandb_link(rel).filter(|_| !root.join(rel).is_file()) {
            let mut r = axum::response::Redirect::to(&to).into_response();
            r.headers_mut().insert(header::VARY, header::HeaderValue::from_static("Accept"));
            return Ok(r);
        }
    }
    // `/`: the obs root's dashboard.html, or the app's own index.html (obs/web/dist)
    let spa = rel.is_empty() || (!root.join(rel).is_file() && is_spa_route(rel));
    let inject_base = spa;
    let rel = if !spa { rel } else if root.join("dashboard.html").is_file() { "dashboard.html" } else { "index.html" };
    // secrets never, whatever the static dir is; and when it is the store root itself (a server
    // run without a built app), only what the static dashboard reads (review r5: the SSH host
    // key was served at /ssh_host_ed25519)
    let first = rel.split('/').next().unwrap_or("");
    if first.starts_with(crate::ssh::HOST_KEY_FILE) || first.contains(".sqlite") || first.starts_with(".obs-") {
        return Err(ApiError::NotFound);
    }
    let store_root = root.canonicalize().ok() == st.read.snapshot().root.canonicalize().ok();
    if store_root && !matches!(first, "dashboard.html" | "index.html" | "index.json" | "pkg" | "runs" | "boards") {
        return Err(ApiError::NotFound);
    }
    // a store root served as files: its runs and boards read like the API
    if let Some(rest) = rel.strip_prefix("runs/").or_else(|| rel.strip_prefix("boards/")) {
        st.guard(&h, rest).map_err(|_| ApiError::NotFound)?;
    }
    // uploaded run files are downloads (crate::files), never pages on this origin
    if crate::files::under_run_files(&st, rel) {
        return Err(ApiError::NotFound);
    }
    // no traversal: every component must be a plain name
    let path = std::path::Path::new(rel);
    // and no dotfiles (the metadata store lives at <root>/.obs-meta.sqlite)
    if path.components().any(|c| !matches!(c, std::path::Component::Normal(n) if !n.to_string_lossy().starts_with('.'))) {
        return Err(ApiError::NotFound);
    }
    let full = root.join(path);
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&full).map(|b| (b, full))).await.map_err(|e| ApiError::Bad(e.to_string()))?;
    match bytes {
        Ok((b, full)) => {
            let body_bytes = if inject_base && content_type(&full).starts_with("text/html") {
                let s = String::from_utf8_lossy(&b);
                if !s.contains("<base ") {
                    if let Some(pos) = s.find("<head>") {
                        let mut out = String::with_capacity(s.len() + 18);
                        out.push_str(&s[..pos + 6]);
                        out.push_str("<base href=\"/\">");
                        out.push_str(&s[pos + 6..]);
                        out.into_bytes()
                    } else {
                        b
                    }
                } else {
                    b
                }
            } else {
                b
            };
            let mut r = ([(header::CONTENT_TYPE, content_type(&full))], Body::from(body_bytes)).into_response();
            if root_page {
                crate::onboard::add_help_link(&mut r, &st.base_url(&h));
            }
            Ok(r)
        }
        Err(_) => Err(ApiError::NotFound),
    }
}

/// The legacy unversioned write routes carry no credentials, so they
/// exist only in dev mode; the v1 routes (`crate::v1`) are authenticated.
/// The app's content security policy: its own scripts (and wasm), its own
/// API, no framing (review r4a: the server sent no headers of its own, so a
/// self-hosted image had none).
pub const APP_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

const COOP: header::HeaderName = header::HeaderName::from_static("cross-origin-opener-policy");
const COEP: header::HeaderName = header::HeaderName::from_static("cross-origin-embedder-policy");
const CORP: header::HeaderName = header::HeaderName::from_static("cross-origin-resource-policy");

/// Security headers on every response, unless a handler set its own (file
/// downloads carry a sandboxing CSP): nosniff and a referrer policy always;
/// the app's CSP, no framing and cross-origin isolation (COOP `same-origin`
/// with COEP `require-corp`, which the wasm reader's thread pool needs) on
/// HTML, and no-store on it (the shell; not the hashed assets); COEP and CORP
/// `same-origin` on the app's files; no-store on API responses, which may be
/// authenticated.
async fn headers_layer(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let api = req.uri().path().contains("/api/") || req.uri().path().starts_with("/graphql") || req.uri().path().starts_with("/files/");
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    let set = |h: &mut HeaderMap, k: header::HeaderName, v: &'static str| {
        if !h.contains_key(&k) {
            h.insert(k, header::HeaderValue::from_static(v));
        }
    };
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(h, header::REFERRER_POLICY, "strict-origin-when-cross-origin");
    let html = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/html"));
    if html {
        // the app's own page (a handler that set a CSP of its own, e.g. a file download, is not it)
        let app_page = !h.contains_key(header::CONTENT_SECURITY_POLICY);
        set(h, header::CONTENT_SECURITY_POLICY, APP_CSP);
        set(h, header::X_FRAME_OPTIONS, "DENY");
        if app_page {
            // cross-origin isolation: the run worker's thread pool needs SharedArrayBuffer
            set(h, COOP, "same-origin");
            // the page is a small shell, fetched again on every visit; no-store also keeps it out of
            // the back/forward cache where browsers honour that, so Back loads it afresh (defence in
            // depth for review r25, R25-01: the page itself ends a waiting login on a bfcache restore).
            // The hashed assets it loads carry no cache header here and are not affected.
            set(h, header::CACHE_CONTROL, "no-store");
        }
    }
    // COEP on everything the app serves, not only its HTML: a worker (and the workers it starts)
    // must itself carry it, and its script is a static file. CORP says the app's own files are
    // for its own origin; the API is read by other origins' clients, so it is left alone.
    set(h, COEP, "require-corp");
    if !api {
        set(h, CORP, "same-origin");
    }
    if api {
        set(h, header::CACHE_CONTROL, "no-store");
    }
    r
}

pub fn router(st: AppState) -> Router {
    let mut r = Router::new().route("/api/index", get(index)).route("/api/v1/explore", get(crate::explore::explore));
    if st.mcp_self.is_some() {
        // a tool call is a few hundred bytes; the cap bounds what 32 parallel callers hold (review r13)
        r = r.route("/mcp", post(crate::mcp_http::post_mcp).get(crate::mcp_http::get_mcp).layer(axum::extract::DefaultBodyLimit::max(crate::mcp_http::MAX_MCP_BODY)));
    }
    if st.auth.dev() {
        r = r
            .route("/api/runs", post(create_run))
            .route("/api/runs/:run/log", post(log))
            .route("/api/runs/:run/array", post(log_array))
            .route("/api/runs/:run/event", post(event))
            .route("/api/runs/:run/finish", post(finish));
    }
    r.merge(crate::v1::routes())
        .merge(crate::onboard::routes())
        .merge(crate::wandb::routes())
        .merge(crate::portal::routes(st.clone()))
        .merge(crate::extroutes::routes())
        .merge(crate::trials::routes())
        .route("/api/runs/:run/config", get(config))
        .route("/api/runs/:run/summary", get(summary))
        .route("/api/runs/:run/events", get(events))
        .route("/api/runs/:run/history", get(history))
        .route("/api/runs/:run/metrics/:key", get(metric))
        .route("/api/runs/:run/arrays/:key", get(arrays))
        .fallback(static_file)
        .layer(axum::middleware::from_fn_with_state(st.clone(), crate::upload::gate_layer))
        .layer(axum::middleware::from_fn(headers_layer))
        .layer(axum::middleware::from_fn_with_state(st.clone(), crate::portal::rate_layer))
        .with_state(st)
}
