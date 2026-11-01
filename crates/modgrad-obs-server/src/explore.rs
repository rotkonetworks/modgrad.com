//! `GET /api/v1/explore`: the public boards, for a first-time visitor and the landing page.
//!
//! What a card may show, and only that: the project's name, its owner's public handle (if the
//! owner set one), the owner's description, the run count, the newest write time, a few metric
//! names of its newest run, and a downsampled series (at most [`SERIES_POINTS`] points) of one
//! loss-like metric of that run. Everything else an index entry carries (hostname, git, config,
//! summary) never passes through, and neither does the owner's account id.
//!
//! Which projects: those [`crate::auth::Auth::explore_projects`] gives (owned, public, an owner
//! that signed in on the web, not an SSH key's project) that have at least one run. Never a
//! private project, an unowned one (an unclaimed `anon-…` board included) or an SSH key's project;
//! a claimed `anon-…` board shows once its owner makes it public.
//!
//! Cost (the bounded-read patterns of reviews r3b, r11-r15):
//! * The response does not depend on who asks (no cookie or token is read), so it is cached.
//! * The directory (projects sorted by newest write) is built from the snapshot and file times
//!   alone, by one builder at a time, at most once per [`TTL`]; the per-project pass is a range
//!   of the snapshot's sorted run map, with at most [`MAX_STATS_PER_PROJECT`] runs stat'ed.
//! * A card's metric names and series come from bounded reads of the newest run's committed
//!   `metrics.jsonl`: the whole file when it is at most [`WHOLE`] bytes, else [`SERIES_POINTS`]
//!   windows of [`WINDOW`] bytes spread over it (plus the last window for the key names), each
//!   read charged to the read budget first. Never a full scan of a large run. A card is rebuilt
//!   at most once per [`TTL`] and only when that run grew. A page builds at most `limit` cards.
//! * Owner handle, description and visibility are read from the account store at answer time,
//!   so a project made private (or an owner's edit) shows at once; the page cache is also
//!   cleared on every change through the portal.

use crate::http::{ApiError, AppState};
use axum::extract::{Query, State as AxState};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Bound;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Cards per page when `limit` is not given.
pub const PAGE_DEFAULT: usize = 24;
/// Most cards per page.
pub const PAGE_MAX: usize = 50;
/// Most points of a card's series.
pub const SERIES_POINTS: usize = 64;
/// Most metric names of a card.
pub const TOP_METRICS: usize = 8;
/// How long the directory and a card are reused.
pub const TTL: Duration = Duration::from_secs(60);
/// Bytes of one sampled window of `metrics.jsonl`.
pub const WINDOW: usize = 8 << 10;
/// A `metrics.jsonl` at most this long is read whole (no more than the windows would read).
pub const WHOLE: u64 = (SERIES_POINTS * WINDOW) as u64;
/// Runs of one project whose file times are read for its activity.
pub const MAX_STATS_PER_PROJECT: usize = crate::http::MAX_INDEX_PROJECT;
/// Projects the directory holds (the most recently active).
pub const MAX_LISTED: usize = 5000;
/// Cards kept.
const MAX_CARDS: usize = 4096;
/// Distinct keys a card read remembers.
const MAX_KEYS: usize = 512;
/// The one origin besides the app's own that may read this route from a browser.
pub const ALLOW_ORIGIN: &str = "https://modgrad.com";

/// The caches behind the route; cheap to clone (shared).
#[derive(Clone, Default)]
pub struct Explore(Arc<Inner>);

#[derive(Default)]
struct Inner {
    dir: Mutex<Option<(Instant, Arc<Vec<Entry>>)>>,
    /// project -> (built, newest run, its committed metrics length, card)
    cards: Mutex<HashMap<String, (Instant, String, u64, Arc<Card>)>>,
    /// One builder at a time (review r11: concurrent misses each built).
    build: Mutex<()>,
}

