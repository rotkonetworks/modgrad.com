//! `Live`: change notifications for the dashboard (served as SSE).
//!
//! One task watches the snapshot channel that [`crate::State`] publishes
//! after every write. It keeps the committed byte lengths it last saw per
//! run and, on each new snapshot, reads only the bytes in between from
//! `metrics.jsonl` / `events.jsonl`. Those bytes are whole lines (the
//! committed-length invariant), and because the diff is against what this
//! task last saw, `watch` coalescing several writes into one wake-up loses
//! nothing. `State` is untouched; this is a reader like [`crate::ReadState`].
//!
//! Text samples (`samples.jsonl`) are outside the committed-length
//! snapshot, but every sample write publishes one; this task tracks how far
//! into that file it has read (up to the last complete line) and ships the
//! new lines the same way.
//!
//! Messages go out on a `broadcast` channel. A subscriber that falls
//! behind gets [`LiveKind::Resync`] and should refetch.

use crate::read::{ReadRequest, ReadResponse, ReadState};
use crate::state::Snapshot;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::broadcast;
use tower::ServiceExt;

/// Larger deltas are not shipped; subscribers get `Resync` for that run and
/// fetch it. Every message sits in one ring shared by all tenants until the
/// slowest subscriber reads it, and a stalled reader never does, so messages
/// stay small (review r9: 4 MiB deltas x the ring pinned a gigabyte).
pub const MAX_DELTA_BYTES: u64 = 64 << 10;
/// Messages the shared ring holds.
const RING: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveKind {
    /// A run appeared; `data.entry` is its index entry (as in `api/index`).
    Run,
    /// New history rows: `data.rows` = `[{step, t, key: value, ...}]`.
    Rows,
    /// New events: `data.events` = `[{step, t, text}]`.
    Events,
    /// New text samples: `data.samples` = `[{step, t, key, prompt, completion, ...}]`
    /// (as in `samples.jsonl`); `data.n` = the run's sample count after them.
    Samples,
    /// The run's summary changed (`data.finished` says whether it ended).
    Summary,
    /// Offsets, not rows (design `obs-client-side.md` §3.3): `data` =
    /// `{stream, committed, finished}`, `stream` one of `metrics`, `arrays`,
    /// `events`, `samples` and `committed` its new committed byte length
    /// (the `X-Obs-Committed` of `GET .../raw/<stream>`). Sent when a stream
    /// grows, when a run appears with data, and (for every stream) when the
    /// run finishes. A few hundred bytes whatever the write, so it does not
    /// feed the ring-amplification class of review r9; the client fetches
    /// the new range itself. Sent alongside the older kinds until the
    /// dashboard has moved.
    Committed,
    /// Too much changed to ship; refetch `data.run` (or everything if absent).
    Resync,
}

impl LiveKind {
    pub fn name(self) -> &'static str {
        match self {
            LiveKind::Run => "run",
            LiveKind::Rows => "rows",
            LiveKind::Events => "events",
            LiveKind::Samples => "samples",
            LiveKind::Summary => "summary",
            LiveKind::Committed => "committed",
            LiveKind::Resync => "resync",
        }
    }
}

/// One change. `data` always holds `run` and `unix` (server time).
#[derive(Debug, Clone)]
pub struct LiveMsg {
    pub kind: LiveKind,
    pub run: String,
    pub data: Value,
}

#[derive(Clone)]
pub struct Live {
    tx: broadcast::Sender<Arc<LiveMsg>>,
    read: ReadState,
}

#[derive(Clone, Copy)]
struct Seen {
    committed: [u64; 3],
    finished: bool,
    summary_mtime: Option<std::time::SystemTime>,
    config_mtime: Option<std::time::SystemTime>,
    /// An entry rebuild is held back (throttle or timeout) and due at `entry_at`.
    deferred: bool,
    /// Bytes of `samples.jsonl` read (always ends at a line end) and the lines in them.
    samples: (u64, u64),
    /// Committed lengths last announced as [`LiveKind::Committed`] (metrics, arrays, events, samples).
    announced: [u64; 4],
    /// The earliest an array append alone may rebuild this run's entry again (unix seconds).
    entry_at: f64,
}

