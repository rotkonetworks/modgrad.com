//! `State`: the single writer. Owns every run's file handles; meant to sit
//! behind `tower::buffer::Buffer` so all callers share one owner and no
//! locks are needed. After each successful write it publishes a new
//! [`Snapshot`] (committed byte lengths) for [`crate::ReadState`].

use crate::error::StateError;
use modgrad_obs::{Batch, Item, Meta, Run};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::future::{Ready, ready};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use tokio::sync::watch;

/// A `step` of `AUTO_STEP` means "next": for a history row, one past the
/// run's last logged step (0 for an empty run); for an array or event, the
/// last logged step. Resolved by [`State`], the only place that knows it.
pub const AUTO_STEP: u64 = u64::MAX;

/// One record to append, before serialisation. `t: None` means "now"
/// (seconds since the run started, stamped by the writer).
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    Log { step: u64, t: Option<f64>, items: Vec<(String, Item)> },
    Array { step: u64, t: Option<f64>, key: String, kind: String, shape: Vec<usize>, data: Vec<f32>, labels: Option<Vec<f32>> },
    Event { step: u64, t: Option<f64>, text: String },
    /// A text sample (generation), appended to `samples.jsonl`; its step
    /// resolves like an event's.
    Sample { step: u64, t: Option<f64>, sample: modgrad_obs::Sample },
}

#[derive(Debug, Clone)]
pub enum StateRequest {
    /// `meta`: client provenance (`git`, `hostname`, anything else goes to
    /// `meta.extra`). The server's own git checkout says nothing about the
    /// client, so `git` is only ever what the client sent.
    CreateRun { name: String, project: Option<String>, config: Value, meta: Option<Value> },
    /// All records for one run, written as one batch (one `write_all` per file).
    Append { run: String, records: Vec<Record> },
    Finish { run: String, summary: Value },
    /// Merge into the summary without finishing.
    Summary { run: String, summary: Value },
    /// Merge keys into `config.json`'s `config`.
    Config { run: String, config: Value },
    /// Merge keys into `config.json`'s `meta.extra` (`null` removes one).
    Meta { run: String, extra: Value },
    /// Close and delete every run `<project>/…` (files included).
    DeleteProject { project: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum StateResponse {
    Created { run: String },
    Appended { run: String, records: usize, committed: [u64; 3] },
    Finished { run: String },
    Updated { run: String },
}

/// What a reader may see of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunCommit {
    pub dir: PathBuf,
    /// Committed byte length of metrics/arrays/events.jsonl.
    pub committed: [u64; 3],
    pub finished: bool,
}

/// Immutable view published after every write.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub root: PathBuf,
    pub runs: BTreeMap<String, RunCommit>,
    /// Bumped on every publish.
    pub version: u64,
}

/// Run writers kept open at once (review r13). A writer holds four file handles, the run's
/// summary map and its key set; one per run, for every run ever seen, took 740 MB at 2,200 runs
/// and did not fit at startup. The rest of the store is only its snapshot (names and lengths);
/// a writer is reopened on a run's next write.
pub const OPEN_RUNS: usize = 128;

/// Estimated bytes the open writers may hold between them ([`Run::resident_bytes`]: key sets and
/// summary maps). The count bound alone let 130 runs of 4,096 long keys and 64 KiB summaries hold
/// 692 MB (review r14): writers are closed, least recently used first, until the sum fits. One
/// run is at most a few MiB by the key and summary caps, so it always fits alone.
pub const OPEN_BYTES: usize = 32 << 20;

/// A bounded, least-recently-used set of open run writers.
#[derive(Default)]
struct OpenRuns {
    map: HashMap<String, (Run, u64)>,
    tick: u64,
    /// Estimated bytes per open writer as of the last [`OpenRuns::settle`].
    bytes: HashMap<String, usize>,
    /// The writer the current request used: sized again by `settle`, never the one it closes.
    touched: Option<String>,
}

impl OpenRuns {
    /// The writer of `name`, opened from `dir` when it is not open (the oldest-used one is
    /// closed to make room).
    fn get(&mut self, name: &str, dir: &Path) -> Result<&mut Run, StateError> {
        self.tick += 1;
        if !self.map.contains_key(name) {
            let run = Run::open_existing(dir)?;
            self.insert(name.to_string(), run);
        }
        let e = self.map.get_mut(name).expect("just inserted");
        e.1 = self.tick;
        self.touched = Some(name.to_string());
        Ok(&mut e.0)
    }

