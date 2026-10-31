//! `ReadState`: clonable, read-only, selection-only access over immutable
//! snapshots. Each request reads JSONL files only up to the committed
//! lengths of the snapshot it started from, so it never observes a partial
//! line and needs no lock. No smoothing, aggregation or PCA here.
//!
//! Every read loads only the parts of the run it needs, streaming the files
//! line by line (review r12): a history read keeps the asked-for columns, an
//! events read the last 200, an arrays read one key, an index entry counts
//! in one pass. What still reads whole files (a keyless history, an index
//! entry) is charged to a process-wide byte budget ([`LOAD_BUDGET_BYTES`]),
//! so concurrent reads cannot add up past the memory limit.
//!
//! Review r13: a history read is charged what it holds as it grows (the slots, the dense
//! cells, the answer), not by a clamp on the file size; its permit rides on the returned block
//! ([`Hold`]) until the response bytes exist; index entries and
//! sample windows are bytes, never `Value` trees.
//!
//! Review r15: the permit no longer rides on the body to the end of the send (a client that
//! reads the headers and stalls held 32 MiB each; 8 of them was every other tenant's 503). It
//! bounds the work of building a response. The built bytes are charged to a separate budget,
//! [`IN_FLIGHT_BYTES`] ([`seal`]), released when hyper drops the body, and `serve.rs` makes it
//! drop a body that is not being read.

use crate::error::ReadError;
use crate::state::{RunCommit, Snapshot};
use modgrad_obs::{ArraySel, MetricSel, Parts};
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
    Arrays { run: String, key: String, steps: Option<std::collections::BTreeSet<u64>>, index_range: Option<Range<usize>> },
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
    /// The read-budget bytes this block was charged. Held for as long as the block lives, so a
    /// caller that builds its answer from the columns is still inside the budget (review r13:
    /// the permit was dropped when `serve` returned, before the JSON was built).
    pub hold: Hold,
}

