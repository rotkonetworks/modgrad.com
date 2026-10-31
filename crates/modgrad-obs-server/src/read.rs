//! `ReadState`: clonable, read-only, selection-only access over immutable
//! snapshots. Each request reads JSONL files only up to the committed
//! lengths of the snapshot it started from, so it never observes a partial
//! line and needs no lock. No smoothing, aggregation or PCA here.

use crate::error::ReadError;
use crate::state::{RunCommit, Snapshot};
use modgrad_obs::RunData;
use serde_json::Value;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub enum ReadRequest {
    /// Index entries (same schema as the static `index.json` runs): exactly
    /// the runs in `only` (those that exist), else the runs whose name
    /// contains `filter`. Callers pick the runs from the snapshot first
    /// (cheap) so nothing they will not show is loaded.
    ListRuns { filter: Option<String>, only: Option<Vec<String>> },
    Config(String),
    Summary(String),
    /// Rows with `range.start <= step < range.end`, every `stride`-th row
    /// (last kept), only `keys` (empty = all keys).
    History { run: String, keys: Vec<String>, range: Range<u64>, stride: usize },
    /// Records of `key` at `steps` (None = all), each cut to the flat
    /// element range `index_range` (None = whole record).
    Arrays { run: String, key: String, steps: Option<std::collections::HashSet<u64>>, index_range: Option<Range<usize>> },
    /// Last 200 events.
    Events(String),
    /// Text samples with `range.start <= step < range.end` (and `key`), the
    /// newest `limit`; see [`modgrad_obs::export::samples_json`]. Read from
    /// `samples.jsonl` directly: that file is outside the committed-length
    /// snapshot, so a response may include samples newer than the snapshot
    /// (never a torn line).
    Samples { run: String, range: Range<u64>, key: Option<String>, limit: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryBlock {
    pub steps: Vec<u64>,
    pub t: Vec<f64>,
    /// One column per key, `NaN` where a row lacks the key.
    pub columns: Vec<(String, Vec<f64>)>,
    /// Every metric key the run has (for telling a caller which asked-for
    /// keys do not exist).
    pub known: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArrayBlock {
    pub step: u64,
    pub t: f64,
    pub kind: String,
    /// Shape of the full record.
    pub shape: Vec<usize>,
    /// Flat offset of `data[0]` within the record.
    pub offset: usize,
    pub data: Vec<f32>,
    pub edges: Option<Vec<f64>>,
    pub labels: Option<Vec<f32>>,
}

#[derive(Debug, Clone)]
pub enum ReadResponse {
    Runs(Vec<Value>),
    Config(Value),
    Summary(Option<Value>),
    History(HistoryBlock),
    Arrays { key: String, blocks: Vec<ArrayBlock> },
    Events(Vec<Value>),
    Samples(Value),
}

#[derive(Clone)]
pub struct ReadState {
    rx: watch::Receiver<Arc<Snapshot>>,
}

impl ReadState {
    pub fn new(rx: watch::Receiver<Arc<Snapshot>>) -> ReadState {
        ReadState { rx }
    }
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.rx.borrow().clone()
    }
    /// A receiver that wakes on every published snapshot (for [`crate::Live`]).
    pub fn subscribe(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.rx.clone()
    }
}

fn load(c: &RunCommit) -> Result<RunData, ReadError> {
    Ok(modgrad_obs::read_run_limited(&c.dir, Some(c.committed))?)
}

fn commit<'a>(snap: &'a Snapshot, run: &str) -> Result<&'a RunCommit, ReadError> {
    snap.runs.get(run).ok_or_else(|| ReadError::UnknownRun(run.to_string()))
}

