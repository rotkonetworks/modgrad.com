//! Where the MCP tools get runs from and write runs to.
//!
//! [`Store`] is the seam between the tools and storage. [`LocalStore`]
//! works directly on a modgrad-obs data directory with the crate's own
//! writer and reader. [`RemoteStore`] talks to a modgrad-server over the v1
//! HTTP API (see `modgrad-obs-server/src/v1_api.txt`).
//! Analysis never goes through the store: the tools pull rows and compute
//! locally, also in remote mode. The server only stores and selects.

use crate::{EventRecord, Meta, MetricRow, Run, RunData, export, net, now_unix};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Cheap per-run facts for `list_runs`.
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub name: String,
    pub last_step: Option<u64>,
    pub n_metrics: usize,
    pub finished: bool,
    /// Seconds since the run's metrics file was last written.
    pub age_s: Option<f64>,
}

/// Rows to append: `(step, [(key, value)])`.
pub type Rows = Vec<(u64, Vec<(String, f64)>)>;

pub trait Store: Send + Sync {
    /// One line for error messages and the server banner.
    fn describe(&self) -> String;
    /// Every run name (`bkk07/small`), sorted.
    fn run_names(&self) -> Result<Vec<String>, String>;
    fn info(&self, name: &str) -> Result<RunInfo, String>;
    /// Config, summary and scalar history (no arrays) of one run.
    ///
    /// Reads every key. A tool that needs a few keys asks for those ([`Store::load_keys`],
    /// [`Store::series`]) and learns the names from [`Store::metric_keys`] (review r13: a
    /// hosted `read_metric` that loaded the keyless history held 482 MB per call).
    fn load(&self, name: &str) -> Result<RunData, String>;
    /// The metric names of a run, without its history.
    fn metric_keys(&self, name: &str) -> Result<Vec<String>, String> {
        self.load(name).map(|d| d.metric_keys())
    }
    /// As [`Store::load`] with the history cut to `keys` (rows with none of them are left out).
    /// Stores that cannot select fall back to a whole load.
    fn load_keys(&self, name: &str, keys: &[String]) -> Result<RunData, String> {
        let _ = keys;
        self.load(name)
    }
    /// `(step, value)` of one metric, in step order (NaN for a logged non-finite value).
    fn series(&self, name: &str, key: &str) -> Result<Vec<(u64, f64)>, String> {
        Ok(self.load_keys(name, &[key.to_string()])?.series(key))
    }
    /// Append rows, creating the run when it does not exist. Returns
    /// whether it was created and the run's full name (a remote project
    /// token puts `demo1` into its project: `anon-…/demo1`).
    fn append(&self, name: &str, rows: &Rows) -> Result<(bool, String), String>;
    /// The full name a write to `name` lands in. Remote with a project
    /// token: `demo1` -> `<project>/demo1`. Local: unchanged.
    fn qualify(&self, name: &str) -> String {
        name.to_string()
    }
    /// Persist a board; returns `(where it was saved, URL that opens it)`.
    fn save_board(&self, slug: &str, board: &Value) -> Result<(String, String), String>;
    /// How to make that URL work when nothing may be serving it yet.
    fn view_hint(&self) -> Option<String> {
        None
    }
}

// ------------------------------------------------------------------ local

pub struct LocalStore {
    /// The obs root (holds `runs/`, `boards/`, `dashboard.html`).
    pub root: PathBuf,
    /// Base URL of a served dashboard (`http://localhost:8080/`). When unset,
    /// boards link to a local `modgrad-server` on its default address and
    /// the tool says how to start it.
    pub base_url: Option<String>,
}

/// Where `modgrad-server` listens by default: the board link for local data
/// when no `--base-url` or project file names a server.
pub const LOCAL_VIEWER: &str = "http://127.0.0.1:8790";

/// Seconds after which an unfinished run with no new rows counts as stale.
pub const RUNNING_WINDOW_S: f64 = 15.0 * 60.0;