/// Fewest seconds between two entry rebuilds of one run for array appends
/// alone, and how many times its last rebuild's cost to wait at least: a
/// rebuild reads the whole run, and the live task serves every tenant
/// (review r3b: a tenant logging small tensors held everyone's updates for
/// seconds). New runs and config changes are sent at once.
const ENTRY_EVERY: f64 = 2.0;
/// Longest the diff loop waits for one run's entry: it serves every tenant.
const ENTRY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const ENTRY_COST_FACTOR: f64 = 10.0;

/// `(bytes up to the last newline, newline count)` of a run's `samples.jsonl`.
fn samples_extent(dir: &Path) -> (u64, u64) {
    // streamed in 64 KiB chunks: the whole file was read into memory on every large append
    // (review r13)
    let Ok(mut f) = std::fs::File::open(dir.join(modgrad_obs::SAMPLES_FILE)) else { return (0, 0) };
    let (mut buf, mut at, mut end, mut lines) = (vec![0u8; 64 << 10], 0u64, 0u64, 0u64);
    loop {
        match f.read(&mut buf) {
            Ok(0) | Err(_) => return (end, lines),
            Ok(n) => {
                if let Some(i) = buf[..n].iter().rposition(|&c| c == b'\n') {
                    end = at + i as u64 + 1;
                }
                lines += buf[..n].iter().filter(|&&c| c == b'\n').count() as u64;
                at += n as u64;
            }
        }
    }
}

/// New complete sample lines after byte `from`: `(lines, bytes consumed,
/// newline count)`, or `None` when there is nothing new. Over
/// [`MAX_DELTA_BYTES`] it returns `Err` with the file's current extent.
/// `Ok((lines, bytes, newlines))`, or `Err(extent)` when too much is new.
type SamplesDelta = Result<(Vec<Value>, u64, u64), (u64, u64)>;

fn new_samples(dir: &Path, from: u64) -> std::io::Result<Option<SamplesDelta>> {
    let path = dir.join(modgrad_obs::SAMPLES_FILE);
    let len = match std::fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(_) => return Ok(None),
    };
    if len <= from {
        return Ok(None);
    }
    if len - from > MAX_DELTA_BYTES {
        return Ok(Some(Err(samples_extent(dir))));
    }
    let mut f = std::fs::File::open(&path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut buf = vec![0u8; (len - from) as usize];
    f.read_exact(&mut buf)?;
    // a line still being written stays for the next round
    let Some(end) = buf.iter().rposition(|&c| c == b'\n') else { return Ok(None) };
    let buf = &buf[..=end];
    let n = buf.iter().filter(|&&c| c == b'\n').count() as u64;
    // a stored line whose `meta` is over its limits is not built into a tree (review r13)
    let lines = buf.split(|&b| b == b'\n').filter(|l| !l.is_empty()).filter(|l| std::str::from_utf8(l).is_ok_and(modgrad_obs::sample_meta_ok)).filter_map(|l| serde_json::from_slice(l).ok()).collect();
    Ok(Some(Ok((lines, end as u64 + 1, n))))
}