/// A run's index entry, cached until its files change: its committed
/// lengths, finished flag, config/summary/samples sizes and times. Building
/// one parses the whole run, so a listing must not rebuild unchanged runs on
/// every request (review r3b).
fn index_entry(name: &str, c: &RunCommit) -> Result<Value, ReadError> {
    type Key = ([u64; 3], bool, [Option<(u64, std::time::SystemTime)>; 3]);
    type Cache = std::collections::HashMap<std::path::PathBuf, (Key, std::sync::Arc<Value>, usize)>;
    // keyed by the run's directory: several servers in one process (tests) never share an entry
    static CACHE: std::sync::OnceLock<std::sync::Mutex<(Cache, usize)>> = std::sync::OnceLock::new();
    // one build per run at a time: concurrent misses wait for it instead of each building (review r11)
    static BUILDING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>> = std::sync::OnceLock::new();
    let stamp = |f: &str| std::fs::metadata(c.dir.join(f)).ok().and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
    let key: Key = (c.committed, c.finished, [stamp("config.json"), stamp("summary.json"), stamp("samples.jsonl")]);
    let cache = CACHE.get_or_init(Default::default);
    let hit = || cache.lock().unwrap_or_else(|e| e.into_inner()).0.get(&c.dir).filter(|(k, _, _)| *k == key).map(|(_, v, _)| (**v).clone());
    if let Some(v) = hit() {
        return Ok(v);
    }
    let gate = BUILDING.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).entry(c.dir.clone()).or_default().clone();
    let _building = gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = hit() {
        return Ok(v);
    }
    let rd = load(c)?;
    let rel = format!("runs/{name}");
    let source = modgrad_obs::export::source_of(&rd, Some(name));
    let mut entry = modgrad_obs::export::build_entry(&rd, &rel, &source);
    entry["n_samples"] = serde_json::json!(modgrad_obs::count_samples(&c.dir));
    let size = serde_json::to_vec(&entry).map_or(0, |b| b.len());
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    let (m, bytes) = &mut *g;
    // bounded by bytes, not entries (review r11: entries of 10k array keys each)
    if let Some((_, _, old)) = m.remove(&c.dir) {
        *bytes -= old;
    }
    // only an entry that will be kept makes room, and only as much as it needs (review r12:
    // clearing everything for an entry that was then not kept made everyone rebuild)
    if size <= INDEX_CACHE_BYTES / 4 {
        while (*bytes + size > INDEX_CACHE_BYTES || m.len() >= 20_000) && !m.is_empty() {
            let victim = m.keys().next().cloned().unwrap();
            if let Some((_, _, n)) = m.remove(&victim) {
                *bytes -= n;
            }
        }
        m.insert(c.dir.clone(), (key, std::sync::Arc::new(entry.clone()), size));
        *bytes += size;
    }
    Ok(entry)
}

/// Values one history read may build (keys x rows).
pub const MAX_HISTORY_CELLS: usize = 4_000_000;

/// Bytes of index entries kept in memory.
const INDEX_CACHE_BYTES: usize = 64 << 20;