impl LocalStore {
    /// `dir` may be the obs root (has `runs/`) or the `runs/` directory
    /// itself. A missing directory is created on the first write.
    pub fn open(dir: &Path, base_url: Option<String>) -> LocalStore {
        let root = if dir.file_name().is_some_and(|n| n == "runs") && !dir.join("runs").exists() {
            dir.parent().map(Path::to_path_buf).unwrap_or_else(|| dir.to_path_buf())
        } else {
            dir.to_path_buf()
        };
        LocalStore { root, base_url }
    }

    fn runs_dir(&self) -> PathBuf {
        self.root.join("runs")
    }

    fn run_dir(&self, name: &str) -> PathBuf {
        self.runs_dir().join(name)
    }
}

fn mtime_age(p: &Path) -> Option<f64> {
    let m = std::fs::metadata(p).ok()?.modified().ok()?;
    let t = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    Some((now_unix() - t).max(0.0))
}

/// Config + summary + metrics + events. Arrays are never needed here, and
/// are not read (review r12: `read_run` decoded every record).
fn load_scalars(dir: &Path) -> std::io::Result<RunData> {
    crate::read_run_parts(dir, None, &crate::Parts { arrays: crate::ArraySel::None, ..Default::default() })
}

/// A run name is a relative path of `[A-Za-z0-9._-]` components.
pub fn valid_run_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && name.split('/').all(|c| !c.is_empty() && c != "." && c != ".." && c.chars().all(|ch| ch.is_ascii_alphanumeric() || "._-".contains(ch)))
}

impl Store for LocalStore {
    fn describe(&self) -> String {
        format!("local data directory {}", self.root.display())
    }

    fn run_names(&self) -> Result<Vec<String>, String> {
        let runs = self.runs_dir();
        let mut v: Vec<String> = export::find_runs(&runs)
            .into_iter()
            .filter_map(|d| d.strip_prefix(&runs).ok().map(|p| p.to_string_lossy().into_owned()))
            .filter(|n| !n.is_empty())
            .collect();
        v.sort();
        Ok(v)
    }

    fn info(&self, name: &str) -> Result<RunInfo, String> {
        let dir = self.run_dir(name);
        let rd = load_scalars(&dir).map_err(|e| format!("cannot read run {name}: {e}"))?;
        let finished = rd.summary.as_ref().and_then(|s| s.get("finished")).and_then(|f| f.as_bool()).unwrap_or(false);
        Ok(RunInfo { name: name.to_string(), last_step: rd.last_step(), n_metrics: rd.metric_keys().len(), finished, age_s: mtime_age(&dir.join("metrics.jsonl")) })
    }

    fn load(&self, name: &str) -> Result<RunData, String> {
        let dir = self.run_dir(name);
        if !dir.join("config.json").is_file() {
            return Err(format!("run {name} does not exist in {}", self.describe()));
        }
        load_scalars(&dir).map_err(|e| format!("cannot read run {name}: {e}"))
    }

    fn load_keys(&self, name: &str, keys: &[String]) -> Result<RunData, String> {
        let dir = self.run_dir(name);
        if !dir.join("config.json").is_file() {
            return Err(format!("run {name} does not exist in {}", self.describe()));
        }
        let parts = crate::Parts { arrays: crate::ArraySel::None, metrics: crate::MetricSel::Keys(keys.iter().cloned().collect()), ..Default::default() };
        crate::read_run_parts(&dir, None, &parts).map_err(|e| format!("cannot read run {name}: {e}"))
    }

