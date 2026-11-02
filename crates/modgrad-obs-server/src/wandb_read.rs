//! The W&B door's read side: what `wandb.Api()` asks over `POST /graphql`.
//!
//! * `Runs` (filters, order, cursor pages), `Run`, `RunState`: run nodes
//!   built from the run's `config.json` / `summary.json` (config and summary
//!   as JSON strings, as W&B sends them).
//! * `RunFullHistory` (`run.history()`), `RunSampledHistory`
//!   (`run.history(keys=...)`), `RunHistoryKeys` (`lastHistoryStep`),
//!   `RunParquetHistory` and `HistoryPage` (what wandb-core asks for
//!   `run.scan_history()`: no parquet files, every row as live data).
//! * `RunFiles` (`run.files()`, `run.file()`): the run file store, with
//!   signed download URLs (`crate::files::signed_download_url`).
//!
//! Scoping: a project token reads its own project only (whatever the
//! project's visibility elsewhere); a run token reads its own run only. A
//! request for another project is refused, not answered empty. Every list
//! is paged with a capped page size, and history answers are capped in rows
//! and cells.

use crate::auth::Cred;
use crate::files::{clean_path, signed_download_url};
use crate::http::AppState;
use crate::read::{ReadRequest, ReadResponse};
use crate::wandb::{Caller, R, b64id, gql_err, read, seg, str_var, token_project, wrap_config};
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::path::Path;

/// Largest page of runs or files.
pub const MAX_PAGE: usize = 1000;
/// Most history rows one answer samples to.
pub const MAX_SAMPLES: usize = 10_000;
/// Most history specs in one `sampledHistory`.
const MAX_SPECS: usize = 16;
/// Most cells (rows x columns) in one unsampled history answer.
/// Cells of one history answer. A row map costs about 100 bytes a cell (review r13: 2M was
/// about 200 MB built, then copied into the envelope).
pub const MAX_CELLS: usize = 400_000;
/// Most runs one project listing looks at.
const MAX_SCAN: usize = 20_000;
/// Runs per page when each node also carries `historyKeys`.
const HEAVY_PAGE: usize = 50;
/// Filter limits: nesting depth and total nodes.
const MAX_FILTER_DEPTH: usize = 8;
const MAX_FILTER_NODES: usize = 256;

// ------------------------------------------------------------- scoping

/// The W&B project a read names, if the caller may read it: a project
/// token's own project (a missing project, or `uncategorized`, is that).
pub(crate) fn read_scope(c: &Caller, project: Option<&str>) -> R<String> {
    let mine = token_project(&c.cred);
    let p = project.map(str::trim).filter(|p| !p.is_empty() && *p != "uncategorized").map(seg).unwrap_or_else(|| mine.clone());
    if p != mine {
        return Err(gql_err(StatusCode::FORBIDDEN, format!("modgrad-obs: this token reads project {mine:?} only, not {p:?}")));
    }
    Ok(p)
}

/// May `c` read run `id` (a full `<project>/<name>` id)?
pub(crate) fn may_read(c: &Caller, id: &str) -> bool {
    match &c.cred {
        Cred::Run(r) => r == id,
        Cred::Project(p) => id.strip_prefix(p.as_str()).is_some_and(|rest| rest.starts_with('/')),
        Cred::None => false,
    }
}

/// The run id for (project, W&B run name) when `c` may read it.
fn readable(c: &Caller, v: &Value, run_var: &str) -> R<(String, String)> {
    let proj = read_scope(c, str_var(v, "project"))?;
    let name = str_var(v, run_var).ok_or_else(|| gql_err(StatusCode::BAD_REQUEST, format!("modgrad-obs: the query needs ${run_var}")))?;
    let id = format!("{proj}/{}", seg(name));
    if !may_read(c, &id) {
        return Err(gql_err(StatusCode::FORBIDDEN, "modgrad-obs: this run token reads its own run only"));
    }
    Ok((proj, id))
}

fn entity_of(v: &Value, proj: &str) -> String {
    str_var(v, "entity").filter(|e| !e.is_empty()).map(seg).unwrap_or_else(|| proj.to_string())
}

// ------------------------------------------------------------- run info

/// A W&B-shaped integer id for a project (stable, < 2^48).
pub(crate) fn project_int(p: &str) -> u64 {
    use sha2::Digest;
    let h = sha2::Sha256::digest(p.as_bytes());
    h[..6].iter().fold(0u64, |a, b| (a << 8) | *b as u64)
}