    fn insert(&mut self, name: String, run: Run) {
        self.tick += 1;
        while self.map.len() >= OPEN_RUNS {
            if !self.close_oldest(None) {
                break;
            }
        }
        self.bytes.insert(name.clone(), run.resident_bytes());
        self.touched = Some(name.clone());
        self.map.insert(name, (run, self.tick));
    }

    /// Close the least recently used writer other than `keep`, persisting its summary (it lives
    /// in memory between writes). False when there is none to close.
    fn close_oldest(&mut self, keep: Option<&str>) -> bool {
        let Some(victim) = self.map.iter().filter(|(k, _)| Some(k.as_str()) != keep).min_by_key(|(_, (_, used))| *used).map(|(k, _)| k.clone()) else { return false };
        self.bytes.remove(&victim);
        if let Some((mut old, _)) = self.map.remove(&victim) {
            if let Err(e) = old.persist_summary() {
                tracing::warn!(run = %victim, "cannot persist the summary of a closed writer: {e}");
            }
        }
        true
    }

    /// After a request: size the writer it used again (it may have loaded or grown its key set
    /// and summary) and close the oldest others until the estimate fits [`OPEN_BYTES`] (review r14).
    fn settle(&mut self) {
        let Some(name) = self.touched.take() else { return };
        if let Some((run, _)) = self.map.get(&name) {
            self.bytes.insert(name.clone(), run.resident_bytes());
        }
        while self.bytes.values().sum::<usize>() > OPEN_BYTES {
            if !self.close_oldest(Some(&name)) {
                break;
            }
        }
    }

    /// Estimated bytes the open writers hold.
    fn resident(&self) -> usize {
        self.bytes.values().sum()
    }

    fn remove_prefix(&mut self, prefix: &str) {
        self.map.retain(|k, _| !k.starts_with(prefix));
        self.bytes.retain(|k, _| !k.starts_with(prefix));
    }
}

pub struct State {
    root: PathBuf,
    runs: OpenRuns,
    /// Last history step per run (for [`AUTO_STEP`]).
    last_step: HashMap<String, u64>,
    snap: Snapshot,
    tx: watch::Sender<Arc<Snapshot>>,
}

/// Run names are paths under `runs/`: 1 to 3 segments of `[A-Za-z0-9_.-]`.
pub fn valid_run_name(name: &str) -> bool {
    let segs: Vec<&str> = name.split('/').collect();
    !name.is_empty()
        && segs.len() <= 3
        && segs.iter().all(|s| !s.is_empty() && *s != "." && *s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)))
}

/// Whether client hostnames are stored with runs (`modgrad-server --keep-hostnames`).
/// Off by default: a hosted server publishes boards, and the name of the machine a run
/// came from is personal data the user did not choose to share.
static KEEP_HOSTNAMES: AtomicBool = AtomicBool::new(false);

/// Set once at startup from `--keep-hostnames`.
pub fn set_keep_hostnames(on: bool) {
    KEEP_HOSTNAMES.store(on, Ordering::Relaxed);
}

pub fn keep_hostnames() -> bool {
    KEEP_HOSTNAMES.load(Ordering::Relaxed)
}

impl State {
    /// Open (or create) a store at `root`, reopening every existing run
    /// under `root/runs` (torn tails are repaired). Returns the writer and
    /// the snapshot channel a [`crate::ReadState`] is built from.
    pub fn open(root: &Path) -> Result<(State, watch::Receiver<Arc<Snapshot>>), StateError> {
        let runs_dir = root.join("runs");
        std::fs::create_dir_all(&runs_dir)?;
        let mut last_step = HashMap::new();
        let mut snap = Snapshot { root: root.to_path_buf(), ..Default::default() };
        for dir in modgrad_obs::export::find_runs(&runs_dir) {
            let name = dir.strip_prefix(&runs_dir).unwrap().to_string_lossy().replace('\\', "/");
            if !valid_run_name(&name) {
                continue;
            }
            // no writer is opened here: torn tails are repaired and lengths read from the files,
            // and a writer is opened on the run's first write (review r13)
            modgrad_obs::sweep_writer_tmp(&dir);
            if let Some(s) = last_logged_step(&dir) {
                last_step.insert(name.clone(), s);
            }
            snap.runs.insert(name, RunCommit { committed: modgrad_obs::repaired_lengths(&dir)?, finished: finished(&dir), dir });
        }
        let (tx, rx) = watch::channel(Arc::new(snap.clone()));
        Ok((State { root: root.to_path_buf(), runs: OpenRuns::default(), last_step, snap, tx }, rx))
    }

    /// Estimated bytes the open writers hold (at most [`OPEN_BYTES`] after a request, unless one
    /// writer alone is larger).
    pub fn open_bytes(&self) -> usize {
        self.runs.resident()
    }