    fn append(&self, name: &str, rows: &Rows) -> Result<(bool, String), String> {
        if !valid_run_name(name) {
            return Err(format!("invalid run name {name:?}: use letters, digits, '.', '_', '-' and '/' between parts, e.g. \"bkk07/small\""));
        }
        let dir = self.run_dir(name);
        let exists = dir.join("config.json").is_file();
        // Never `Run::create*` an existing run: it rewrites config.json.
        let mut run = if exists {
            Run::open_existing(&dir).map_err(|e| format!("cannot open run {name}: {e}"))?
        } else {
            let project = name.split('/').next().filter(|_| name.contains('/')).map(String::from);
            let meta = Meta { project, git: None, hostname: None, start_unix: now_unix(), extra: Some(json!({"created_by": "modgrad mcp"})) };
            Run::create_in(&dir, name, &json!({}), meta).map_err(|e| format!("cannot create run {name}: {e}"))?
        };
        for (step, kv) in rows {
            let kv: Vec<(&str, f64)> = kv.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            run.log_scalars(*step, &kv).map_err(|e| format!("cannot write to run {name}: {e}"))?;
        }
        run.flush_summary().map_err(|e| format!("cannot write summary of {name}: {e}"))?;
        Ok((!exists, name.to_string()))
    }

    fn save_board(&self, slug: &str, board: &Value) -> Result<(String, String), String> {
        let dir = self.root.join("boards");
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = dir.join(format!("{slug}.json"));
        let tmp = dir.join(format!("{slug}.json.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(board).unwrap_or_default()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        let base = self.base_url.as_deref().unwrap_or(LOCAL_VIEWER);
        let url = format!("{}/#board={slug}", base.trim_end_matches('#').trim_end_matches('/'));
        Ok((path.display().to_string(), url))
    }

    fn view_hint(&self) -> Option<String> {
        self.base_url.is_none().then(|| format!("The URL needs a running viewer. If nothing serves {LOCAL_VIEWER} yet, start one in a terminal: modgrad-server --root {}", self.root.display()))
    }
}

// ----------------------------------------------------------------- remote

/// `modgrad mcp --url <server> [--token <token>]`: the same tools against an
/// modgrad-server.
///
/// | store call          | HTTP                                              |
/// |---------------------|---------------------------------------------------|
/// | `run_names`         | `GET /api/index` (cached ~2 s; token scopes it)   |
/// | `info`              | `GET /api/index?id=<run>`: that run's entry only  |
/// | `load`, `load_keys` | `GET /api/v1/runs/<id>/history?keys=&stride=` + `/config`, `/summary`, `/events`; `load` asks for at most 32 of the run's keys |
/// | `metric_keys`       | `GET /api/v1/runs/<id>/manifest` (its key lists)  |
/// | `append`            | `POST /api/v1/runs/<id>/log` (auto-creates)       |
/// | `save_board`        | `PUT /api/v1/boards/<name>`                       |
///
/// Known gap: `/history` returns `null` both for "not logged at this step"
/// and for a value logged as NaN/inf, and nulls are dropped here, so the
/// NaN/inf divergence warnings never fire in remote mode (the blow-up
/// check still does). Fix: a NaN-preserving history encoding or a per-key
/// fetch that keeps non-finite values.
///
/// The token (`obsp_…` project or `obsr_…` run) goes on every request:
/// writes need it unless the server runs `--dev`, and on reads it scopes
/// the run list to the token's project.
pub struct RemoteStore {
    /// Server base URL, e.g. `http://127.0.0.1:8790` (no trailing slash).
    pub url: String,
    pub token: Option<String>,
    index: Mutex<Option<(Instant, Vec<Entry>)>>,
    /// The token's project, as reported by `/api/index`.
    project: Mutex<Option<String>>,
}

/// Keys a whole `load` of a remote run asks for, at most.
const LOAD_KEYS: usize = 32;
/// History values one remote read asks the server for: the answer is parsed here.
const REMOTE_CELLS: usize = 200_000;

/// Percent-encode a key for a query value.
fn pct(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

const TIMEOUT: Duration = Duration::from_secs(30);
const INDEX_TTL: Duration = Duration::from_secs(2);

impl RemoteStore {
    pub fn new(url: &str, token: Option<String>) -> RemoteStore {
        let url = url.trim().trim_end_matches('/').to_string();
        let url = if url.contains("://") { url } else { format!("http://{url}") };
        RemoteStore { url, token: token.filter(|t| !t.is_empty()), index: Mutex::new(None), project: Mutex::new(None) }
    }

    fn req(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.req_raw(method, path, body).map(|r| r.json())
    }

    /// As [`RemoteStore::req`] but the answer's bytes, for a caller that parses what it needs
    /// into a struct instead of a `Value` tree (review r14: an 8 MiB listing parsed as `Value`
    /// three times per call was an OOM with 8 calls).
    fn req_raw(&self, method: &str, path: &str, body: Option<&Value>) -> Result<net::Resp, String> {
        let url = format!("{}{path}", self.url);
        let bytes = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        let r = net::request(method, &url, self.token.as_deref(), bytes.as_deref(), "application/json", TIMEOUT).map_err(|e| {
            format!("Cannot reach the obs server at {} ({e}). Check that it is running (modgrad-server --root obs --dev), or restart this tool in local mode: modgrad mcp --dir ./obs", self.url)
        })?;
        if r.ok() {
            return Ok(r);
        }
        let msg = r.error_text();
        Err(match r.status {
            401 => format!(
                "The obs server at {} refused the request: {msg}. Writes need a project token: start this tool as modgrad mcp --url {} --token obsp_… (or set MODGRAD_TOKEN); for the hosted /mcp endpoint, send the header Authorization: Bearer obsp_…. Get a token with curl -X POST {}/api/v1/projects",
                self.url, self.url, self.url
            ),
            403 => format!("The token does not cover this: {msg}"),
            _ => format!("obs server {} answered {}: {msg}", self.url, r.status),
        })
    }

    /// The project's index entries, parsed into [`Entry`] (only the fields this store reads).
    fn index(&self) -> Result<Vec<Entry>, String> {
        let mut g = self.index.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, v)) = g.as_ref()
            && at.elapsed() < INDEX_TTL
        {
            return Ok(v.clone());
        }
        let a: Answer = self.typed("GET", "/api/index")?;
        if let Some(p) = a.project {
            *self.project.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
        }
        *g = Some((Instant::now(), a.runs.clone()));
        Ok(a.runs)
    }

    /// A GET parsed straight into `T` (no `Value`).
    fn typed<T: serde::de::DeserializeOwned>(&self, method: &str, path: &str) -> Result<T, String> {
        let r = self.req_raw(method, path, None)?;
        serde_json::from_slice(&r.body).map_err(|e| format!("obs server {} sent an answer to {path} that cannot be read: {e}", self.url))
    }

    /// One run's config, summary, newest events and history (cut to `keys` and thinned by
    /// `stride`; no keys = every key).
    fn fetch(&self, name: &str, keys: &[String], stride: usize) -> Result<RunData, String> {
        let base = format!("/api/v1/runs/{name}");
        let mut q = String::new();
        if !keys.is_empty() {
            q = format!("?keys={}", keys.iter().map(|k| pct(k)).collect::<Vec<_>>().join(","));
        }
        if stride > 1 {
            q.push_str(if q.is_empty() { "?" } else { "&" });
            q.push_str(&format!("stride={stride}"));
        }
        let h = self.req("GET", &format!("{base}/history{q}"), None).map_err(|e| if e.contains("unknown run") { format!("run {name} does not exist on {}", self.describe()) } else { e })?;
        let config = self.req("GET", &format!("{base}/config"), None).unwrap_or(Value::Null);
        let summary = self.req("GET", &format!("{base}/summary"), None).ok().filter(|s| !s.is_null());
        let events = self
            .req("GET", &format!("{base}/events"), None)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| Some(EventRecord { step: v["step"].as_u64()?, t: v["t"].as_f64().unwrap_or(f64::NAN), text: v["text"].as_str()?.to_string() }))
            .collect();
        Ok(RunData { dir: PathBuf::from(name), config, metrics: rows_from_history(&h), arrays: vec![], events, summary, skipped: 0 })
    }