/// A shared [`Permit`] that compares equal to any other (it is not data).
#[derive(Debug, Clone, Default)]
pub struct Hold(#[allow(dead_code)] Option<Arc<Permit<'static>>>);

impl PartialEq for Hold {
    fn eq(&self, _: &Hold) -> bool {
        true
    }
}

/// Process-wide bytes of built responses that have not been sent yet (review r15). Separate from
/// [`LOAD_BUDGET_BYTES`]: that one bounds the work of building a response, this one the memory a
/// slow reader can pin. Two classes inside it: a body of at most [`SMALL_BODY`] bytes fits a
/// socket's send buffer, so it is "sent" at once and only a few are ever pinned; the rest are the
/// ones a stalled reader holds. They have their own shares, so a tenant's small answer never
/// waits behind a pile of stalled large ones.
pub const IN_FLIGHT_BYTES: u64 = 96 << 20;
pub const SMALL_BODY: usize = 1 << 20;
const SMALL_SHARE: u64 = 16 << 20;

static IN_FLIGHT_SMALL: Budget = Budget::new(SMALL_SHARE);
static IN_FLIGHT_LARGE: Budget = Budget::new(IN_FLIGHT_BYTES - SMALL_SHARE);

/// How long a read that already holds read-budget bytes waits for the in-flight budget: short,
/// because the read budget stays held while it waits. Reads that can say how big their answer
/// will be [`reserve`] it first instead, holding nothing, and wait the full [`LOAD_WAIT`].
pub const SEAL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Unsent response bytes not yet charged to anyone (for tests and diagnostics).
pub fn in_flight_free() -> u64 {
    IN_FLIGHT_SMALL.available() + IN_FLIGHT_LARGE.available()
}

/// A response body's bytes and the in-flight charge they carry. The charge goes back when the
/// last reference to the bytes is dropped, which is when hyper drops the body: on completion, on
/// the send deadline, on a client that went away, and on a panic (review r15).
struct Owned(Vec<u8>, #[allow(dead_code)] Permit<'static>);

impl AsRef<[u8]> for Owned {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// In-flight bytes set aside for a response about to be built (see [`reserve`]).
#[derive(Debug)]
pub struct Reserved(Permit<'static>);

/// Set aside `len` in-flight bytes, waiting up to `wait` on the calling (blocking) thread, never
/// an async worker; then 503 (`Busy`). For a read that knows an upper bound on its answer: do it
/// before taking the read budget, so waiting here holds nothing.
pub fn reserve(len: usize, wait: std::time::Duration) -> Result<Reserved, ReadError> {
    let b = if len > SMALL_BODY { &IN_FLIGHT_LARGE } else { &IN_FLIGHT_SMALL };
    Ok(Reserved(b.acquire_exact(len as u64, wait)?))
}

impl Reserved {
    /// The built `body` as response bytes carrying this charge, cut to what it uses. A body over
    /// the reservation takes the difference at once or is turned away (503).
    pub fn seal(mut self, body: Vec<u8>) -> Result<axum::body::Bytes, ReadError> {
        let have = self.0.bytes();
        let need = body.len() as u64;
        if need < have {
            self.0.shrink(have - need);
        } else if need > have {
            self.0.grow(need - have)?;
        }
        Ok(axum::body::Bytes::from_owner(Owned(body, self.0)))
    }
}

/// Charge `body` to the in-flight budget and return it as response bytes (see [`reserve`]).
pub fn seal_within(body: Vec<u8>, wait: std::time::Duration) -> Result<axum::body::Bytes, ReadError> {
    reserve(body.len(), wait)?.seal(body)
}

/// [`seal_within`] for [`SEAL_WAIT`], on a blocking thread, from async code. `_hold` is the read
/// permit the bytes were built under; it stays held until the bytes are charged, then goes.
pub async fn seal(body: Vec<u8>, _hold: &Hold) -> Result<axum::body::Bytes, ReadError> {
    tokio::task::spawn_blocking(move || seal_within(body, SEAL_WAIT)).await.map_err(|_| ReadError::Busy)?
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
    /// Serialised index entries (review r13: bytes, never trees). At most [`LISTING_BYTES`] of them.
    Runs(Vec<Arc<str>>),
    Config(Value),
    Summary(Option<Value>),
    History(HistoryBlock),
    Arrays { key: String, blocks: Vec<ArrayBlock> },
    Events(Vec<Value>),
    /// The answer as JSON text, with the permit it was built under.
    Samples { json: Vec<u8>, hold: Hold },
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

/// On-disk bytes of run files that may be under read at once, process-wide
/// (review r12: 32 concurrent reads of a 5.8 MB run killed a 700 MB
/// server). The reader holds about 1-3 bytes per byte it scans (the asked-for
/// columns and one line), so this keeps the sum well under the 700 MB
/// container limit.
pub const LOAD_BUDGET_BYTES: u64 = 256 << 20;

/// Most on-disk bytes one whole-history read (a keyless history) may scan.
pub const MAX_LOAD_BYTES: u64 = 32 << 20;

/// How long a read waits for the budget before it is turned away with 503.
pub const LOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// A byte budget shared by blocking readers: `acquire` waits (on a blocking
/// thread, never an async worker) until its bytes are free or the wait ends.
#[derive(Debug)]
pub struct Budget {
    free: std::sync::Mutex<u64>,
    freed: std::sync::Condvar,
    total: u64,
}

/// Bytes held from a [`Budget`]; returned on drop.
#[derive(Debug)]
pub struct Permit<'a> {
    budget: &'a Budget,
    bytes: u64,
}

impl Budget {
    pub const fn new(total: u64) -> Budget {
        Budget { free: std::sync::Mutex::new(total), freed: std::sync::Condvar::new(), total }
    }
    /// What a read of `bytes` on disk holds: at least 1 MiB, at most a
    /// quarter of the budget (a scan's memory is bounded by the read caps,
    /// not by the file, and four such scans must fit).
    pub fn charge(&self, bytes: u64) -> u64 {
        bytes.clamp(1 << 20, (self.total / 4).max(1 << 20))
    }
    pub fn acquire(&self, bytes: u64, wait: std::time::Duration) -> Result<Permit<'_>, ReadError> {
        self.acquire_exact(self.charge(bytes), wait)
    }
    /// As [`Budget::acquire`] but charging `need` unclamped: for a read whose memory grows with
    /// the file. A `need` over the whole budget can never be served, at any concurrency, so it
    /// is refused (review r13: it was clamped to the budget and let through).
    pub fn acquire_exact(&self, need: u64, wait: std::time::Duration) -> Result<Permit<'_>, ReadError> {
        if need > self.total {
            return Err(ReadError::Estimate { bytes: need, cap: self.total });
        }
        let deadline = std::time::Instant::now() + wait;
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        while *free < need {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(ReadError::Busy);
            }
            free = self.freed.wait_timeout(free, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        *free -= need;
        Ok(Permit { budget: self, bytes: need })
    }
    pub fn available(&self) -> u64 {
        *self.free.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Permit<'_> {
    /// Bytes held now.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    /// Give `back` bytes to the budget.
    pub fn shrink(&mut self, back: u64) {
        let back = back.min(self.bytes);
        self.bytes -= back;
        *self.budget.free.lock().unwrap_or_else(|e| e.into_inner()) += back;
        self.budget.freed.notify_all();
    }
    /// Charge `extra` more bytes, at once or not at all: it never waits, so two reads that each
    /// hold part of the budget cannot wait on each other. A read that cannot grow is turned
    /// away with 503 (`Busy`), or 413 (`Estimate`) when it could never fit.
    pub fn grow(&mut self, extra: u64) -> Result<(), ReadError> {
        if self.bytes.saturating_add(extra) > self.budget.total {
            return Err(ReadError::Estimate { bytes: self.bytes.saturating_add(extra), cap: self.budget.total });
        }
        let mut free = self.budget.free.lock().unwrap_or_else(|e| e.into_inner());
        if *free < extra {
            return Err(ReadError::Busy);
        }
        *free -= extra;
        self.bytes += extra;
        Ok(())
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.budget.free.lock().unwrap_or_else(|e| e.into_inner()) += self.bytes;
        self.budget.freed.notify_all();
    }
}

static LOADS: Budget = Budget::new(LOAD_BUDGET_BYTES);

fn hold(bytes: u64) -> Result<Permit<'static>, ReadError> {
    LOADS.acquire(bytes, LOAD_WAIT)
}

/// `bytes` of the read budget as a [`Hold`] that lasts until the response bytes are built and charged to the in-flight budget ([`seal_within`], review r15). Waits on the
/// calling (blocking) thread, never an async worker (review r14: manifests pages took none).
pub fn hold_for(bytes: u64) -> Result<Hold, ReadError> {
    Ok(Hold(Some(Arc::new(hold_all(bytes)?))))
}

/// Holds the file's full size: the arrays of one key are decoded into memory in proportion
/// to the file, so four of them must not run at once (review r12).
fn hold_all(bytes: u64) -> Result<Permit<'static>, ReadError> {
    LOADS.acquire_exact(bytes, LOAD_WAIT)
}

fn commit<'a>(snap: &'a Snapshot, run: &str) -> Result<&'a RunCommit, ReadError> {
    snap.runs.get(run).ok_or_else(|| ReadError::UnknownRun(run.to_string()))
}