impl Explore {
    /// Forget what is cached (an owner changed a project's visibility or description).
    pub fn clear(&self) {
        *self.0.dir.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.0.cards.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[derive(Debug, Clone)]
struct Entry {
    project: String,
    runs: usize,
    last_unix: Option<f64>,
    newest: String,
}

#[derive(Debug, Clone, Default, Serialize)]
struct Card {
    metrics: Vec<String>,
    series: Option<Series>,
}

#[derive(Debug, Clone, Serialize)]
struct Series {
    key: String,
    step: Vec<u64>,
    value: Vec<f64>,
}

#[derive(Serialize)]
struct Item<'a> {
    project: &'a str,
    owner: Option<String>,
    description: Option<String>,
    runs: usize,
    last_unix: Option<f64>,
    run: &'a str,
    metrics: &'a [String],
    series: Option<&'a Series>,
}

/// The projects Explore lists, newest write first (stat-only).
fn directory(st: &AppState) -> Vec<Entry> {
    let snap = st.read.snapshot();
    let mut out = Vec::new();
    for (project, _, _) in st.auth.explore_projects() {
        let prefix = format!("{project}/");
        let (mut runs, mut last, mut newest) = (0usize, None::<f64>, None::<&String>);
        for (id, c) in snap.runs.range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded)).take_while(|(k, _)| k.starts_with(&prefix)) {
            runs += 1;
            if runs > MAX_STATS_PER_PROJECT {
                continue;
            }
            let t = ["metrics.jsonl", "config.json"].iter().filter_map(|f| std::fs::metadata(c.dir.join(f)).and_then(|m| m.modified()).ok()).map(crate::live::unix_of).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))));
            if newest.is_none() || t > last {
                last = t.or(last);
                newest = Some(id);
            }
        }
        if let Some(n) = newest {
            out.push(Entry { project, runs, last_unix: last, newest: n.clone() });
        }
    }
    out.sort_by(|a, b| b.last_unix.partial_cmp(&a.last_unix).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.project.cmp(&b.project)));
    out.truncate(MAX_LISTED);
    out
}

/// Rank of a metric name as the card's series: lower is better; None = not loss-like.
fn loss_rank(k: &str) -> Option<u8> {
    let l = k.to_ascii_lowercase();
    if !l.contains("loss") {
        return None;
    }
    if matches!(l.as_str(), "loss" | "train/loss" | "train_loss" | "train.loss" | "training/loss") {
        return Some(0);
    }
    if ["val", "eval", "test", "valid"].iter().any(|w| l.contains(w)) {
        return Some(2);
    }
    Some(1)
}

/// Keys a card never names: the wandb client's bookkeeping (`_step`, `_runtime`, ...) and system stats.
fn shown_key(k: &str) -> bool {
    !k.starts_with('_') && !k.starts_with("system/") && !k.starts_with("sys/")
}