/// Lines in `[from, to)` of a JSONL file, parsed (bad lines skipped).
fn read_lines(path: &Path, from: u64, to: u64) -> std::io::Result<Vec<Value>> {
    if to <= from {
        return Ok(Vec::new());
    }
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut buf = vec![0u8; (to - from) as usize];
    f.read_exact(&mut buf)?;
    Ok(buf.split(|&b| b == b'\n').filter(|l| !l.is_empty()).filter_map(|l| serde_json::from_slice(l).ok()).collect())
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub fn unix_of(t: std::time::SystemTime) -> f64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Live {
    /// Spawn the diff task (needs a tokio runtime).
    pub fn spawn(read: ReadState) -> Live {
        let (tx, _) = broadcast::channel(RING);
        let live = Live { tx: tx.clone(), read: read.clone() };
        let mut rx = read.subscribe();
        let first = rx.borrow_and_update().clone();
        let mut seen: HashMap<String, Seen> = first
            .runs
            .iter()
            .map(|(k, c)| (k.clone(), Seen { committed: c.committed, finished: c.finished, summary_mtime: mtime(&c.dir.join("summary.json")), config_mtime: mtime(&c.dir.join("config.json")), samples: samples_extent(&c.dir), announced: [c.committed[0], c.committed[1], c.committed[2], samples_extent(&c.dir).0], entry_at: 0.0, deferred: false }))
            .collect();
        let reader = live.clone();
        tokio::spawn(async move {
            loop {
                // a new snapshot, or (when an entry rebuild was held back by ENTRY_EVERY) the
                // moment it is due, so a throttled change still goes out without another write
                let pending = seen.iter().any(|(r, s)| s.deferred || rx.borrow().runs.get(r).is_some_and(|c| c.committed[1] != s.committed[1]));
                if pending {
                    match tokio::time::timeout(std::time::Duration::from_secs_f64(ENTRY_EVERY), rx.changed()).await {
                        Ok(Err(_)) => break,
                        _ => {}
                    }
                } else if rx.changed().await.is_err() {
                    break;
                }
                let snap = rx.borrow_and_update().clone();
                for m in reader.diff(&snap, &mut seen).await {
                    // no receivers is fine
                    let _ = tx.send(Arc::new(m));
                }
            }
        });
        live
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<LiveMsg>> {
        self.tx.subscribe()
    }

    /// Per-run state for a fresh subscriber: `{run, updated_unix,
    /// finished, last_step}` where `updated_unix` is the mtime of
    /// `metrics.jsonl` (when the last row landed).
    pub fn hello(&self, keep: &dyn Fn(&str) -> bool) -> Value {
        let snap = self.read.snapshot();
        let list: Vec<Value> = snap
            .runs
            .iter()
            .filter(|(k, _)| keep(k))
            .map(|(k, c)| json!({ "run": k, "finished": c.finished, "updated_unix": mtime(&c.dir.join("metrics.jsonl")).map(unix_of) }))
            .collect();
        json!({ "unix": modgrad_obs::now_unix(), "version": snap.version, "runs": list })
    }

    async fn entry(&self, run: &str) -> Option<Value> {
        match self.read.clone().oneshot(ReadRequest::ListRuns { filter: None, only: Some(vec![run.to_string()]) }).await {
            // one entry, so one tree (review r13)
            Ok(ReadResponse::Runs(v)) => v.first().and_then(|e| serde_json::from_str::<Value>(e).ok()).filter(|e| e["id"] == run),
            _ => None,
        }
    }

    async fn diff(&self, snap: &Snapshot, seen: &mut HashMap<String, Seen>) -> Vec<LiveMsg> {
        let now = modgrad_obs::now_unix();
        let mut out = Vec::new();
        let msg = |kind, run: &str, mut data: Value| {
            data["run"] = json!(run);
            data["unix"] = json!(now);
            LiveMsg { kind, run: run.to_string(), data }
        };
        for (run, c) in &snap.runs {
            let fresh = !seen.contains_key(run);
            let prev = seen.get(run).copied().unwrap_or(Seen { committed: [0; 3], finished: false, summary_mtime: None, config_mtime: None, samples: (0, 0), announced: [0; 4], entry_at: 0.0, deferred: false });
            let cm = mtime(&c.dir.join("config.json"));
            // the entry carries config, the arrays index and last_step: re-send
            // it when config changes after the first rows or arrays land; for array appends
            // alone at most every ENTRY_EVERY seconds (the change stays pending until then)
            let mut arrays_seen = c.committed[1];
            let mut entry_at = prev.entry_at;
            let mut cm_seen = cm;
            let mut deferred = false;
            let changed = fresh || cm != prev.config_mtime || c.committed[1] != prev.committed[1];
            // config changes wait for the throttle too (review r11: they rebuilt at once, and this
            // loop serves every tenant), and a build that takes too long is skipped and retried
            if changed && !fresh && now < prev.entry_at {
                arrays_seen = prev.committed[1];
                cm_seen = prev.config_mtime;
                deferred = true;
            } else if changed {
                let t0 = std::time::Instant::now();
                match tokio::time::timeout(ENTRY_TIMEOUT, self.entry(run)).await {
                    Ok(entry) => {
                        out.push(msg(LiveKind::Run, run, json!({ "entry": entry.unwrap_or(Value::Null) })));
                        entry_at = now + ENTRY_EVERY.max(ENTRY_COST_FACTOR * t0.elapsed().as_secs_f64());
                    }
                    Err(_) => {
                        // pending: try again after a long pause; clients fetch the run meanwhile
                        out.push(msg(LiveKind::Resync, run, json!({})));
                        arrays_seen = prev.committed[1];
                        cm_seen = None;
                        deferred = true;
                        entry_at = now + ENTRY_EVERY.max(ENTRY_COST_FACTOR * ENTRY_TIMEOUT.as_secs_f64());
                    }
                }
            }
            let mut resync = false;
            for (i, kind, field) in [(0usize, LiveKind::Rows, "rows"), (2, LiveKind::Events, "events")] {
                let (from, to) = (prev.committed[i], c.committed[i]);
                if to <= from || fresh {
                    // a fresh run's existing lines are already in its entry
                    continue;
                }
                if to - from > MAX_DELTA_BYTES {
                    resync = true;
                    continue;
                }
                let path = c.dir.join(modgrad_obs::JSONL_FILES[i]);
                let p2 = path.clone();
                match tokio::task::spawn_blocking(move || read_lines(&p2, from, to)).await {
                    Ok(Ok(lines)) if !lines.is_empty() => out.push(msg(kind, run, json!({ field: lines }))),
                    Ok(Ok(_)) => {}
                    _ => resync = true,
                }
            }
            // a fresh run's samples are counted in its entry (`n_samples`)
            let dir = c.dir.clone();
            let mut samples = prev.samples;
            if fresh {
                samples = tokio::task::spawn_blocking(move || samples_extent(&dir)).await.unwrap_or((0, 0));
            } else {
                let from = prev.samples.0;
                match tokio::task::spawn_blocking(move || new_samples(&dir, from)).await {
                    Ok(Ok(None)) => {}
                    Ok(Ok(Some(Ok((lines, bytes, n))))) => {
                        samples = (from + bytes, prev.samples.1 + n);
                        if !lines.is_empty() {
                            out.push(msg(LiveKind::Samples, run, json!({ "samples": lines, "n": samples.1 })));
                        }
                    }
                    Ok(Ok(Some(Err(extent)))) => {
                        resync = true;
                        samples = extent;
                    }
                    _ => resync = true,
                }
            }
            if resync {
                out.push(msg(LiveKind::Resync, run, json!({})));
            }
            // offsets only: one small message per stream that grew (all of them on finish)
            let now_committed = [c.committed[0], c.committed[1], c.committed[2], samples.0];
            let finish_flip = !fresh && c.finished != prev.finished;
            for (i, stream) in crate::raw::STREAMS.iter().enumerate() {
                if now_committed[i] != prev.announced[i] || finish_flip {
                    out.push(msg(LiveKind::Committed, run, json!({ "stream": stream, "committed": now_committed[i], "finished": c.finished })));
                }
            }
            let sm = mtime(&c.dir.join("summary.json"));
            if !fresh && (c.finished != prev.finished || sm != prev.summary_mtime) {
                let summary = std::fs::read(c.dir.join("summary.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null);
                out.push(msg(LiveKind::Summary, run, json!({ "finished": c.finished, "summary": summary })));
            }
            seen.insert(run.clone(), Seen { committed: [c.committed[0], arrays_seen, c.committed[2]], finished: c.finished, summary_mtime: sm, config_mtime: cm_seen, samples, announced: now_committed, entry_at, deferred });
        }
        out
    }
}