/// `unix` seconds as ISO 8601 UTC (`2026-10-30T12:00:00`, W&B's form).
pub(crate) fn iso(unix: f64) -> String {
    let s = if unix.is_finite() && unix > 0.0 { unix as i64 } else { 0 };
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // civil-from-days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// What a run node is built from (the run's config.json and summary.json).
#[derive(Clone, Debug)]
pub(crate) struct RunInfo {
    pub id: String,
    pub name: String,
    pub config: Value,
    pub meta: Value,
    pub extra: Value,
    pub summary: Map<String, Value>,
    pub finished: bool,
    pub exit_code: Option<i64>,
    pub start: f64,
    pub end: Option<f64>,
    pub last_step: Option<u64>,
}

impl RunInfo {
    fn state(&self) -> &'static str {
        match (self.finished, self.exit_code) {
            (true, Some(c)) if c != 0 => "failed",
            (true, _) => "finished",
            _ => "running",
        }
    }

    fn display(&self) -> String {
        self.extra.get("display_name").and_then(Value::as_str).unwrap_or(&self.name).to_string()
    }

    /// The document filters and orders look at (W&B's field names).
    fn doc(&self) -> Value {
        let cfg: Map<String, Value> = self.config.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), json!({ "value": v }))).collect()).unwrap_or_default();
        let x = |k: &str| self.extra.get(k).cloned().unwrap_or(Value::Null);
        json!({
            "name": self.name, "displayName": self.display(), "display_name": self.display(), "state": self.state(),
            "tags": x("tags"), "group": x("group"), "jobType": x("job_type"), "job_type": x("job_type"),
            "sweep": x("sweep_id"), "sweepName": x("sweep_id"),
            "createdAt": iso(self.start), "created_at": iso(self.start),
            "heartbeatAt": iso(self.end.unwrap_or(self.start)), "heartbeat_at": iso(self.end.unwrap_or(self.start)),
            "config": cfg, "summary_metrics": self.summary, "summaryMetrics": self.summary,
            // what orders by time compare (the ISO strings are whole seconds)
            "_created_unix": self.start, "_heartbeat_unix": self.end.unwrap_or(self.start),
        })
    }
}

fn read_json(p: &Path) -> Value {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

/// Load one run's info from its directory (blocking).
pub(crate) fn load_info(id: &str, dir: &Path, finished: bool) -> RunInfo {
    let cfg = read_json(&dir.join("config.json"));
    let sm = read_json(&dir.join("summary.json"));
    let mut summary = sm.get("summary").and_then(Value::as_object).cloned().unwrap_or_default();
    let exit_code = summary.remove("exit_code").and_then(|v| v.as_i64());
    let meta = cfg.get("meta").cloned().unwrap_or(json!({}));
    RunInfo {
        id: id.to_string(),
        name: id.rsplit('/').next().unwrap_or(id).to_string(),
        config: cfg.get("config").cloned().filter(Value::is_object).unwrap_or(json!({})),
        extra: meta.get("extra").cloned().filter(Value::is_object).unwrap_or(json!({})),
        start: meta.get("start_unix").and_then(Value::as_f64).unwrap_or(0.0),
        meta,
        summary,
        finished: finished || sm.get("finished").and_then(Value::as_bool).unwrap_or(false),
        exit_code,
        end: sm.get("end_unix").and_then(Value::as_f64),
        last_step: crate::state::last_logged_step(dir),
    }
}

/// Infos of every run of `proj` that `c` may read (at most [`MAX_SCAN`]).
async fn project_runs(st: &AppState, c: &Caller, proj: &str) -> Vec<RunInfo> {
    let snap = st.read.snapshot();
    let prefix = format!("{proj}/");
    let picks: Vec<(String, std::path::PathBuf, bool)> =
        snap.runs.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)).filter(|(k, _)| may_read(c, k)).take(MAX_SCAN).map(|(k, rc)| (k.clone(), rc.dir.clone(), rc.finished)).collect();
    tokio::task::spawn_blocking(move || picks.iter().map(|(id, d, f)| load_info(id, d, *f)).collect()).await.unwrap_or_default()
}

async fn one_run(st: &AppState, id: &str) -> Option<RunInfo> {
    let rc = st.read.snapshot().runs.get(id).cloned()?;
    let id = id.to_string();
    tokio::task::spawn_blocking(move || load_info(&id, &rc.dir, rc.finished)).await.ok()
}

/// Which rows of a history to return.
#[derive(Clone, Copy)]
enum Pick {
    All,
    /// `n` rows spread evenly, first and last kept (W&B's `samples`).
    Sample(usize),
    /// The first `n` rows (a page).
    First(usize),
}