    /// Writers open now (never more than [`OPEN_RUNS`]).
    pub fn open_writers(&self) -> usize {
        self.runs.map.len()
    }

    /// The directory of a run the store knows.
    fn dir_of(&self, run: &str) -> Result<PathBuf, StateError> {
        self.snap.runs.get(run).map(|c| c.dir.clone()).ok_or_else(|| StateError::UnknownRun(run.to_string()))
    }

    fn publish(&mut self) {
        self.snap.version += 1;
        // send_replace never fails, even with no receivers
        self.tx.send_replace(Arc::new(self.snap.clone()));
    }

    fn handle(&mut self, req: StateRequest) -> Result<StateResponse, StateError> {
        match req {
            StateRequest::CreateRun { name, project, config, meta: client } => {
                if !valid_run_name(&name) {
                    return Err(StateError::InvalidRunName(name));
                }
                let dir = self.root.join("runs").join(&name);
                // no run inside another run's directory (its files/ store
                // lives there) and none around one: discovery stops at the
                // outer config.json, so the inner run would be lost on restart
                if !self.snap.runs.contains_key(&name) && self.snap.runs.keys().any(|k| nested(k, &name) || nested(&name, k)) {
                    return Err(StateError::InvalidRunName(format!("{name} (nested in or around an existing run)")));
                }
                // already open: a second create is a resume of the same run, not a reopen (which
                // re-read state from disk and reset what the open run tracks: review r11)
                if self.snap.runs.contains_key(&name) {
                    return Ok(StateResponse::Created { run: name });
                }
                let run = if dir.join("config.json").is_file() {
                    // idempotent: a client reconnecting resumes the run
                    Run::open_existing(&dir)?
                } else {
                    let mut meta = Meta::detect();
                    meta.project = project;
                    meta.git = None; // the server's checkout says nothing about the client
                    meta.hostname = None; // nor its machine name; the client's is kept only with --keep-hostnames
                    if let Some(Value::Object(mut c)) = client {
                        if let Some(g) = c.remove("git") {
                            meta.git = g.as_str().map(String::from);
                        }
                        if let Some(h) = c.remove("hostname").and_then(|h| h.as_str().map(String::from)) {
                            if keep_hostnames() {
                                meta.hostname = Some(h);
                            }
                        }
                        if !c.is_empty() {
                            meta.extra = Some(Value::Object(c));
                        }
                    }
                    Run::create_in(&dir, &name, &config, meta)?
                };
                if let Some(s) = last_logged_step(&dir) {
                    self.last_step.entry(name.clone()).or_insert(s);
                }
                self.snap.runs.insert(name.clone(), RunCommit { dir, committed: run.committed()?, finished: false });
                self.runs.insert(name.clone(), run);
                self.publish();
                Ok(StateResponse::Created { run: name })
            }
            StateRequest::Append { run, records } => {
                let dir = self.dir_of(&run)?;
                let r = self.runs.get(&run, &dir)?;
                // serialise and validate everything first: an invalid record
                // rejects the whole append before any byte is written
                let now = r.elapsed();
                let mut last = self.last_step.get(&run).copied();
                let mut b = Batch::default();
                for rec in &records {
                    match rec {
                        Record::Log { step, t, items } => {
                            let s = if *step == AUTO_STEP { last.map_or(0, |l| l + 1) } else { *step };
                            b.push_log(s, t.unwrap_or(now), items)?;
                            last = Some(last.map_or(s, |l| l.max(s)));
                        }
                        Record::Array { step, t, key, kind, shape, data, labels } => {
                            let s = if *step == AUTO_STEP { last.unwrap_or(0) } else { *step };
                            // an array-only step is a logged step too
                            last = Some(last.map_or(s, |l| l.max(s)));
                            b.arrays.push(modgrad_obs::array_line(s, t.unwrap_or(now), key, kind, shape, data, labels.as_deref(), None)?)
                        }
                        Record::Event { step, t, text } => b.push_event(if *step == AUTO_STEP { last.unwrap_or(0) } else { *step }, t.unwrap_or(now), text),
                        Record::Sample { step, t, sample } => b.push_sample(if *step == AUTO_STEP { last.unwrap_or(0) } else { *step }, t.unwrap_or(now), sample),
                    }
                }
                // metric and array keys both count: readers build an entry per key (review r11)
                let mut new: Vec<String> = Vec::new();
                for rec in &records {
                    match rec {
                        Record::Log { items, .. } => new.extend(items.iter().map(|(k, it)| format!("{}:{k}", if matches!(it, modgrad_obs::Item::Scalar(_)) { "m" } else { "a" }))),
                        Record::Array { key, .. } => new.push(format!("a:{key}")),
                        _ => {}
                    }
                }
                let total = r.key_count_with(&new);
                if total > modgrad_obs::MAX_RUN_KEYS {
                    return Err(StateError::Obs(format!("a run has at most {} distinct metric and array keys (this write would make {total}); log per-item values as one array or a table instead", modgrad_obs::MAX_RUN_KEYS)));
                }
                r.add_keys(&new)?;
                r.append_batch(&b)?;
                if let Some(l) = last {
                    self.last_step.insert(run.clone(), l);
                }
                let committed = r.committed()?;
                if let Some(c) = self.snap.runs.get_mut(&run) {
                    c.committed = committed;
                }
                self.publish();
                Ok(StateResponse::Appended { run, records: records.len(), committed })
            }
            StateRequest::Finish { run, summary } => {
                let dir = self.dir_of(&run)?;
                let r = self.runs.get(&run, &dir)?;
                r.finish_in_place(&summary)?;
                if let Some(c) = self.snap.runs.get_mut(&run) {
                    c.finished = true;
                }
                self.publish();
                Ok(StateResponse::Finished { run })
            }
            StateRequest::Summary { run, summary } => {
                let dir = self.dir_of(&run)?;
                self.runs.get(&run, &dir)?.update_summary(&summary)?;
                self.publish();
                Ok(StateResponse::Updated { run })
            }
            StateRequest::Config { run, config } => {
                let dir = self.dir_of(&run)?;
                self.runs.get(&run, &dir)?.update_config(&config)?;
                self.publish();
                Ok(StateResponse::Updated { run })
            }
            StateRequest::Meta { run, extra } => {
                let dir = self.dir_of(&run)?;
                self.runs.get(&run, &dir)?.update_meta_extra(&extra)?;
                self.publish();
                Ok(StateResponse::Updated { run })
            }
            StateRequest::DeleteProject { project } => {
                if project.contains('/') || !valid_run_name(&project) {
                    return Err(StateError::InvalidRunName(project));
                }
                let prefix = format!("{project}/");
                // drop the handles before the files go
                self.runs.remove_prefix(&prefix);
                self.last_step.retain(|k, _| !k.starts_with(&prefix));
                self.snap.runs.retain(|k, _| !k.starts_with(&prefix));
                match std::fs::remove_dir_all(self.root.join("runs").join(&project)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
                self.publish();
                Ok(StateResponse::Updated { run: project })
            }
        }
    }
}

/// `inner` is `outer` or below it as a path (`p/r` and `p/r/files`).
fn nested(outer: &str, inner: &str) -> bool {
    inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'))
}

/// Last logged step: the larger of the last complete lines of
/// `metrics.jsonl` and `arrays.jsonl` (a step may hold only arrays).
pub(crate) fn last_logged_step(dir: &Path) -> Option<u64> {
    ["metrics.jsonl", "arrays.jsonl"].into_iter().filter_map(|f| tail_step(&dir.join(f))).max()
}

/// Step of the last complete line of a jsonl file (reads the tail only).
fn tail_step(path: &Path) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let from = len.saturating_sub(64 * 1024);
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    buf.split(|&b| b == b'\n').rev().filter(|l| !l.is_empty()).find_map(|l| serde_json::from_slice::<Value>(l).ok()?["step"].as_u64())
}

fn finished(dir: &Path) -> bool {
    std::fs::read(dir.join("summary.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["finished"] == true)
}

impl tower::Service<StateRequest> for State {
    type Response = StateResponse;
    type Error = StateError;
    type Future = Ready<Result<StateResponse, StateError>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), StateError>> {
        Poll::Ready(Ok(()))
    }

    /// Writes are small appends done synchronously by the single owner (the
    /// `Buffer` worker); the response future is already resolved.
    fn call(&mut self, req: StateRequest) -> Self::Future {
        let span = tracing::debug_span!("state", kind = req_kind(&req));
        let _g = span.enter();
        let r = self.handle(req);
        self.runs.settle();
        ready(r)
    }
}

fn req_kind(r: &StateRequest) -> &'static str {
    match r {
        StateRequest::CreateRun { .. } => "create_run",
        StateRequest::Append { .. } => "append",
        StateRequest::Finish { .. } => "finish",
        StateRequest::Summary { .. } => "summary",
        StateRequest::Config { .. } => "config",
        StateRequest::Meta { .. } => "meta",
        StateRequest::DeleteProject { .. } => "delete_project",
    }
}