/// `len` bytes of `path` from `off` (fewer at the end).
fn read_at(path: &Path, off: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(off))?;
    let mut buf = Vec::with_capacity(len);
    f.take(len as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// The complete lines of a window read from `off` (the first, partial one dropped unless `off` is 0).
fn whole_lines(buf: &[u8], off: u64) -> &[u8] {
    let start = if off == 0 { 0 } else { buf.iter().position(|&b| b == b'\n').map_or(buf.len(), |i| i + 1) };
    let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    if start < end { &buf[start..end] } else { &[] }
}

/// Rows of `bytes` (whole lines), each to `f(step, cells)`.
fn rows(bytes: &[u8], sel: &modgrad_obs::stream::MetricSel, mut f: impl FnMut(u64, &[(std::borrow::Cow<'_, str>, f64)])) {
    let mut sc = modgrad_obs::stream::ChunkScanner::default();
    sc.metrics(bytes, sel, |step, _, cells| f(step, cells));
}

/// A card from the committed part of a run's `metrics.jsonl` (`len` bytes), by bounded reads only.
fn card_of(path: &Path, len: u64) -> Result<Card, ApiError> {
    use modgrad_obs::stream::MetricSel;
    if len == 0 {
        return Ok(Card::default());
    }
    let whole = len <= WHOLE;
    // the read budget, for the bytes read and what is kept from them (at most the same again)
    let _hold = crate::read::hold_for(if whole { 2 * len } else { 2 * (SERIES_POINTS as u64 + 2) * WINDOW as u64 }).map_err(ApiError::Read)?;
    let file = || -> Result<Vec<u8>, ApiError> { read_at(path, 0, len as usize).map_err(|e| ApiError::Bad(e.to_string())) };
    let window = |off: u64| -> Result<Vec<u8>, ApiError> { read_at(path, off, WINDOW.min((len - off) as usize)).map_err(|e| ApiError::Bad(e.to_string())) };
    let all = if whole { Some(file()?) } else { None };

    // 1. key names: the whole file, or its first and last windows; later rows' keys rank first
    let mut seen: HashMap<String, (usize, usize)> = HashMap::new(); // key -> (count, last row index)
    let mut row_i = 0usize;
    let mut note = |cells: &[(std::borrow::Cow<'_, str>, f64)]| {
        row_i += 1;
        for (k, _) in cells {
            if let Some(e) = seen.get_mut(&**k) {
                e.0 += 1;
                e.1 = row_i;
            } else if seen.len() < MAX_KEYS && shown_key(k) {
                seen.insert(k.to_string(), (1, row_i));
            }
        }
    };
    match &all {
        Some(b) => rows(b, &MetricSel::All, |_, c| note(c)),
        None => {
            for off in [0, len.saturating_sub(WINDOW as u64)] {
                let b = window(off)?;
                rows(whole_lines(&b, off), &MetricSel::All, |_, c| note(c));
            }
        }
    }
    let mut keys: Vec<(String, (usize, usize))> = seen.into_iter().collect();
    // most recently present first, then most frequent, then by name
    keys.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(b.1.0.cmp(&a.1.0)).then(a.0.cmp(&b.0)));
    let series_key = keys.iter().filter_map(|(k, _)| loss_rank(k).map(|r| (r, k))).min_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1))).map(|(_, k)| k.clone()).or_else(|| keys.first().map(|(k, _)| k.clone()));
    // the series' key first, then the others
    let mut metrics: Vec<String> = series_key.iter().cloned().chain(keys.iter().map(|(k, _)| k.clone()).filter(|k| Some(k) != series_key.as_ref())).take(TOP_METRICS).collect();
    metrics.dedup();
    let Some(key) = series_key else { return Ok(Card { metrics, series: None }) };

    // 2. the series: every row of the key in a small file, else the first row of it in each window
    let sel = MetricSel::Keys(BTreeSet::from([key.clone()]));
    let mut pts: BTreeMap<u64, f64> = BTreeMap::new();
    match &all {
        Some(b) => rows(b, &sel, |step, c| {
            if let Some((_, v)) = c.first() {
                pts.insert(step, *v);
            }
        }),
        None => {
            for i in 0..SERIES_POINTS as u64 {
                let off = i * len / SERIES_POINTS as u64;
                let b = window(off)?;
                let mut got = false;
                rows(whole_lines(&b, off), &sel, |step, c| {
                    if !got && let Some((_, v)) = c.first() {
                        pts.insert(step, *v);
                        got = true;
                    }
                });
            }
            // and the newest value
            let off = len.saturating_sub(WINDOW as u64);
            let b = window(off)?;
            let mut last = None;
            rows(whole_lines(&b, off), &sel, |step, c| {
                if let Some((_, v)) = c.first() {
                    last = Some((step, *v));
                }
            });
            if let Some((s, v)) = last {
                pts.insert(s, v);
            }
        }
    }
    let pts: Vec<(u64, f64)> = pts.into_iter().filter(|(_, v)| v.is_finite()).collect();
    let pts = downsample(&pts, SERIES_POINTS);
    let series = (!pts.is_empty()).then(|| Series { key, step: pts.iter().map(|p| p.0).collect(), value: pts.iter().map(|p| round_sig(p.1)).collect() });
    Ok(Card { metrics, series })
}

/// At most `n` of `pts`, evenly spaced, the first and last kept.
fn downsample(pts: &[(u64, f64)], n: usize) -> Vec<(u64, f64)> {
    if pts.len() <= n || n < 2 {
        return pts.iter().take(n.max(1)).copied().collect();
    }
    let mut idx: Vec<usize> = (0..n).map(|i| i * (pts.len() - 1) / (n - 1)).collect();
    idx.dedup();
    idx.into_iter().map(|i| pts[i]).collect()
}

/// Six significant digits: a sparkline needs no more, and the answer stays small.
fn round_sig(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    format!("{v:.5e}").parse().unwrap_or(v)
}

/// The directory, from the cache or built (by one builder at a time).
fn cached_directory(st: &AppState) -> Arc<Vec<Entry>> {
    let x = &st.explore.0;
    let fresh = |x: &Inner| x.dir.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(at, _)| at.elapsed() < TTL).map(|(_, d)| d.clone());
    if let Some(d) = fresh(x) {
        return d;
    }
    let _b = x.build.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = fresh(x) {
        return d;
    }
    let d = Arc::new(directory(st));
    *x.dir.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), d.clone()));
    d
}