/// A run's index entry, cached until its files change: its committed
/// lengths, finished flag, config/summary/samples sizes and times. Building
/// one streams the whole run (review r12: counting, no load), so a listing must
/// not rebuild unchanged runs on every request (review r3b).
fn index_entry(name: &str, c: &RunCommit) -> Result<Arc<str>, ReadError> {
    type Key = ([u64; 3], bool, [Option<(u64, std::time::SystemTime)>; 3]);
    type Cache = std::collections::HashMap<std::path::PathBuf, (Key, std::sync::Arc<str>, usize)>;
    // keyed by the run's directory: several servers in one process (tests) never share an entry
    static CACHE: std::sync::OnceLock<std::sync::Mutex<(Cache, usize)>> = std::sync::OnceLock::new();
    // one build per run at a time: concurrent misses wait for it instead of each building (review r11)
    static BUILDING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>> = std::sync::OnceLock::new();
    let stamp = |f: &str| std::fs::metadata(c.dir.join(f)).ok().and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
    let key: Key = (c.committed, c.finished, [stamp("config.json"), stamp("summary.json"), stamp("samples.jsonl")]);
    let cache = CACHE.get_or_init(Default::default);
    let hit = || cache.lock().unwrap_or_else(|e| e.into_inner()).0.get(&c.dir).filter(|(k, _, _)| *k == key).map(|(_, v, _)| v.clone());
    if let Some(v) = hit() {
        return Ok(v);
    }
    let gate = BUILDING.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).entry(c.dir.clone()).or_default().clone();
    let _building = gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = hit() {
        return Ok(v);
    }
    // the entry is counted in one streaming pass over the three files: memory is its keys, not the run
    let _held = hold(c.committed.iter().sum())?;
    let rd = modgrad_obs::read_run_parts(&c.dir, Some(c.committed), &Parts::none())?;
    let rel = format!("runs/{name}");
    let source = modgrad_obs::export::source_of(&rd, Some(name));
    let mut entry = modgrad_obs::export::build_entry_streaming(&rd, Some(c.committed), &rel, &source)?;
    entry["n_samples"] = serde_json::json!(modgrad_obs::count_samples(&c.dir));
    // kept as the text it is served as; the tree above is dropped before the cache is touched
    let text: Arc<str> = serde_json::to_string(&entry).map_err(|e| ReadError::Join(e.to_string()))?.into();
    drop(entry);
    let size = text.len();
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
        m.insert(c.dir.clone(), (key, text.clone(), size));
        *bytes += size;
    }
    Ok(text)
}