/// The run's history, columnar (`keys` empty = every key).
async fn block(st: &AppState, id: &str, keys: &[String], range: std::ops::Range<u64>) -> Option<crate::read::HistoryBlock> {
    let keys: Vec<String> = keys.iter().filter(|k| !k.starts_with('_')).cloned().collect();
    match read(st, ReadRequest::History { run: id.to_string(), keys, range, stride: 1 }).await {
        Some(ReadResponse::History(b)) => Some(b),
        _ => None,
    }
}

/// Rows of a run's history as W&B rows (`_step`, `_runtime`, finite values):
/// rows in `range` holding every key in `keys` (besides `_step`), cut to
/// those keys, then `pick`ed. Rows are chosen on the columnar block and only
/// those are built, after the [`MAX_CELLS`] check, so a request costs what
/// it returns, not the whole history as JSON.
async fn rows(st: &AppState, id: &str, range: std::ops::Range<u64>, keys: &[String], pick: Pick) -> Result<(Vec<Map<String, Value>>, crate::read::Hold), axum::response::Response> {
    let Some(b) = block(st, id, keys, range).await else { return Ok((vec![], Default::default())) };
    let need: Vec<&Vec<f64>> = b.columns.iter().filter(|(k, _)| keys.contains(k)).map(|(_, c)| c).collect();
    let mut idx: Vec<usize> = (0..b.steps.len()).filter(|&i| need.iter().all(|c| c[i].is_finite())).collect();
    idx = match pick {
        Pick::All => idx,
        Pick::Sample(n) => sample(&idx, n),
        Pick::First(n) => idx.into_iter().take(n).collect(),
    };
    if idx.len().saturating_mul(b.columns.len() + 2) > MAX_CELLS {
        return Err(too_big());
    }
    // the permit goes back with the rows: the caller drops it once its answer is built (review r13)
    let hold = b.hold.clone();
    let built = idx
        .into_iter()
        .map(|i| {
            let mut m = Map::new();
            m.insert("_step".into(), json!(b.steps[i]));
            if b.t[i].is_finite() && (keys.is_empty() || keys.iter().any(|k| k == "_runtime")) {
                m.insert("_runtime".into(), json!(b.t[i]));
            }
            for (k, col) in &b.columns {
                if col[i].is_finite() {
                    m.insert(k.clone(), json!(col[i]));
                }
            }
            m
        })
        .collect();
    Ok((built, hold))
}

/// `historyKeys`: `{lastStep, keys: {k: {typeCounts: [{type, count}]}}}`,
/// counted on the columnar block (no rows are built).
async fn history_keys(st: &AppState, info: &RunInfo) -> Value {
    let b = block(st, &info.id, &[], 0..u64::MAX).await;
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    if let Some(b) = &b {
        counts.insert("_step".into(), b.steps.len());
        let rt = b.t.iter().filter(|t| t.is_finite()).count();
        if rt > 0 {
            counts.insert("_runtime".into(), rt);
        }
        for (k, col) in &b.columns {
            let n = col.iter().filter(|v| v.is_finite()).count();
            if n > 0 {
                counts.insert(k.clone(), n);
            }
        }
    }
    let last = b.as_ref().and_then(|b| b.steps.last().copied()).into_iter().chain(info.last_step).max();
    let keys: Map<String, Value> = counts.into_iter().map(|(k, n)| (k, json!({ "typeCounts": [{ "type": "number", "count": n }] }))).collect();
    json!({ "lastStep": last.map_or(json!(-1), |l| json!(l)), "keys": keys })
}

/// A W&B run node. `heavy`: also `historyKeys` (reads the whole history).
async fn node(st: &AppState, info: &RunInfo, proj: &str, entity: &str, heavy: bool) -> Value {
    let x = |k: &str| info.extra.get(k).cloned().unwrap_or(Value::Null);
    let notes = x("notes");
    let mut summary = info.summary.clone();
    if let Some(s) = info.last_step {
        summary.entry("_step").or_insert(json!(s));
    }
    let mut n = json!({
        "id": b64id("Run", &info.id), "name": info.name, "displayName": info.display(), "projectId": project_int(proj),
        "tags": x("tags").as_array().cloned().unwrap_or_default(), "sweepName": x("sweep_id"), "state": info.state(),
        "group": x("group"), "jobType": x("job_type"), "commit": info.meta.get("git").filter(|g| g.is_string()).cloned().unwrap_or(Value::Null),
        "readOnly": false, "createdAt": iso(info.start), "heartbeatAt": iso(info.end.unwrap_or(info.start)),
        "description": notes, "notes": notes, "historyLineCount": info.last_step.map_or(0, |s| s + 1),
        "user": { "name": entity, "username": entity },
        "config": wrap_config(&info.config), "summaryMetrics": Value::Object(summary).to_string(), "systemMetrics": "{}",
        "exitcode": info.exit_code, "host": info.meta.get("hostname").cloned().unwrap_or(Value::Null),
    });
    if heavy {
        n["historyKeys"] = history_keys(st, info).await;
    }
    n
}