    fn forget_index(&self) {
        *self.index.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The index entry of the run called exactly `name` (review r14: it was found by a substring
    /// filter and an 8 MiB listing parsed as `Value`; now the cached listing if there is one, else
    /// `GET /api/index?id=<name>`, which answers with that run's entry alone).
    fn entry(&self, name: &str) -> Result<Entry, String> {
        let cached = self.index.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(at, _)| at.elapsed() < INDEX_TTL).and_then(|(_, v)| v.iter().find(|e| e.id.as_deref() == Some(name)).cloned());
        if let Some(e) = cached {
            return Ok(e);
        }
        let a: Answer = self.typed("GET", &format!("/api/index?id={}", pct(name)))?;
        if let Some(p) = a.project {
            *self.project.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
        }
        // a server that does not know `id=` lists the project: the exact id is picked out of that
        a.runs.into_iter().find(|e| e.id.as_deref() == Some(name)).ok_or_else(|| format!("run {name} does not exist on {}", self.describe()))
    }
}

/// The part of an index answer this store reads (typed: the rest is skipped, never built).
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Entry {
    id: Option<String>,
    last_step: Option<u64>,
    last_t: Option<f64>,
    finished: Option<bool>,
    n_rows: Option<u64>,
    meta: Option<EntryMeta>,
    metrics: Option<KeyCount>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct EntryMeta {
    start_unix: Option<f64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Answer {
    #[serde(default)]
    runs: Vec<Entry>,
    project: Option<String>,
}

/// How many entries a JSON object has, without keeping them.
#[derive(Debug, Clone, Copy, Default)]
struct KeyCount(usize);

impl<'de> serde::Deserialize<'de> for KeyCount {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = KeyCount;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<KeyCount, A::Error> {
                let mut n = 0;
                while m.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {
                    n += 1;
                }
                Ok(KeyCount(n))
            }
        }
        d.deserialize_map(V)
    }
}

/// A manifest's metric key list, nothing else.
#[derive(Debug, serde::Deserialize)]
struct ManifestKeys {
    keys: ManifestKeyLists,
}

#[derive(Debug, serde::Deserialize)]
struct ManifestKeyLists {
    #[serde(default)]
    metrics: Vec<String>,
}

/// `{"steps", "t", "columns": {key: [...]}}` into metric rows; `null`
/// cells (key not logged at that step) are left out.
pub fn rows_from_history(h: &Value) -> Vec<MetricRow> {
    let steps: Vec<u64> = h["steps"].as_array().map(|a| a.iter().map(|s| s.as_u64().unwrap_or(0)).collect()).unwrap_or_default();
    let t = h["t"].as_array();
    let mut rows: Vec<MetricRow> = steps.iter().enumerate().map(|(i, &step)| MetricRow { step, t: t.and_then(|t| t.get(i)).and_then(|x| x.as_f64()).unwrap_or(f64::NAN), values: Default::default() }).collect();
    for (k, col) in h["columns"].as_object().into_iter().flatten() {
        for (i, v) in col.as_array().into_iter().flatten().enumerate() {
            if let (Some(x), Some(r)) = (v.as_f64(), rows.get_mut(i)) {
                r.values.insert(k.clone(), x);
            }
        }
    }
    rows
}

impl Store for RemoteStore {
    fn describe(&self) -> String {
        format!("obs server {}", self.url)
    }