/// Values one history read may build (keys x rows).
pub const MAX_HISTORY_CELLS: usize = 4_000_000;

/// Most bytes of index entries one listing returns (review r13: 10 MB of runs made 1.18 GB of
/// trees). A listing that reaches it stops; `total` in the answer says how many there are.
pub const LISTING_BYTES: usize = 8 << 20;

/// Bytes of index entries kept in memory.
const INDEX_CACHE_BYTES: usize = 64 << 20;

fn serve(snap: &Snapshot, req: ReadRequest) -> Result<ReadResponse, ReadError> {
    match req {
        ReadRequest::ListRuns { filter, only } => {
            let names: Vec<&String> = match &only {
                Some(ids) => ids.iter().filter(|n| snap.runs.contains_key(*n)).collect(),
                None => snap.runs.keys().filter(|n| filter.as_deref().is_none_or(|f| n.contains(f))).collect(),
            };
            let (mut out, mut bytes) = (Vec::with_capacity(names.len().min(1024)), 0usize);
            for name in names {
                // one listing is bounded in bytes, not only in runs (review r13)
                if bytes >= LISTING_BYTES {
                    break;
                }
                let e = index_entry(name, &snap.runs[name])?;
                bytes += e.len();
                out.push(e);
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
        ReadRequest::History { run, keys, range, stride } => Ok(ReadResponse::History(history(commit(snap, &run)?, keys, range, stride)?)),
        ReadRequest::Arrays { run, key, steps, index_range } => {
            let c = commit(snap, &run)?;
            let _held = hold_all(c.committed[1])?;
            let mut blocks = Vec::new();
            // one key, and only the asked-for steps decoded; each record is cut to its element range as it arrives
            modgrad_obs::stream::scan_arrays(&c.dir.join("arrays.jsonl"), Some(c.committed[1]), &ArraySel::Key { key: key.clone(), steps }, |r| {
                let n = r.data.len();
                let (lo, hi) = match &index_range {
                    Some(ir) => (ir.start.min(n), ir.end.min(n).max(ir.start.min(n))),
                    None => (0, n),
                };
                blocks.push(ArrayBlock { step: r.step, t: r.t, kind: r.kind, shape: r.shape, offset: lo, data: r.data[lo..hi].to_vec(), edges: r.edges, labels: r.labels });
            })?;
            // a key with records, none at the asked-for steps, is an empty answer; a key without any is unknown
            if blocks.is_empty() && !has_array_key(c, &key)? {
                return Err(ReadError::UnknownKey { run, key });
            }
            Ok(ReadResponse::Arrays { key, blocks })
        }
        ReadRequest::Samples { run, range, key, limit } => {
            let c = commit(snap, &run)?;
            // the kept lines, a copy of them in the answer, and the step and key lists: not the file
            let held = hold_all(2 * modgrad_obs::stream::MAX_SAMPLE_WINDOW_BYTES as u64 + (8 << 20))?;
            let json = modgrad_obs::stream::samples_window(&c.dir.join(modgrad_obs::SAMPLES_FILE), range, key.as_deref(), limit)?;
            Ok(ReadResponse::Samples { json, hold: Hold(Some(Arc::new(held))) })
        }
        ReadRequest::Events(run) => {
            let c = commit(snap, &run)?;
            let _held = hold(c.committed[2])?;
            let mut last: std::collections::VecDeque<Value> = std::collections::VecDeque::with_capacity(EVENTS_SHOWN);
            modgrad_obs::stream::scan_events(&c.dir.join("events.jsonl"), Some(c.committed[2]), |step, t, text| {
                if last.len() == EVENTS_SHOWN {
                    last.pop_front();
                }
                last.push_back(serde_json::json!({"step": step, "t": if t.is_finite() { serde_json::json!(t) } else { Value::Null }, "text": text}));
            })?;
            Ok(ReadResponse::Events(last.into()))
        }
    }
}

/// Events an events read returns (the newest).
pub const EVENTS_SHOWN: usize = 200;

/// Whether a run has any array record of `key` (metadata only).
fn has_array_key(c: &RunCommit, key: &str) -> Result<bool, ReadError> {
    let mut found = false;
    modgrad_obs::stream::scan_array_meta(&c.dir.join("arrays.jsonl"), Some(c.committed[1]), |a| found |= a.key == key)?;
    Ok(found)
}

/// Distinct steps in range one history read holds (review r13: 3.2M cost about 200 MB a read).
pub const MAX_DISTINCT_STEPS: usize = 2_000_000;

/// Most bytes one growth of a scan's charge takes.
const MAX_GROW: u64 = 64 << 20;

/// Dense cells (distinct steps x wanted keys) a scan holds as `f64`.
const MAX_DENSE_CELLS: usize = 2 * MAX_HISTORY_CELLS;

/// Distinct keys a scan remembers (a name is kept once, wanted or not).
const MAX_SCAN_KEYS: usize = 65_536;

/// Bytes per distinct step a scan holds: the slot map entry, the step, `t` and a flag.
const STEP_BYTES: u64 = 56;

/// Memory a history scan holds (review r13): the base, a slot per distinct step (the slot map,
/// the step, `t` and a flag), a dense `f64` cell per step x wanted key, and the names of the
/// keys it has seen. Charged as the scan grows ([`Permit::grow`]), from counts it has, not from a
/// guess at the file: a 33 MB file of 33 fat rows costs little, one of 2M thin rows costs 100 MB.
fn scan_cost(steps: usize, dense_cells: usize, keys: usize) -> u64 {
    (1 << 20) + steps as u64 * STEP_BYTES + dense_cells as u64 * 8 + keys as u64 * 96
}

/// A history read: rows with `range.start <= step < range.end`, every
/// `stride`-th (last kept), of `keys` (empty = all). Streams the file once;
/// keeps one column per asked-for key and the steps, never a row's other
/// keys (review r12). Charged by [`history_estimate`] and the permit rides on the returned
/// block (review r13).
fn history(c: &RunCommit, keys: Vec<String>, range: Range<u64>, stride: usize) -> Result<HistoryBlock, ReadError> {
    use std::collections::{HashMap, HashSet};
    let keyless = keys.is_empty();
    // a whole-history read of a big run is refused before anything is read
    if keyless && c.committed[0] > MAX_LOAD_BYTES {
        return Err(ReadError::LoadTooLarge { bytes: c.committed[0], cap: MAX_LOAD_BYTES });
    }
    // de-duplicated and capped here, so every caller (v1, the W&B door, MCP) gets it (review r10)
    let asked: Vec<String> = keys.into_iter().take(crate::http::MAX_HISTORY_KEYS * 4).collect();
    let mut held = hold_all(1 << 20)?;
    let want: HashSet<&str> = asked.iter().map(String::as_str).collect();

    // every key of the run (a name is stored once), a column for the wanted ones, a slot per distinct step in range
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut wanted: Vec<bool> = Vec::new();
    let mut cols: Vec<Vec<f64>> = Vec::new();
    let (mut slot_of, mut steps, mut ts, mut has): (HashMap<u64, usize>, Vec<u64>, Vec<f64>, Vec<bool>) = Default::default();
    let mut live_cols = 0usize;
    let mut row_ids: Vec<usize> = Vec::new();
    let mut refused: Option<ReadError> = None;
    modgrad_obs::stream::scan_metrics(&c.dir.join("metrics.jsonl"), Some(c.committed[0]), &MetricSel::All, |step, t, cells| {
        if refused.is_some() {
            return;
        }
        // 1. register this row's keys, so the bound below sees the columns the row adds
        //    *before* any column is grown to the current step (review r13: one wide row after
        //    many narrow ones resized every new column to every step first)
        row_ids.clear();
        for (k, _) in cells {
            let id = match ids.get(&**k) {
                Some(&i) => i,
                None => {
                    if ids.len() >= MAX_SCAN_KEYS {
                        refused = Some(ReadError::TooLarge { cells: ids.len(), cap: MAX_SCAN_KEYS });
                        return;
                    }
                    let w = keyless || want.contains(&**k);
                    ids.insert(k.to_string(), wanted.len());
                    wanted.push(w);
                    cols.push(Vec::new());
                    live_cols += usize::from(w);
                    wanted.len() - 1
                }
            };
            row_ids.push(id);
        }
        // 2. the slot of this row's step, if it is in range
        let in_range = range.contains(&step);
        let new_step = in_range && !slot_of.contains_key(&step);
        let rows_after = steps.len() + usize::from(new_step);
        if rows_after > MAX_DISTINCT_STEPS {
            refused = Some(ReadError::TooManySteps { steps: rows_after, cap: MAX_DISTINCT_STEPS });
            return;
        }
        // the columns are dense: steps x wanted keys, held until the answer is built. Checked
        // with this row's new keys and step counted, before anything grows
        if rows_after.saturating_mul(live_cols) > MAX_DENSE_CELLS {
            refused = Some(ReadError::TooLarge { cells: rows_after.saturating_mul(live_cols), cap: MAX_DENSE_CELLS });
            return;
        }
        let slot = if in_range {
            let n = steps.len();
            let s = *slot_of.entry(step).or_insert(n);
            if s == n {
                steps.push(step);
                ts.push(t);
                has.push(false);
            }
            ts[s] = t;
            Some(s)
        } else {
            None
        };
        // 3. charge what the scan now holds (grown by a quarter at a time, so rarely)
        let need = scan_cost(steps.len(), steps.len().saturating_mul(live_cols), ids.len());
        if need > held.bytes() {
            if let Err(e) = held.grow((need - held.bytes()).max(held.bytes() / 4).min(MAX_GROW)) {
                refused = Some(e);
                return;
            }
        }
        // 4. the values
        if let Some(s) = slot {
            for (&id, (_, v)) in row_ids.iter().zip(cells) {
                if wanted[id] {
                    let col = &mut cols[id];
                    if col.len() <= s {
                        col.resize(s + 1, f64::NAN);
                    }
                    col[s] = *v;
                    has[s] = true;
                }
            }
        }
    })?;
    if let Some(e) = refused {
        return Err(e);
    }
    let mut known: Vec<String> = ids.keys().cloned().collect();
    known.sort_unstable();
    // only keys the run has get a column (an unknown key was a full column of NaN: review r8)
    let keys: Vec<String> = if keyless {
        known.clone()
    } else {
        let mut seen = HashSet::new();
        asked.into_iter().filter(|k| ids.contains_key(k) && seen.insert(k.clone())).take(crate::http::MAX_HISTORY_KEYS).collect()
    };
    // refused from the distinct-row bound before the answer is built (review r11)
    let bound = steps.len().div_ceil(stride.max(1)).saturating_mul(keys.len().max(1));
    if bound > MAX_HISTORY_CELLS {
        return Err(ReadError::TooLarge { cells: bound, cap: MAX_HISTORY_CELLS });
    }
    let mut order: Vec<usize> = (0..steps.len()).filter(|&i| has[i]).collect();
    order.sort_unstable_by_key(|&i| steps[i]);
    let n = order.len();
    let stride = stride.max(1);
    let pick: Vec<usize> = (0..n).filter(|i| i % stride == 0 || i + 1 == n).map(|i| order[i]).collect();
    // the columns are keys x rows: refused before they are built
    let cells = pick.len().saturating_mul(keys.len().max(1));
    if cells > MAX_HISTORY_CELLS {
        return Err(ReadError::TooLarge { cells, cap: MAX_HISTORY_CELLS });
    }
    // the answer: its columns now, about 24 bytes of JSON per cell later
    let out_cost = (cells as u64) * (8 + 24) + pick.len() as u64 * 16;
    held.grow(out_cost)?;
    let columns = keys
        .iter()
        .map(|k| {
            let col = &cols[ids[k]];
            (k.clone(), pick.iter().map(|&s| col.get(s).copied().unwrap_or(f64::NAN)).collect())
        })
        .collect();
    Ok(HistoryBlock { steps: pick.iter().map(|&s| steps[s]).collect(), t: pick.iter().map(|&s| ts[s]).collect(), columns, known, hold: Hold(Some(Arc::new(held))) })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn budget_charges_clamped_and_gives_back() {
        let b = Budget::new(16 << 20);
        assert_eq!((b.charge(0), b.charge(5 << 20), b.charge(1 << 40)), (1 << 20, 4 << 20, 4 << 20));
        let held: Vec<_> = (0..4).map(|_| b.acquire(1 << 40, Duration::from_millis(10)).unwrap()).collect();
        assert_eq!(b.available(), 0);
        // full: a reader is turned away after its wait, not queued for ever
        assert!(matches!(b.acquire(1, Duration::from_millis(30)), Err(ReadError::Busy)));
        drop(held);
        assert_eq!(b.available(), 16 << 20);
    }

    #[test]
    fn a_waiting_read_wakes_when_bytes_come_back() {
        static B: Budget = Budget::new(8 << 20);
        let p = B.acquire(1 << 40, Duration::ZERO).unwrap();
        let q = B.acquire(1 << 40, Duration::ZERO).unwrap();
        let waiter = std::thread::spawn(|| B.acquire(1 << 40, Duration::from_secs(10)).map(|_| ()));
        std::thread::sleep(Duration::from_millis(50));
        drop(p);
        waiter.join().unwrap().unwrap();
        drop(q);
        assert_eq!(B.available(), 8 << 20);
    }
}