fn serve(snap: &Snapshot, req: ReadRequest) -> Result<ReadResponse, ReadError> {
    match req {
        ReadRequest::ListRuns { filter, only } => {
            let names: Vec<&String> = match &only {
                Some(ids) => ids.iter().filter(|n| snap.runs.contains_key(*n)).collect(),
                None => snap.runs.keys().filter(|n| filter.as_deref().is_none_or(|f| n.contains(f))).collect(),
            };
            let mut out = Vec::with_capacity(names.len());
            for name in names {
                out.push(index_entry(name, &snap.runs[name])?);
            }
            Ok(ReadResponse::Runs(out))
        }
        ReadRequest::Config(run) => {
            let c = commit(snap, &run)?;
            Ok(ReadResponse::Config(serde_json::from_slice(&std::fs::read(c.dir.join("config.json"))?).unwrap_or(Value::Null)))
        }
        ReadRequest::Summary(run) => {
            let c = commit(snap, &run)?;
            Ok(ReadResponse::Summary(std::fs::read(c.dir.join("summary.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())))
        }
        ReadRequest::History { run, keys, range, stride } => {
            let rd = load(commit(snap, &run)?)?;
            let known = rd.metric_keys();
            // only keys the run has get a column (an unknown key was a full column of NaN: review r8)
            // de-duplicated and capped here, so every caller (v1, the W&B door, MCP) gets it (review r10)
            let known_set: std::collections::HashSet<&str> = known.iter().map(String::as_str).collect();
            let mut seen = std::collections::HashSet::new();
            let keys: Vec<String> = if keys.is_empty() {
                known.clone()
            } else {
                keys.into_iter().take(crate::http::MAX_HISTORY_KEYS * 4).filter(|k| known_set.contains(k.as_str()) && seen.insert(k.clone())).take(crate::http::MAX_HISTORY_KEYS).collect()
            };
            // refused before the merge (which was rows x keys of work ahead of the cap: review r11)
            let rows_in: usize = rd.metrics.iter().filter(|r| range.contains(&r.step)).map(|r| r.step).collect::<std::collections::HashSet<u64>>().len();
            let bound = rows_in.div_ceil(stride.max(1)).saturating_mul(keys.len().max(1));
            if bound > MAX_HISTORY_CELLS {
                return Err(ReadError::TooLarge { cells: bound, cap: MAX_HISTORY_CELLS });
            }
            let want: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
            // merge rows by step (later wins), as the static export does
            let mut rows: std::collections::BTreeMap<u64, (f64, std::collections::BTreeMap<&str, f64>)> = Default::default();
            for r in &rd.metrics {
                if !range.contains(&r.step) {
                    continue;
                }
                let e = rows.entry(r.step).or_insert((r.t, Default::default()));
                e.0 = r.t;
                // the record's own values against the wanted set: O(values), not O(keys)
                for (k, v) in &r.values {
                    if let Some(k) = want.get(k.as_str()) {
                        e.1.insert(*k, *v);
                    }
                }
            }
            let rows: Vec<_> = rows.into_iter().filter(|(_, (_, m))| !m.is_empty()).collect();
            let n = rows.len();
            let stride = stride.max(1);
            let pick: Vec<usize> = (0..n).filter(|i| i % stride == 0 || i + 1 == n).collect();
            // the columns are keys x rows: refused before they are built
            let cells = pick.len().saturating_mul(keys.len().max(1));
            if cells > MAX_HISTORY_CELLS {
                return Err(ReadError::TooLarge { cells, cap: MAX_HISTORY_CELLS });
            }
            let mut b = HistoryBlock { steps: Vec::new(), t: Vec::new(), columns: keys.iter().map(|k| (k.clone(), Vec::new())).collect(), known };
            for i in pick {
                let (s, (t, m)) = &rows[i];
                b.steps.push(*s);
                b.t.push(*t);
                for (k, col) in b.columns.iter_mut() {
                    col.push(m.get(k.as_str()).copied().unwrap_or(f64::NAN));
                }
            }
            Ok(ReadResponse::History(b))
        }
        ReadRequest::Arrays { run, key, steps, index_range } => {
            let rd = load(commit(snap, &run)?)?;
            let recs = rd.array_series(&key);
            if recs.is_empty() {
                return Err(ReadError::UnknownKey { run, key });
            }
            let blocks = recs
                .into_iter()
                .filter(|r| steps.as_ref().is_none_or(|s| s.contains(&r.step)))
                .map(|r| {
                    let (lo, hi) = match &index_range {
                        Some(ir) => (ir.start.min(r.data.len()), ir.end.min(r.data.len()).max(ir.start.min(r.data.len()))),
                        None => (0, r.data.len()),
                    };
                    ArrayBlock { step: r.step, t: r.t, kind: r.kind.clone(), shape: r.shape.clone(), offset: lo, data: r.data[lo..hi].to_vec(), edges: r.edges.clone(), labels: r.labels.clone() }
                })
                .collect();
            Ok(ReadResponse::Arrays { key, blocks })
        }
        ReadRequest::Samples { run, range, key, limit } => {
            let c = commit(snap, &run)?;
            let all = modgrad_obs::read_samples(&c.dir)?;
            Ok(ReadResponse::Samples(modgrad_obs::export::samples_json(&all, range, key.as_deref(), limit)))
        }
        ReadRequest::Events(run) => {
            let rd = load(commit(snap, &run)?)?;
            Ok(ReadResponse::Events(
                rd.events.iter().rev().take(200).rev().map(|e| serde_json::json!({"step": e.step, "t": if e.t.is_finite() { serde_json::json!(e.t) } else { Value::Null }, "text": e.text})).collect(),
            ))
        }
    }
}

impl tower::Service<ReadRequest> for ReadState {
    type Response = ReadResponse;
    type Error = ReadError;
    type Future = Pin<Box<dyn Future<Output = Result<ReadResponse, ReadError>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), ReadError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: ReadRequest) -> Self::Future {
        let snap = self.snapshot();
        let span = tracing::debug_span!("read", version = snap.version);
        Box::pin(async move {
            let _g = span.enter();
            tokio::task::spawn_blocking(move || serve(&snap, req)).await.map_err(|e| ReadError::Join(e.to_string()))?
        })
    }
}