    fn qualify(&self, name: &str) -> String {
        if name.contains('/') || self.token.is_none() {
            return name.to_string();
        }
        if self.project.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            let _ = self.index();
        }
        match self.project.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(p) => format!("{p}/{name}"),
            None => name.to_string(),
        }
    }

    fn run_names(&self) -> Result<Vec<String>, String> {
        let mut v: Vec<String> = self.index()?.into_iter().filter_map(|e| e.id).collect();
        v.sort();
        Ok(v)
    }

    fn info(&self, name: &str) -> Result<RunInfo, String> {
        let e = self.entry(name)?;
        let age_s = match (e.meta.as_ref().and_then(|m| m.start_unix), e.last_t) {
            (Some(s), Some(t)) => Some((now_unix() - (s + t)).max(0.0)),
            _ => None,
        };
        Ok(RunInfo { name: name.to_string(), last_step: e.last_step, n_metrics: e.metrics.map_or(0, |m| m.0), finished: e.finished.unwrap_or(false), age_s })
    }

    /// From the run's manifest, resolved by its exact id (review r14).
    fn metric_keys(&self, name: &str) -> Result<Vec<String>, String> {
        let m: ManifestKeys = self.typed("GET", &format!("/api/v1/runs/{name}/manifest")).map_err(|e| if e.contains("answered 404") { format!("run {name} does not exist on {}", self.describe()) } else { e })?;
        Ok(m.keys.metrics)
    }

    /// At most [`LOAD_KEYS`] keys. A run whose keys cannot be learned is an error, never a
    /// keyless (every column, unthinned) history (review r14).
    fn load(&self, name: &str) -> Result<RunData, String> {
        let keys = self.metric_keys(name)?;
        self.load_keys(name, &keys.into_iter().take(LOAD_KEYS).collect::<Vec<_>>())
    }

    fn load_keys(&self, name: &str, keys: &[String]) -> Result<RunData, String> {
        // the server's answer is parsed in this process: ask for at most REMOTE_CELLS values,
        // spread evenly over the run (a stride keeps the last row). Without the run's row count
        // the size of the answer is unknown, so the read is refused, not made with stride 1.
        let rows = self.entry(name)?.n_rows.ok_or_else(|| format!("cannot tell how many rows run {name} has on {}, so a read of it cannot be bounded; refusing. Ask for a window instead (the history route takes ?from=&to=&stride=)", self.describe()))? as usize;
        let stride = (rows.saturating_mul(keys.len().max(1))).div_ceil(REMOTE_CELLS).max(1);
        self.fetch(name, keys, stride)
    }

    fn append(&self, name: &str, rows: &Rows) -> Result<(bool, String), String> {
        if !valid_run_name(name) {
            return Err(format!("invalid run name {name:?}: use letters, digits, '.', '_', '-' and '/' between parts, e.g. \"bkk07/small\""));
        }
        let body: Vec<Value> = rows
            .iter()
            .map(|(step, kv)| {
                let mut o = serde_json::Map::new();
                o.insert("step".into(), json!(step));
                for (k, v) in kv {
                    o.insert(k.clone(), if v.is_finite() { json!(v) } else { Value::Null });
                }
                Value::Object(o)
            })
            .collect();
        let mut created = false;
        let mut run = name.to_string();
        // keep request bodies modest; the server batches anyway
        for chunk in body.chunks(2000) {
            let r = self.req("POST", &format!("/api/v1/runs/{name}/log"), Some(&Value::Array(chunk.to_vec())))?;
            created |= r["created"].as_bool().unwrap_or(false);
            if let Some(n) = r["run"].as_str() {
                run = n.to_string();
            }
        }
        self.forget_index();
        Ok((created, run))
    }

    fn save_board(&self, slug: &str, board: &Value) -> Result<(String, String), String> {
        let r = self.req("PUT", &format!("/api/v1/boards/{slug}"), Some(board))?;
        let id = r["board"].as_str().unwrap_or(slug).to_string();
        let url = r["url"].as_str().map(String::from).unwrap_or_else(|| format!("{}/#board={id}", self.url));
        Ok((format!("{}/api/v1/boards/{id}", self.url), url))
    }
}