// ------------------------------------------------------------- filters

/// A W&B (MongoDB-style) run filter, checked for shape and size first.
fn check_filter(f: &Value, depth: usize, nodes: &mut usize) -> Result<(), String> {
    *nodes += 1;
    if depth > MAX_FILTER_DEPTH || *nodes > MAX_FILTER_NODES {
        return Err(format!("the filter is deeper than {MAX_FILTER_DEPTH} or larger than {MAX_FILTER_NODES} nodes"));
    }
    match f {
        Value::Object(m) => {
            for (k, v) in m {
                match k.as_str() {
                    "$where" | "$expr" | "$text" | "$function" => return Err(format!("the filter operator {k} is not supported by this server (use $eq/$ne/$gt/$gte/$lt/$lte/$in/$nin/$exists/$regex/$and/$or/$nor/$not)")),
                    "$regex" => {
                        regex_of(v, m.get("$options")).map_err(|e| format!("$regex: {e}"))?;
                    }
                    "$and" | "$or" | "$nor" | "$in" | "$nin" if !v.is_array() => return Err(format!("{k} takes a list")),
                    _ => {}
                }
                check_filter(v, depth + 1, nodes)?;
            }
            Ok(())
        }
        Value::Array(a) => a.iter().try_for_each(|x| check_filter(x, depth + 1, nodes)),
        _ => Ok(()),
    }
}

/// Longest `$regex` pattern, and the compiled size cap.
const MAX_REGEX: usize = 256;

/// A filter's `$regex` (with `$options: "i"`): the `regex` crate's
/// automata match in linear time, so a pattern cannot blow up a request.
fn regex_of(pat: &Value, opts: Option<&Value>) -> Result<regex::Regex, String> {
    let p = pat.as_str().ok_or("the pattern must be a string")?;
    if p.len() > MAX_REGEX {
        return Err(format!("the pattern is over {MAX_REGEX} bytes"));
    }
    let ci = opts.and_then(Value::as_str).is_some_and(|o| o.contains('i'));
    // compiled once per thread and pattern: a filter is matched against every run
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<(String, bool), regex::Regex>> = Default::default();
    }
    if let Some(re) = CACHE.with(|c| c.borrow().get(&(p.to_string(), ci)).cloned()) {
        return Ok(re);
    }
    let re = regex::RegexBuilder::new(p).case_insensitive(ci).size_limit(1 << 20).dfa_size_limit(1 << 20).nest_limit(32).build().map_err(|e| e.to_string())?;
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 64 {
            c.clear();
        }
        c.insert((p.to_string(), ci), re.clone());
    });
    Ok(re)
}

/// `a.b.c` in `doc` (a W&B field path; `summary_metrics.x` etc.).
fn lookup<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    let path = match path {
        "created_at" | "createdAt" => "createdAt",
        "heartbeat_at" | "heartbeatAt" => "heartbeatAt",
        p => p,
    };
    // a key may itself contain dots (`config.optim.lr.value`): try the whole rest first
    fn go<'a>(v: &'a Value, rest: &str) -> Option<&'a Value> {
        if let Some(x) = v.get(rest) {
            return Some(x);
        }
        let (head, tail) = rest.split_once('.')?;
        go(v.get(head)?, tail)
    }
    // `config.lr` means the value (`config.lr.value`), as on W&B
    if let Some(k) = path.strip_prefix("config.").filter(|k| !k.ends_with(".value"))
        && let Some(x) = go(doc, &format!("config.{k}.value"))
    {
        return Some(x);
    }
    go(doc, path)
}