/// A project's card, from the cache or built from its newest run.
fn cached_card(st: &AppState, e: &Entry) -> Arc<Card> {
    let x = &st.explore.0;
    let snap = st.read.snapshot();
    let Some(c) = snap.runs.get(&e.newest) else { return Arc::default() };
    let len = c.committed[0];
    if let Some((at, run, l, card)) = x.cards.lock().unwrap_or_else(|e| e.into_inner()).get(&e.project)
        && *run == e.newest
        && (*l == len || at.elapsed() < TTL)
    {
        return card.clone();
    }
    // a run that cannot be read (budget full, file gone) shows no series; it is tried again next time
    let card = match card_of(&c.dir.join("metrics.jsonl"), len) {
        Ok(card) => Arc::new(card),
        Err(_) => return Arc::default(),
    };
    let mut m = x.cards.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= MAX_CARDS {
        m.clear();
    }
    m.insert(e.project.clone(), (Instant::now(), e.newest.clone(), len, card.clone()));
    card
}

/// `GET /api/v1/explore?limit=&offset=`: `{generated_unix, total, offset, limit, next_offset,
/// projects: [{project, owner, description, runs, last_unix, run, metrics, series: {key, step,
/// value} | null}]}`, newest activity first. Public data: it reads no cookie or token, and
/// `Access-Control-Allow-Origin` lets the landing page read it (no credentials).
pub async fn explore(AxState(st): AxState<AppState>, Query(q): Query<HashMap<String, String>>) -> Result<Response, ApiError> {
    let num = |k: &str| q.get(k).map(|v| v.parse::<usize>().map_err(|_| ApiError::Bad(format!("{k} must be a whole number")))).transpose();
    let limit = num("limit")?.unwrap_or(PAGE_DEFAULT).clamp(1, PAGE_MAX);
    let offset = num("offset")?.unwrap_or(0).min(MAX_LISTED);
    let body = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let dir = cached_directory(&st);
        let page: Vec<&Entry> = dir.iter().skip(offset).take(limit).collect();
        let cards: Vec<Arc<Card>> = {
            let _b = st.explore.0.build.lock().unwrap_or_else(|e| e.into_inner());
            page.iter().map(|e| cached_card(&st, e)).collect()
        };
        // who owns it and whether it is still public, as of now (not as of the cache)
        let listed: HashMap<String, (Option<String>, Option<String>)> = st.auth.explore_projects().into_iter().filter(|(p, _, _)| page.iter().any(|e| e.project == *p)).map(|(p, h, d)| (p, (h, d))).collect();
        let items: Vec<Item> = page
            .iter()
            .zip(&cards)
            .filter_map(|(e, c)| {
                let (owner, description) = listed.get(&e.project)?.clone();
                Some(Item { project: &e.project, owner, description, runs: e.runs, last_unix: e.last_unix, run: &e.newest, metrics: &c.metrics, series: c.series.as_ref() })
            })
            .collect();
        let next = (offset + limit < dir.len()).then_some(offset + limit);
        let v = serde_json::json!({ "generated_unix": modgrad_obs::now_unix(), "total": dir.len(), "offset": offset, "limit": limit, "next_offset": next, "projects": items });
        serde_json::to_vec(&v).map_err(|e| ApiError::Bad(e.to_string()))
    })
    .await
    .map_err(|e| ApiError::Read(crate::error::ReadError::Join(e.to_string())))??;
    let mut r = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static(ALLOW_ORIGIN));
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("Origin"));
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loss_keys_rank() {
        assert_eq!(loss_rank("loss"), Some(0));
        assert_eq!(loss_rank("train/loss"), Some(0));
        assert_eq!(loss_rank("lm_loss"), Some(1));
        assert_eq!(loss_rank("val/loss"), Some(2));
        assert_eq!(loss_rank("accuracy"), None);
        assert!(!shown_key("_runtime") && !shown_key("system/gpu.0.temp") && shown_key("loss"));
    }

    #[test]
    fn windows_keep_whole_lines() {
        assert_eq!(whole_lines(b"a\nb\nc", 0), b"a\nb\n");
        assert_eq!(whole_lines(b"xa\nb\nc", 5), b"b\n");
        assert_eq!(whole_lines(b"no newline", 5), b"");
    }

    #[test]
    fn downsample_keeps_ends() {
        let pts: Vec<(u64, f64)> = (0..1000).map(|i| (i, i as f64)).collect();
        let d = downsample(&pts, 64);
        assert!(d.len() <= 64);
        assert_eq!((d[0].0, d[d.len() - 1].0), (0, 999));
        assert_eq!(downsample(&pts[..10], 64).len(), 10);
    }

    fn write_run(lines: usize, wide: bool) -> (std::path::PathBuf, u64) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("obs-explore-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        std::fs::create_dir_all(&d).unwrap();
        let mut s = String::new();
        for i in 0..lines {
            let pad = if wide { format!(",\"pad\":\"{}\"", "x".repeat(200)) } else { String::new() };
            s.push_str(&format!("{{\"step\":{i},\"t\":{i}.0,\"acc\":{},\"train/loss\":{},\"_runtime\":1{pad}}}\n", i as f64 / lines as f64, 10.0 / (1.0 + i as f64)));
        }
        let p = d.join("metrics.jsonl");
        std::fs::write(&p, &s).unwrap();
        (p, s.len() as u64)
    }

    #[test]
    fn card_of_a_small_and_a_large_run() {
        for (lines, wide) in [(50, false), (40_000, true)] {
            let (p, len) = write_run(lines, wide);
            assert_eq!(len > WHOLE, wide, "both read paths are exercised");
            let c = card_of(&p, len).unwrap();
            let s = c.series.expect("a series");
            assert_eq!(s.key, "train/loss");
            assert!(s.step.len() <= SERIES_POINTS && s.step.len() >= SERIES_POINTS.min(lines) - 2, "{}", s.step.len());
            assert_eq!(*s.step.last().unwrap(), lines as u64 - 1, "the newest row is in");
            assert!(s.value.windows(2).all(|w| w[0] >= w[1]), "a falling loss stays falling");
            assert_eq!(c.metrics[0], "train/loss");
            assert!(c.metrics.contains(&"acc".to_string()) && !c.metrics.iter().any(|k| k.starts_with('_')));
            // only the committed part is read: a torn tail past it is not
            std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"{\"step\":999999,\"train/loss\":-5").unwrap();
            let c = card_of(&p, len).unwrap();
            assert_eq!(*c.series.unwrap().step.last().unwrap(), lines as u64 - 1);
        }
    }
    use std::io::Write;
}