fn cmp(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64()?.partial_cmp(&y.as_f64()?),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

fn eq(a: &Value, b: &Value) -> bool {
    cmp(a, b) == Some(Ordering::Equal) || a == b
}

/// Does `field` (possibly an array, like `tags`) satisfy `cond`?
fn field_matches(field: Option<&Value>, cond: &Value) -> bool {
    let any = |pred: &dyn Fn(&Value) -> bool| match field {
        Some(Value::Array(a)) => a.iter().any(pred) || pred(field.unwrap()),
        Some(v) => pred(v),
        None => false,
    };
    match cond {
        Value::Object(ops) if ops.keys().all(|k| k.starts_with('$')) && !ops.is_empty() => ops.iter().all(|(op, arg)| match op.as_str() {
            "$eq" => any(&|v| eq(v, arg)),
            "$ne" => !any(&|v| eq(v, arg)),
            "$gt" => any(&|v| cmp(v, arg) == Some(Ordering::Greater)),
            "$gte" => any(&|v| matches!(cmp(v, arg), Some(Ordering::Greater | Ordering::Equal))),
            "$lt" => any(&|v| cmp(v, arg) == Some(Ordering::Less)),
            "$lte" => any(&|v| matches!(cmp(v, arg), Some(Ordering::Less | Ordering::Equal))),
            "$in" => arg.as_array().is_some_and(|xs| xs.iter().any(|x| any(&|v| eq(v, x)))),
            "$nin" => !arg.as_array().is_some_and(|xs| xs.iter().any(|x| any(&|v| eq(v, x)))),
            "$exists" => (field.is_some_and(|f| !f.is_null())) == arg.as_bool().unwrap_or(true),
            "$not" => !field_matches(field, arg),
            "$regex" => regex_of(arg, ops.get("$options")).is_ok_and(|re| any(&|v| v.as_str().is_some_and(|s| re.is_match(s)))),
            "$options" => true,
            _ => false,
        }),
        other => any(&|v| eq(v, other)),
    }
}

/// Does the run document match the filter?
fn matches(doc: &Value, f: &Value) -> bool {
    let Some(m) = f.as_object() else { return true };
    m.iter().all(|(k, v)| match k.as_str() {
        "$and" => v.as_array().is_some_and(|a| a.iter().all(|x| matches(doc, x))),
        "$or" => v.as_array().is_some_and(|a| a.iter().any(|x| matches(doc, x))),
        "$nor" => v.as_array().is_some_and(|a| !a.iter().any(|x| matches(doc, x))),
        field => field_matches(lookup(doc, field), v),
    })
}

/// Sort by a W&B order (`+created_at`, `-summary_metrics.loss`,
/// `config.lr.value`; missing values last either way, then by run id).
fn order(infos: &mut [(RunInfo, Value)], spec: &str) {
    let spec = spec.trim();
    let (desc, field) = match spec.strip_prefix('-') {
        Some(f) => (true, f),
        None => (false, spec.strip_prefix('+').unwrap_or(spec)),
    };
    let field = match field {
        "" | "created_at" | "createdAt" => "_created_unix",
        "heartbeat_at" | "heartbeatAt" => "_heartbeat_unix",
        f => f,
    };
    infos.sort_by(|(a, da), (b, db)| {
        let (x, y) = (lookup(da, field), lookup(db, field));
        let o = match (x, y) {
            (Some(x), Some(y)) => cmp(x, y).map(|o| if desc { o.reverse() } else { o }).unwrap_or(Ordering::Equal),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        o.then_with(|| if desc { b.id.cmp(&a.id) } else { a.id.cmp(&b.id) })
    });
}

// ------------------------------------------------------------- paging

pub(crate) fn cursor(i: usize) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("offset:{i}"))
}

pub(crate) fn offset_of(c: Option<&str>) -> usize {
    c.and_then(|c| base64::engine::general_purpose::STANDARD.decode(c).ok()).and_then(|b| String::from_utf8(b).ok()).and_then(|s| s.strip_prefix("offset:").and_then(|n| n.parse().ok())).unwrap_or(0)
}

pub(crate) fn page_size(v: &Value, key: &str, default: usize) -> usize {
    v.get(key).and_then(Value::as_u64).map_or(default, |n| n as usize).clamp(1, MAX_PAGE)
}

// ------------------------------------------------------------- operations

async fn runs(st: &AppState, c: &Caller, v: &Value, q: &str) -> R<Value> {
    let proj = read_scope(c, str_var(v, "project"))?;
    let entity = entity_of(v, &proj);
    let filter = match v.get("filters") {
        // size-checked and limited while parsing, not after (review r17, R17-01)
        Some(Value::String(s)) => crate::bounded::parse_embedded(s, crate::bounded::SMALL_MAX, &crate::bounded::Limits::SMALL).map_err(|e| match e {
            crate::bounded::ParseError::Limit(_) => gql_err(StatusCode::BAD_REQUEST, "modgrad-obs: filters is too large or too deeply nested"),
            _ => gql_err(StatusCode::BAD_REQUEST, "modgrad-obs: filters is not JSON"),
        })?,
        Some(Value::Object(o)) => Value::Object(o.clone()),
        _ => json!({}),
    };
    check_filter(&filter, 0, &mut 0).map_err(|e| gql_err(StatusCode::BAD_REQUEST, format!("modgrad-obs: {e}")))?;
    // filtering is CPU over up to MAX_SCAN runs: off the async workers
    let all = project_runs(st, c, &proj).await;
    let mut infos: Vec<(RunInfo, Value)> = tokio::task::spawn_blocking(move || all.into_iter().map(|i| { let d = i.doc(); (i, d) }).filter(|(_, d)| matches(d, &filter)).collect()).await.unwrap_or_default();
    order(&mut infos, str_var(v, "order").unwrap_or("+created_at"));
    let heavy = q.contains("historyKeys");
    // historyKeys reads each run's whole history: a smaller page
    let (from, per) = (offset_of(str_var(v, "cursor")), page_size(v, "perPage", 50).min(if heavy { HEAVY_PAGE } else { MAX_PAGE }));
    let total = infos.len();
    let mut edges = Vec::new();
    for (i, (info, _)) in infos.iter().enumerate().skip(from).take(per) {
        edges.push(json!({ "node": node(st, info, &proj, &entity, heavy).await, "cursor": cursor(i + 1) }));
    }
    let end = (from + edges.len()).min(total);
    Ok(json!({ "project": {
        "id": b64id("Project", &proj), "internalId": project_int(&proj).to_string(), "name": proj, "runCount": total, "readOnly": false,
        "runs": { "edges": edges, "pageInfo": { "endCursor": cursor(end), "hasNextPage": end < total } },
    } }))
}

/// `project { run(name) { ... } }` for the single-run queries.
async fn wrap_run(st: &AppState, c: &Caller, v: &Value, f: impl AsyncFnOnce(&RunInfo, &str, &str) -> R<Value>) -> R<Value> {
    let (proj, id) = readable(c, v, "name").or_else(|e| readable(c, v, "runName").map_err(|_| e)).or_else(|e| readable(c, v, "run").map_err(|_| e))?;
    let entity = entity_of(v, &proj);
    let run = match one_run(st, &id).await {
        Some(info) => f(&info, &proj, &entity).await?,
        None => Value::Null,
    };
    Ok(json!({ "project": { "id": b64id("Project", &proj), "internalId": project_int(&proj).to_string(), "name": proj, "run": run } }))
}

/// Evenly spaced picks of at most `n` of `rows` (the last row always kept).
fn sample<T: Clone>(rows: &[T], n: usize) -> Vec<T> {
    if rows.len() <= n {
        return rows.to_vec();
    }
    if n <= 1 {
        return rows.last().cloned().into_iter().collect();
    }
    (0..n).map(|i| rows[i * (rows.len() - 1) / (n - 1)].clone()).collect()
}

fn samples_of(v: &Value, key: &str) -> usize {
    v.get(key).and_then(Value::as_u64).map_or(500, |n| n as usize).clamp(1, MAX_SAMPLES)
}

/// Rows holding every key in `keys` (besides `_step`), cut to those keys.
fn with_keys(rows: Vec<Map<String, Value>>, keys: &[String]) -> Vec<Map<String, Value>> {
    if keys.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|r| keys.iter().filter(|k| k.as_str() != "_step").all(|k| r.contains_key(k)))
        .map(|r| r.into_iter().filter(|(k, _)| k == "_step" || keys.contains(k)).collect())
        .collect()
}

fn too_big() -> axum::response::Response {
    gql_err(StatusCode::PAYLOAD_TOO_LARGE, format!("modgrad-obs: this history is over {MAX_CELLS} values; read it in pages (scan_history(page_size=..., min_step=..., max_step=...)) or sampled (history(samples=...))"))
}

async fn files(st: &AppState, info: &RunInfo, v: &Value, base: &str) -> R<Value> {
    let dir = st.read.snapshot().runs.get(&info.id).map(|c| c.dir.join("files"));
    let all = match dir {
        Some(d) => tokio::task::spawn_blocking(move || list_files(&d)).await.unwrap_or_default(),
        None => vec![],
    };
    // a set, bounded: a list scanned per file was names x files per request (review r8)
    let names: std::collections::HashSet<&str> = v.get("fileNames").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(10_000).collect()).unwrap_or_default();
    let pattern = str_var(v, "pattern").filter(|p| !p.is_empty() && p.len() <= 256);
    let picked: Vec<&(String, u64, f64)> = all.iter().filter(|(n, _, _)| if !names.is_empty() { names.contains(n.as_str()) } else { pattern.is_none_or(|p| like(p, n)) }).collect();
    let (from, per) = (offset_of(str_var(v, "fileCursor")), page_size(v, "fileLimit", 50));
    let edges: Vec<Value> = picked
        .iter()
        .enumerate()
        .skip(from)
        .take(per)
        .map(|(i, (name, size, mtime))| {
            let url = signed_download_url(base, &info.id, name);
            json!({ "node": { "id": b64id("File", &format!("{}/{name}", info.id)), "name": name, "url": url, "directUrl": url, "sizeBytes": size,
                "mimetype": "application/octet-stream", "updatedAt": iso(*mtime), "md5": null }, "cursor": cursor(i + 1) })
        })
        .collect();
    let end = (from + edges.len()).min(picked.len());
    Ok(json!({ "edges": edges, "pageInfo": { "endCursor": cursor(end), "hasNextPage": end < picked.len() } }))
}

/// SQL `LIKE` (`%` any run, `_` one character), as W&B's file pattern.
fn like(p: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
    // iterative wildcard match (no backtracking blow-up)
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < s.len() {
        if i < p.len() && (p[i] == '_' || p[i] == s[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '%' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(st) = star {
            i = st + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '%')
}

/// Every stored file under a run's `files/` as (path, size, mtime): plain
/// names only (no dotfiles, no symlinks), at most [`MAX_SCAN`].
pub(crate) fn list_files(base: &Path) -> Vec<(String, u64, f64)> {
    let mut out = Vec::new();
    let mut stack = vec![(base.to_path_buf(), String::new())];
    while let Some((d, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if clean_path(&path).is_err() || out.len() >= MAX_SCAN {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push((e.path(), path)),
                Ok(t) if t.is_file() => {
                    let m = e.metadata().ok();
                    let mtime = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64());
                    out.push((path, m.map_or(0, |m| m.len()), mtime));
                }
                _ => {}
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The read operations; `None` = not a read this module serves.
pub(crate) async fn dispatch(st: &AppState, c: &Caller, op: &str, v: &Value, q: &str, base: &str) -> Option<R<Value>> {
    let heavy = q.contains("historyKeys");
    Some(match op {
        "Runs" => runs(st, c, v, q).await,
        "Run" | "RunState" => wrap_run(st, c, v, async |i, p, e| Ok(node(st, i, p, e, heavy).await)).await,
        "RunHistoryKeys" => wrap_run(st, c, v, async |i, _, _| Ok(json!({ "historyKeys": history_keys(st, i).await }))).await,
        "RunFullHistory" => {
            let n = samples_of(v, "samples");
            wrap_run(st, c, v, async |i, _, _| {
                // a system-metrics stream is not kept: `events` is empty
                if q.contains("events(samples") {
                    return Ok(json!({ "events": [] }));
                }
                let (r, _hold) = rows(st, &i.id, 0..u64::MAX, &[], Pick::Sample(n)).await?;
                Ok(json!({ "history": r.into_iter().map(|m| Value::Object(m).to_string()).collect::<Vec<_>>() }))
            })
            .await
        }
        // `history(keys=...)`, and wandb-core's scan_history(keys=...) pages
        // (one spec with minStep/maxStep)
        "RunSampledHistory" | "SampledHistoryPage" => {
            // the count is checked before any spec is parsed; each is size-checked and limited
            // while parsing (review r17, R17-01)
            let parse = |s: &Value| s.as_str().and_then(|s| crate::bounded::parse_embedded(s, crate::bounded::SMALL_MAX, &crate::bounded::Limits::SMALL).ok()).or_else(|| s.is_object().then(|| s.clone()));
            if v.get("specs").and_then(Value::as_array).is_some_and(|a| a.len() > MAX_SPECS) {
                return Some(Err(gql_err(StatusCode::BAD_REQUEST, format!("modgrad-obs: at most {MAX_SPECS} history specs"))));
            }
            let specs: Vec<Value> = match (v.get("specs").and_then(Value::as_array), v.get("spec")) {
                (Some(a), _) => a.iter().filter_map(parse).collect(),
                (None, Some(s)) => parse(s).into_iter().collect(),
                _ => vec![],
            };
            wrap_run(st, c, v, async |i, _, _| {
                let mut out: Vec<Value> = Vec::with_capacity(specs.len());
                for s in &specs {
                    let keys: Vec<String> = s.get("keys").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
                    let n = samples_of(s, "samples");
                    // a spec's step range is inclusive (wandb-core asks minStep..=lastStep)
                    let (lo, hi) = (s.get("minStep").and_then(Value::as_u64).unwrap_or(0), s.get("maxStep").and_then(Value::as_u64).unwrap_or(u64::MAX));
                    let (r, _hold) = rows(st, &i.id, lo..hi.saturating_add(1), &keys, Pick::Sample(n)).await?;
                    out.push(json!(with_keys(r, &keys)));
                }
                Ok(json!({ "sampledHistory": out }))
            })
            .await
        }
        "RunParquetHistory" => {
            let keys: Vec<String> = v.get("liveKeys").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
            wrap_run(st, c, v, async |i, _, _| {
                let (r, _hold) = rows(st, &i.id, 0..u64::MAX, &keys, Pick::All).await?;
                let r = with_keys(r, &keys);
                Ok(json!({ "parquetHistory": { "parquetUrls": [], "liveData": r } }))
            })
            .await
        }
        "HistoryPage" => {
            let (lo, hi) = (v.get("minStep").and_then(Value::as_u64).unwrap_or(0), v.get("maxStep").and_then(Value::as_u64).unwrap_or(u64::MAX));
            let n = samples_of(v, "pageSize");
            wrap_run(st, c, v, async |i, _, _| {
                let (r, _hold) = rows(st, &i.id, lo..hi, &[], Pick::First(n)).await?;
                let r: Vec<String> = r.into_iter().map(|m| Value::Object(m).to_string()).collect();
                Ok(json!({ "history": r }))
            })
            .await
        }
        "RunFiles" => {
            wrap_run(st, c, v, async |i, _, _| {
                let f = files(st, i, v, base).await?;
                let count = st.read.snapshot().runs.get(&i.id).map(|rc| rc.dir.join("files")).map(|d| tokio::task::spawn_blocking(move || list_files(&d).len()));
                let count = match count {
                    Some(h) => h.await.unwrap_or(0),
                    None => 0,
                };
                Ok(json!({ "id": b64id("Run", &i.id), "name": i.name, "fileCount": count, "files": f }))
            })
            .await
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates() {
        assert_eq!(iso(0.0), "1970-01-01T00:00:00");
        assert_eq!(iso(1_793_350_642.9), "2026-10-30T08:57:22");
        assert_eq!(iso(951_782_400.0), "2000-02-29T00:00:00");
    }

    #[test]
    fn filters() {
        let doc = json!({"name": "a", "state": "finished", "tags": ["x", "y"], "config": {"lr": {"value": 0.5}}, "summary_metrics": {"loss": 0.25}});
        for (f, want) in [
            (json!({}), true),
            (json!({"config.lr.value": 0.5}), true),
            (json!({"config.lr.value": {"$gt": 0.5}}), false),
            (json!({"summary_metrics.loss": {"$lt": 0.3, "$gte": 0.25}}), true),
            (json!({"tags": "y"}), true),
            (json!({"tags": {"$in": ["z", "x"]}}), true),
            (json!({"tags": {"$nin": ["x"]}}), false),
            (json!({"$or": [{"state": "running"}, {"name": "a"}]}), true),
            (json!({"$and": [{"state": "running"}, {"name": "a"}]}), false),
            (json!({"missing": {"$exists": false}}), true),
            (json!({"state": {"$ne": "finished"}}), false),
        ] {
            assert_eq!(matches(&doc, &f), want, "{f}");
        }
        assert!(matches(&doc, &json!({"name": {"$regex": "^A$", "$options": "i"}})) && !matches(&doc, &json!({"name": {"$regex": "^b"}})));
        assert!(matches(&doc, &json!({"config.lr": 0.5})), "config.<k> means its value");
        assert!(check_filter(&json!({"name": {"$regex": "a.*"}}), 0, &mut 0).is_ok());
        assert!(check_filter(&json!({"name": {"$regex": "(a"}}), 0, &mut 0).is_err(), "a bad pattern is refused up front");
        assert!(check_filter(&json!({"name": {"$regex": "a".repeat(300)}}), 0, &mut 0).is_err());
        assert!(check_filter(&json!({"$where": "1"}), 0, &mut 0).is_err());
        let mut deep = json!(1);
        for _ in 0..20 {
            deep = json!({ "$and": [deep] });
        }
        assert!(check_filter(&deep, 0, &mut 0).is_err());
    }

    #[test]
    fn like_and_sample() {
        assert!(like("%.json", "a/b.json") && like("media/%_x.png", "media/q_x.png") && !like("%.json", "a.jsonl"));
        assert!(like(&"%".repeat(200), "abc"));
        assert_eq!(sample(&[1, 2, 3, 4, 5], 3), vec![1, 3, 5]);
        assert_eq!(sample(&[1, 2], 5), vec![1, 2]);
        assert_eq!(offset_of(Some(&cursor(7))), 7);
        assert_eq!(offset_of(Some("garbage")), 0);
    }
}
