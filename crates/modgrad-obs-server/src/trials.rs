//! Trials: `GET /api/v1/trials` and `GET /api/v1/trials/<project>/<slug>` (design: modgrad
//! `docs/design/trials.md`, slice B). A read-only index over ordinary runs; nothing is stored,
//! no write route exists, and the server never runs anything a record names.
//!
//! A *task*, an *attempt* and a *check* are each a run with one JSON file under its `files/`
//! (`task.json`, `attempt.json`, `check.json`, at most [`MAX_RECORD`] bytes) and run meta
//! `{"trial": {"kind": ..}}` (which lands in `config.json`'s `meta.extra.trial`).
//!
//! Which records count (anything else is skipped, silently to the caller, counted by reason in
//! one debug log line that carries no user text):
//! * the project is one Explore lists ([`crate::auth::Auth::explore_projects`]: owned, public, the
//!   owner signed in on the web, not an SSH key's project). Unowned and anonymous projects never
//!   count, whatever their visibility;
//! * the run is named for its kind: `<project>/task.<slug>`, `<project>/attempt.<slug>.<n>`,
//!   `<project>/check.<slug>.<n>`;
//! * the file parses strictly (unknown fields refused) and validates;
//! * a task's `slug` is its run's; an attempt's/check's `task` is the `task` of its run meta and an
//!   indexed task, with the slug of its run name; a check's `attempt` is the `attempt` of its run
//!   meta and an indexed attempt of the same task; score counts match the task's protocol.
//!
//! Schema 1 and 2 records are read. Schema 2 (design G1) adds `package.weights` on a task and
//! `weights` (instead of `patch_sha256`) on an attempt; a schema-1 record with `weights` is skipped,
//! as is a weight attempt whose task lists no such format or whose `parent_content_hash` differs from
//! its parent's content hash. A weight attempt's check counts as `invalid` unless `content_ok` is true.
//! Each attempt in the detail carries `tied_with_frontier_step` (design G3).
//!
//! The server does not decide verdicts: a check's stated verdict is reported, with the paired
//! gain and standard error computed from its scores so a page can show them. The status of an
//! attempt and the frontier follow "The rule" of the design from the stated verdicts of checks by
//! listed verifiers (the author's handle is in the task's `verifiers`).
//!
//! Cost: only runs whose names have the three prefixes are looked at (ranges of the snapshot's
//! sorted names, no file I/O for the rest); at most [`MAX_CANDIDATES`] runs per kind are opened;
//! each file is read through a [`MAX_RECORD`] cap; a record's `config.json` is read before its
//! file, so an attempt or check that names no indexed task costs one small read; the kept text is
//! bounded by [`MAX_INDEX_BYTES`]. One builder at a time, at most once per [`TTL`]; the cache is
//! cleared when an owner changes a handle or a visibility, as Explore's is.

use crate::http::{ApiError, AppState};
use axum::extract::{Path, State as AxState};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::ops::Bound;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Largest record file (bytes); a bigger one is skipped.
pub const MAX_RECORD: u64 = 64 << 10;
/// Largest `config.json` read to find a record's meta (bytes); a bigger one is skipped.
pub const MAX_CONFIG: u64 = 64 << 10;
/// Tasks kept.
pub const MAX_TASKS: usize = 200;
/// Attempts kept per task.
pub const MAX_ATTEMPTS: usize = 2000;
/// Checks kept per attempt (those by listed verifiers first).
pub const MAX_CHECKS: usize = 20;
/// Runs of one kind opened per rebuild, and per project.
pub const MAX_CANDIDATES: usize = 20_000;
pub const MAX_PER_PROJECT: usize = 2000;
/// Record text kept in the index (bytes).
pub const MAX_INDEX_BYTES: usize = 32 << 20;
/// How long the index is reused (as Explore's directory).
pub const TTL: Duration = Duration::from_secs(60);
const TITLE_MAX: usize = 120;
const TEXT_MAX: usize = 4000;
const SEEDS_MAX: usize = 1000;
const LIST_MAX: usize = 256;

// ------------------------------------------------------------------ records

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    pub name: String,
    pub unit: String,
    pub higher_better: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sealed {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub repo: String,
    pub commit: String,
    pub path: String,
    pub surface: Vec<String>,
    pub sealed: Vec<Sealed>,
    /// schema 2: the task accepts weight attempts
    #[serde(default)]
    pub weights: Option<WeightsSpec>,
}

/// Weight formats a task may list (design G1).
const FORMATS: [&str; 3] = ["lora", "sparse-diff", "dense-diff"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightsSpec {
    pub base_content_hash: String,
    pub formats: Vec<String>,
    pub frozen: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub name: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// schema 2: a weight change in place of a patch.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightsChange {
    pub format: String,
    pub parent_content_hash: String,
    pub content_hash: String,
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub wall_seconds: u64,
    pub max_params: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protocol {
    pub dev_seeds: Vec<u64>,
    pub hidden_seeds: u64,
    pub min_effect: f64,
    pub se_multiple: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    pub dev_scores: Vec<f64>,
    pub rows_digest: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub trial_schema: u64,
    pub kind: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub metric: Metric,
    pub package: Package,
    pub budget: Budget,
    pub protocol: Protocol,
    pub baseline: Baseline,
    pub verifiers: Vec<String>,
    pub created_unix: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub repo: String,
    pub commit: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dev {
    pub scores: Vec<f64>,
    pub parent_scores: Vec<f64>,
    pub rows_digest: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub trial_schema: u64,
    pub kind: String,
    pub task: String,
    pub parent: String,
    pub title: String,
    pub rationale: String,
    pub predicted_gain: f64,
    pub source: Source,
    /// schema 1: always; schema 2: exactly one of `patch_sha256` and `weights`
    #[serde(default)]
    pub patch_sha256: Option<String>,
    #[serde(default)]
    pub weights: Option<WeightsChange>,
    pub dev: Dev,
    pub created_unix: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hidden {
    pub scores: Vec<f64>,
    pub parent_scores: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Holds,
    Fails,
    Invalid,
    NotReproduced,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub trial_schema: u64,
    pub kind: String,
    pub task: String,
    pub attempt: String,
    pub surface_ok: bool,
    pub sealed_ok: bool,
    pub budget_ok: bool,
    pub dev_digest_match: bool,
    /// schema 2: the child rebuilt from the parent and the artifact has the attempt's content hash.
    /// A weight attempt's check without `true` here is invalid.
    #[serde(default)]
    pub content_ok: Option<bool>,
    pub hidden: Hidden,
    pub verdict: Verdict,
    pub notes: String,
    pub created_unix: f64,
}

type Res = Result<(), &'static str>;

fn ensure(ok: bool, why: &'static str) -> Res {
    if ok { Ok(()) } else { Err(why) }
}

fn valid_slug(s: &str) -> bool {
    (1..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|h| hex(h, 64))
}

/// Text of at most `cap` characters without control characters (`multiline`: newlines and tabs allowed).
fn text(s: &str, cap: usize, multiline: bool) -> Res {
    ensure(s.chars().count() <= cap && !s.chars().any(|c| c.is_control() && !(multiline && (c == '\n' || c == '\t'))), "text")
}

fn url(s: &str) -> Res {
    ensure(s.starts_with("https://") && s.len() > "https://".len() && !s.chars().any(|c| c.is_whitespace() || c.is_control()), "url")?;
    text(s, TEXT_MAX, false)
}

fn handle_ok(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn scores_ok(v: &[f64]) -> Res {
    ensure(v.len() >= 2 && v.len() <= SEEDS_MAX && v.iter().all(|x| x.is_finite()), "scores")
}

fn when_ok(t: f64) -> Res {
    ensure(t.is_finite() && t >= 0.0, "time")
}

/// The slug of `<project>/<run name>` by kind: `task.<slug>`, `attempt.<slug>.<n>`, `check.<slug>.<n>`.
fn slug_of_name<'a>(kind: &str, second: &'a str) -> Option<&'a str> {
    if kind == "task" {
        return second.strip_prefix("task.").filter(|s| valid_slug(s));
    }
    let r = second.strip_prefix(kind)?.strip_prefix('.')?;
    let (slug, n) = r.rsplit_once('.')?;
    (valid_slug(slug) && (1..=9).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())).then_some(slug)
}

fn project_ok(p: &str) -> bool {
    (1..=64).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `<project>/<second>` with `second` named for `kind`: its slug.
fn slug_of_run<'a>(kind: &str, run: &'a str) -> Option<&'a str> {
    let (p, second) = run.split_once('/')?;
    if !project_ok(p) || second.contains('/') {
        return None;
    }
    slug_of_name(kind, second)
}

/// A task id `<project>/<slug>`: its slug.
fn slug_of_task_id(id: &str) -> Option<&str> {
    let (p, s) = id.split_once('/')?;
    (project_ok(p) && valid_slug(s)).then_some(s)
}

impl Task {
    pub fn validate(&self) -> Res {
        ensure((self.trial_schema == 1 || self.trial_schema == 2) && self.kind == "task", "schema")?;
        ensure(valid_slug(&self.slug), "slug")?;
        text(&self.title, TITLE_MAX, false)?;
        text(&self.summary, TEXT_MAX, true)?;
        text(&self.metric.name, TEXT_MAX, false)?;
        text(&self.metric.unit, TEXT_MAX, false)?;
        url(&self.package.repo)?;
        ensure(hex(&self.package.commit, 40), "commit")?;
        text(&self.package.path, TEXT_MAX, false)?;
        ensure(self.package.surface.len() <= LIST_MAX && self.package.sealed.len() <= LIST_MAX, "list")?;
        if let Some(w) = &self.package.weights {
            ensure(self.trial_schema == 2, "weights need schema 2")?;
            ensure(hex(&w.base_content_hash, 64), "base_content_hash")?;
            let mut seen = HashSet::new();
            ensure(!w.formats.is_empty() && w.formats.iter().all(|f| FORMATS.contains(&f.as_str()) && seen.insert(f.as_str())), "formats")?;
            ensure(w.frozen.len() <= LIST_MAX, "list")?;
            for f in &w.frozen {
                ensure(!f.is_empty(), "frozen")?;
                text(f, TEXT_MAX, false)?;
            }
        }
        for s in &self.package.surface {
            text(s, TEXT_MAX, false)?;
        }
        for s in &self.package.sealed {
            text(&s.path, TEXT_MAX, false)?;
            ensure(hex(&s.sha256, 64), "sha256")?;
        }
        let p = &self.protocol;
        let mut seen = HashSet::new();
        ensure(p.dev_seeds.len() >= 2 && p.dev_seeds.len() <= SEEDS_MAX && p.dev_seeds.iter().all(|s| seen.insert(*s)), "dev_seeds")?;
        ensure((2..=SEEDS_MAX as u64).contains(&p.hidden_seeds), "hidden_seeds")?;
        ensure(p.min_effect.is_finite() && p.min_effect >= 0.0 && p.se_multiple.is_finite() && p.se_multiple >= 0.0, "protocol")?;
        scores_ok(&self.baseline.dev_scores)?;
        ensure(self.baseline.dev_scores.len() == p.dev_seeds.len(), "baseline length")?;
        ensure(digest(&self.baseline.rows_digest), "digest")?;
        ensure(self.verifiers.len() <= LIST_MAX && self.verifiers.iter().all(|h| handle_ok(h)), "verifiers")?;
        when_ok(self.created_unix)
    }
}

impl Attempt {
    pub fn validate(&self) -> Res {
        ensure((self.trial_schema == 1 || self.trial_schema == 2) && self.kind == "attempt", "schema")?;
        match (&self.patch_sha256, &self.weights) {
            (Some(h), None) => ensure(hex(h, 64), "hex")?,
            (None, Some(w)) => {
                ensure(self.trial_schema == 2, "weights need schema 2")?;
                ensure(FORMATS.contains(&w.format.as_str()) && hex(&w.parent_content_hash, 64) && hex(&w.content_hash, 64), "weights")?;
                ensure((1..=LIST_MAX).contains(&w.artifacts.len()), "artifacts")?;
                for a in &w.artifacts {
                    ensure(!a.name.is_empty(), "artifact name")?;
                    text(&a.name, TEXT_MAX, false)?;
                    ensure(hex(&a.sha256, 64), "sha256")?;
                }
            }
            _ => return Err("patch or weights"),
        }
        ensure(slug_of_task_id(&self.task).is_some(), "task id")?;
        ensure(self.parent == "baseline" || slug_of_run("attempt", &self.parent).is_some(), "parent")?;
        text(&self.title, TITLE_MAX, false)?;
        text(&self.rationale, TEXT_MAX, true)?;
        ensure(self.predicted_gain.is_finite(), "predicted_gain")?;
        url(&self.source.repo)?;
        ensure(hex(&self.source.commit, 40), "hex")?;
        scores_ok(&self.dev.scores)?;
        ensure(self.dev.scores.len() == self.dev.parent_scores.len() && self.dev.parent_scores.iter().all(|x| x.is_finite()), "dev lengths")?;
        ensure(digest(&self.dev.rows_digest), "digest")?;
        when_ok(self.created_unix)
    }
}

impl Check {
    pub fn validate(&self) -> Res {
        ensure((self.trial_schema == 1 || self.trial_schema == 2) && self.kind == "check", "schema")?;
        ensure(slug_of_task_id(&self.task).is_some() && slug_of_run("attempt", &self.attempt).is_some(), "ids")?;
        scores_ok(&self.hidden.scores)?;
        ensure(self.hidden.scores.len() == self.hidden.parent_scores.len() && self.hidden.parent_scores.iter().all(|x| x.is_finite()), "hidden lengths")?;
        text(&self.notes, TEXT_MAX, true)?;
        when_ok(self.created_unix)
    }
}

// ------------------------------------------------------------------ the rule

/// The paired comparison of two score lists by seed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paired {
    pub gain: f64,
    pub se: f64,
    pub n: usize,
}

/// d_i = score_i - parent_i (sign flipped when lower is better); gain = mean(d); s.e. = sd(d)/sqrt(n)
/// with the sample standard deviation (n - 1). None for fewer than two pairs, unequal lengths or
/// a score that is not finite.
pub fn paired(scores: &[f64], parent_scores: &[f64], higher_better: bool) -> Option<Paired> {
    let n = scores.len();
    if n < 2 || parent_scores.len() != n || scores.iter().chain(parent_scores).any(|x| !x.is_finite()) {
        return None;
    }
    let sign = if higher_better { 1.0 } else { -1.0 };
    let d: Vec<f64> = scores.iter().zip(parent_scores).map(|(s, p)| sign * (s - p)).collect();
    let gain = d.iter().sum::<f64>() / n as f64;
    let var = d.iter().map(|x| (x - gain) * (x - gain)).sum::<f64>() / (n - 1) as f64;
    Some(Paired { gain, se: var.sqrt() / (n as f64).sqrt(), n })
}

/// What a verifier's rule says for a check (the server reports a check's stated verdict instead;
/// this pins the rule's numbers to the design's test vectors).
#[cfg(test)]
fn verdict(surface_ok: bool, sealed_ok: bool, budget_ok: bool, dev_digest_match: bool, p: &Paired, proto: &Protocol) -> Verdict {
    if !(surface_ok && sealed_ok && budget_ok) {
        Verdict::Invalid
    } else if !dev_digest_match {
        Verdict::NotReproduced
    } else if p.gain >= proto.min_effect && p.gain > proto.se_multiple * p.se {
        Verdict::Holds
    } else {
        Verdict::Fails
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Accepted,
    Rejected,
    Disputed,
    Open,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Accepted => "accepted",
            Status::Rejected => "rejected",
            Status::Disputed => "disputed",
            Status::Open => "open",
        }
    }
}

/// The status of an attempt from its checks as (verdict, by a listed verifier). Only listed
/// verifiers count; any `holds` together with any other verdict among them is `disputed`.
pub fn status(checks: &[(Verdict, bool)]) -> Status {
    let holds = checks.iter().any(|(v, l)| *l && *v == Verdict::Holds);
    let against = checks.iter().any(|(v, l)| *l && *v != Verdict::Holds);
    match (holds, against) {
        (true, true) => Status::Disputed,
        (true, false) => Status::Accepted,
        (false, true) => Status::Rejected,
        (false, false) => Status::Open,
    }
}

/// An accepted attempt for the frontier: its run id, its parent and the time and run id of its
/// earliest accepting check.
pub struct Accepted<'a> {
    pub run: &'a str,
    pub parent: &'a str,
    pub at: (f64, &'a str),
}

/// From the baseline, repeatedly the accepted attempt whose parent is the current head (the one
/// with the earliest accepting check if several); the run ids of the chain, baseline excluded.
pub fn frontier(accepted: &[Accepted]) -> Vec<String> {
    let (mut head, mut out, mut seen) = ("baseline", Vec::new(), HashSet::new());
    while let Some(next) = accepted.iter().filter(|a| a.parent == head && !seen.contains(a.run)).min_by(|a, b| a.at.0.total_cmp(&b.at.0).then(a.at.1.cmp(b.at.1)).then(a.run.cmp(b.run))) {
        seen.insert(next.run);
        out.push(next.run.to_string());
        head = next.run;
    }
    out
}

/// The tie band (design G3): a verified gain `(g, s)` is tied with the best `(best, s_best)` on the
/// same parent when `best - g <= 1.96 * sqrt(s^2 + s_best^2)`.
pub fn tied(g: f64, s: f64, best: f64, s_best: f64) -> bool {
    best - g <= 1.96 * (s * s + s_best * s_best).sqrt()
}

/// Nine decimals: float noise (1.8799999999999983) is not a measurement.
fn round9(x: f64) -> f64 {
    let r = (x * 1e9).round() / 1e9;
    if r == 0.0 { 0.0 } else { r }
}

fn gain_se(p: &Paired) -> Value {
    json!({ "gain": round9(p.gain), "se": round9(p.se) })
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

// ------------------------------------------------------------------ the index

/// The built index: what the two routes answer, as bytes.
#[derive(Default)]
pub struct Index {
    list: Vec<u8>,
    detail: HashMap<String, Arc<Vec<u8>>>,
}

/// The cache behind the routes; cheap to clone (shared).
#[derive(Clone, Default)]
pub struct Trials(Arc<Inner>);

#[derive(Default)]
struct Inner {
    index: Mutex<Option<(Instant, Arc<Index>)>>,
    build: Mutex<()>,
}

impl Trials {
    /// Forget the index (an owner changed a handle or a project's visibility, or deleted an account).
    pub fn clear(&self) {
        *self.0.index.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[derive(Default)]
struct Skips(BTreeMap<&'static str, usize>);

impl Skips {
    fn add(&mut self, why: &'static str) {
        *self.0.entry(why).or_default() += 1;
    }
}

struct Cand {
    project: String,
    run: String,
    dir: std::path::PathBuf,
}

/// Bytes of `path` if it is a regular file of at most `cap` bytes.
fn read_capped(path: &std::path::Path, cap: u64) -> Result<Vec<u8>, &'static str> {
    // a symlink is not a file here
    let m = std::fs::symlink_metadata(path).map_err(|_| "missing")?;
    if !m.is_file() {
        return Err("missing");
    }
    if m.len() > cap {
        return Err("oversize");
    }
    let mut buf = Vec::new();
    std::fs::File::open(path).map_err(|_| "missing")?.take(cap + 1).read_to_end(&mut buf).map_err(|_| "missing")?;
    if buf.len() as u64 > cap { Err("oversize") } else { Ok(buf) }
}

struct Meta {
    start: f64,
    trial: serde_json::Map<String, Value>,
}

/// `meta.start_unix` (set by the server when the run was created) and `meta.extra.trial` of a run.
fn read_meta(dir: &std::path::Path) -> Result<Meta, &'static str> {
    let cfg: Value = serde_json::from_slice(&read_capped(&dir.join("config.json"), MAX_CONFIG)?).map_err(|_| "config")?;
    let trial = cfg.pointer("/meta/extra/trial").and_then(Value::as_object).cloned().ok_or("no trial meta")?;
    Ok(Meta { start: cfg.pointer("/meta/start_unix").and_then(Value::as_f64).filter(|t| t.is_finite()).unwrap_or(0.0), trial })
}

struct Rec<T> {
    run: String,
    project: String,
    start: f64,
    raw: Value,
    rec: T,
}

struct Builder<'a> {
    st: &'a AppState,
    skips: Skips,
    bytes: usize,
    truncated: bool,
    /// project -> owner's handle, for the public projects
    public: HashMap<String, Option<String>>,
}

impl Builder<'_> {
    fn candidates(&mut self, kind: &str) -> Vec<Cand> {
        let snap = self.st.read.snapshot();
        let mut out = Vec::new();
        let mut projects: Vec<&String> = self.public.keys().collect();
        projects.sort();
        'all: for p in projects {
            let mut n = 0;
            let prefix = format!("{p}/{kind}.");
            for (run, c) in snap.runs.range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded)).take_while(|(k, _)| k.starts_with(&prefix)) {
                if n >= MAX_PER_PROJECT || out.len() >= MAX_CANDIDATES {
                    self.truncated = true;
                    if out.len() >= MAX_CANDIDATES {
                        break 'all;
                    }
                    break;
                }
                if slug_of_run(kind, run).is_none() {
                    self.skips.add("name");
                    continue;
                }
                n += 1;
                out.push(Cand { project: p.clone(), run: run.clone(), dir: c.dir.clone() });
            }
        }
        out
    }

    /// The record of `c` if its meta says `kind` and `want` accepts the meta, its file parses and validates.
    fn load<T: for<'de> Deserialize<'de>>(&mut self, kind: &str, file: &str, c: &Cand, want: impl FnOnce(&serde_json::Map<String, Value>) -> bool, valid: impl FnOnce(&T) -> Res) -> Option<Rec<T>> {
        let meta = match read_meta(&c.dir) {
            Ok(m) => m,
            Err(w) => return self.skip(w),
        };
        if meta.trial.get("kind").and_then(Value::as_str) != Some(kind) {
            return self.skip("kind");
        }
        if !want(&meta.trial) {
            return self.skip("meta mismatch");
        }
        let bytes = match read_capped(&c.dir.join("files").join(file), MAX_RECORD) {
            Ok(b) => b,
            Err(w) => return self.skip(w),
        };
        if self.bytes + bytes.len() > MAX_INDEX_BYTES {
            self.truncated = true;
            return self.skip("index full");
        }
        let (Ok(rec), Ok(raw)) = (serde_json::from_slice::<T>(&bytes), serde_json::from_slice::<Value>(&bytes)) else { return self.skip("parse") };
        if let Err(w) = valid(&rec) {
            return self.skip(w);
        }
        self.bytes += bytes.len();
        Some(Rec { run: c.run.clone(), project: c.project.clone(), start: meta.start, raw, rec })
    }

    fn skip<R>(&mut self, why: &'static str) -> Option<R> {
        self.skips.add(why);
        None
    }

    fn author(&self, project: &str) -> Option<String> {
        self.public.get(project).cloned().flatten()
    }
}

/// Order records by when the server saw them (`meta.start_unix`), then run id: what an author
/// writes in `created_unix` does not move a record.
fn by_seen<T>(v: &mut [Rec<T>]) {
    v.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.run.cmp(&b.run)));
}

struct CheckE {
    rec: Rec<Check>,
    author: Option<String>,
    listed: bool,
    hidden: Paired,
    /// the check is of a weight attempt
    weight: bool,
}

impl CheckE {
    /// The stated verdict, except that a weight attempt's check without `content_ok: true` is invalid.
    fn verdict(&self) -> Verdict {
        if self.weight && self.rec.rec.content_ok != Some(true) { Verdict::Invalid } else { self.rec.rec.verdict }
    }
}

struct AttemptE {
    rec: Rec<Attempt>,
    author: Option<String>,
    dev: Paired,
    checks: Vec<CheckE>,
}

impl AttemptE {
    fn status(&self) -> Status {
        status(&self.checks.iter().map(|c| (c.verdict(), c.listed)).collect::<Vec<_>>())
    }
    /// The earliest check by a listed verifier that says `holds`.
    fn deciding(&self) -> Option<&CheckE> {
        self.checks.iter().filter(|c| c.listed && c.verdict() == Verdict::Holds).min_by(|a, b| a.rec.start.total_cmp(&b.rec.start).then_with(|| a.rec.run.cmp(&b.rec.run)))
    }
}

fn build(st: &AppState) -> Index {
    let mut b = Builder { st, skips: Skips::default(), bytes: 0, truncated: false, public: st.auth.explore_projects().into_iter().map(|(p, h, _)| (p, h)).collect() };

    // tasks
    let mut tasks: Vec<Rec<Task>> = Vec::new();
    for c in b.candidates("task") {
        let slug = slug_of_run("task", &c.run).unwrap_or_default().to_string();
        let r = b.load::<Task>("task", "task.json", &c, |_| true, |t| {
            t.validate()?;
            ensure(t.slug == slug, "slug mismatch")
        });
        tasks.extend(r);
    }
    by_seen(&mut tasks);
    if tasks.len() > MAX_TASKS {
        tasks.truncate(MAX_TASKS);
        b.truncated = true;
    }
    let task_id = |t: &Rec<Task>| format!("{}/{}", t.project, t.rec.slug);
    let by_id: HashMap<String, usize> = tasks.iter().enumerate().map(|(i, t)| (task_id(t), i)).collect();

    // attempts, per task
    let mut attempts: Vec<Vec<Rec<Attempt>>> = tasks.iter().map(|_| Vec::new()).collect();
    for c in b.candidates("attempt") {
        let slug = slug_of_run("attempt", &c.run).unwrap_or_default();
        let found = |m: &serde_json::Map<String, Value>| m.get("task").and_then(Value::as_str).and_then(|t| by_id.get(t).copied().filter(|_| slug_of_task_id(t) == Some(slug)));
        let Some(ti) = ({
            // the meta is read again by `load`; this is the cheap early look
            match read_meta(&c.dir) {
                Ok(m) => found(&m.trial),
                Err(w) => {
                    b.skips.add(w);
                    continue;
                }
            }
        }) else {
            b.skips.add("unknown task");
            continue;
        };
        let (tid, ndev, spec) = (task_id(&tasks[ti]), tasks[ti].rec.protocol.dev_seeds.len(), tasks[ti].rec.package.weights.clone());
        let r = b.load::<Attempt>("attempt", "attempt.json", &c, |m| m.get("task").and_then(Value::as_str) == Some(tid.as_str()), |a| {
            a.validate()?;
            ensure(a.task == tid, "task mismatch")?;
            ensure(a.dev.scores.len() == ndev, "dev count")?;
            match (&a.weights, &spec) {
                (Some(w), Some(sp)) => ensure(sp.formats.contains(&w.format), "weights format"),
                (Some(_), None) => Err("task takes no weights"),
                _ => Ok(()),
            }
        });
        attempts[ti].extend(r);
    }

    // checks, per attempt
    let mut built: Vec<Vec<AttemptE>> = Vec::new();
    for (ti, mut list) in attempts.into_iter().enumerate() {
        by_seen(&mut list);
        if list.len() > MAX_ATTEMPTS {
            list.truncate(MAX_ATTEMPTS);
            b.truncated = true;
        }
        // weight lineage: `parent_content_hash` is the base for `baseline`, else the parent attempt's
        // `content_hash` (an unindexed parent cannot be compared and is left to the frontier, which never reaches it)
        let content: HashMap<String, Option<String>> = list.iter().map(|a| (a.run.clone(), a.rec.weights.as_ref().map(|w| w.content_hash.clone()))).collect();
        let base = tasks[ti].rec.package.weights.as_ref().map(|w| w.base_content_hash.clone());
        list.retain(|a| {
            let Some(w) = &a.rec.weights else { return true };
            let ok = if a.rec.parent == "baseline" {
                base.as_ref() == Some(&w.parent_content_hash)
            } else {
                content.get(&a.rec.parent).is_none_or(|c| c.as_ref() == Some(&w.parent_content_hash))
            };
            if !ok {
                b.skips.add("weights lineage");
            }
            ok
        });
        let hb = tasks[ti].rec.metric.higher_better;
        built.push(
            list.into_iter()
                .filter_map(|a| {
                    let dev = paired(&a.rec.dev.scores, &a.rec.dev.parent_scores, hb);
                    let Some(dev) = dev else {
                        b.skips.add("scores");
                        return None;
                    };
                    let author = b.author(&a.project);
                    Some(AttemptE { rec: a, author, dev, checks: Vec::new() })
                })
                .collect(),
        );
    }
    let mut at: HashMap<String, (usize, usize)> = HashMap::new();
    for (ti, l) in built.iter().enumerate() {
        for (ai, a) in l.iter().enumerate() {
            at.insert(a.rec.run.clone(), (ti, ai));
        }
    }
    for c in b.candidates("check") {
        let slug = slug_of_run("check", &c.run).unwrap_or_default();
        let target = |m: &serde_json::Map<String, Value>| {
            let (t, a) = (m.get("task")?.as_str()?, m.get("attempt")?.as_str()?);
            let (ti, ai) = *at.get(a)?;
            (task_id(&tasks[ti]) == t && tasks[ti].rec.slug == slug).then_some((ti, ai))
        };
        let Some((ti, ai)) = (match read_meta(&c.dir) {
            Ok(m) => target(&m.trial),
            Err(w) => {
                b.skips.add(w);
                continue;
            }
        }) else {
            b.skips.add("unknown attempt");
            continue;
        };
        let (tid, aid, nhidden) = (task_id(&tasks[ti]), built[ti][ai].rec.run.clone(), tasks[ti].rec.protocol.hidden_seeds as usize);
        let r = b.load::<Check>("check", "check.json", &c, |m| m.get("task").and_then(Value::as_str) == Some(tid.as_str()) && m.get("attempt").and_then(Value::as_str) == Some(aid.as_str()), |k| {
            k.validate()?;
            ensure(k.task == tid && k.attempt == aid, "id mismatch")?;
            ensure(k.hidden.scores.len() == nhidden, "hidden count")
        });
        let Some(rec) = r else { continue };
        let Some(hidden) = paired(&rec.rec.hidden.scores, &rec.rec.hidden.parent_scores, tasks[ti].rec.metric.higher_better) else {
            b.skips.add("scores");
            continue;
        };
        let author = b.author(&rec.project);
        let listed = author.as_ref().is_some_and(|h| tasks[ti].rec.verifiers.contains(h));
        let weight = built[ti][ai].rec.rec.weights.is_some();
        built[ti][ai].checks.push(CheckE { rec, author, listed, hidden, weight });
    }
    for l in &mut built {
        for a in l.iter_mut() {
            // listed verifiers' checks first, then in the order seen
            a.checks.sort_by(|x, y| y.listed.cmp(&x.listed).then(x.rec.start.total_cmp(&y.rec.start)).then_with(|| x.rec.run.cmp(&y.rec.run)));
            if a.checks.len() > MAX_CHECKS {
                a.checks.truncate(MAX_CHECKS);
                b.truncated = true;
            }
            a.checks.sort_by(|x, y| x.rec.start.total_cmp(&y.rec.start).then_with(|| x.rec.run.cmp(&y.rec.run)));
        }
    }
    tracing::debug!(tasks = tasks.len(), attempts = built.iter().map(Vec::len).sum::<usize>(), truncated = b.truncated, skipped = ?b.skips.0, "trials index built");

    // the answers
    let truncated = b.truncated;
    let mut items: Vec<(f64, String, Value)> = Vec::new();
    let mut detail = HashMap::new();
    for (ti, task) in tasks.iter().enumerate() {
        let id = task_id(task);
        let atts = &built[ti];
        let accepted: Vec<Accepted> = atts.iter().filter(|a| a.status() == Status::Accepted).filter_map(|a| a.deciding().map(|d| Accepted { run: &a.rec.run, parent: &a.rec.rec.parent, at: (d.rec.start, &d.rec.run) })).collect();
        let chain = frontier(&accepted);
        let baseline_score = mean(&task.rec.baseline.dev_scores);
        let frontier_score = chain.last().and_then(|r| atts.iter().find(|a| a.rec.run == *r)).and_then(AttemptE::deciding).map_or(baseline_score, |d| mean(&d.rec.rec.hidden.scores));
        let last = atts.iter().flat_map(|a| std::iter::once(a.rec.start).chain(a.checks.iter().map(|c| c.rec.start))).fold(task.start, f64::max);
        let author = b.author(&task.project);
        items.push((
            last,
            id.clone(),
            json!({
                "id": id, "title": task.rec.title, "summary": task.rec.summary, "metric": task.raw["metric"], "author": author,
                "attempts": atts.len(), "accepted": atts.iter().filter(|a| a.status() == Status::Accepted).count(),
                "frontier_score": round9(frontier_score), "baseline_score": round9(baseline_score), "last_unix": last,
            }),
        ));
        // G3: the frontier step on each parent, and the attempts tied with it
        let step: HashMap<&str, &AttemptE> = chain.iter().filter_map(|r| atts.iter().find(|a| a.rec.run == *r)).map(|a| (a.rec.rec.parent.as_str(), a)).collect();
        let tie = |a: &AttemptE| -> Value {
            let (Some(d), Some(best)) = (a.deciding(), step.get(a.rec.rec.parent.as_str())) else { return Value::Null };
            let Some(bd) = best.deciding() else { return Value::Null };
            if best.rec.run == a.rec.run {
                return Value::Null;
            }
            Value::Bool(tied(d.hidden.gain, d.hidden.se, bd.hidden.gain, bd.hidden.se))
        };
        let attempts: Vec<Value> = atts
            .iter()
            .map(|a| {
                let checks: Vec<Value> = a.checks.iter().map(|c| json!({ "run": c.rec.run, "author": c.author, "listed": c.listed, "check": c.rec.raw, "hidden": gain_se(&c.hidden) })).collect();
                json!({ "run": a.rec.run, "author": a.author, "attempt": a.rec.raw, "dev": gain_se(&a.dev), "checks": checks, "status": a.status().as_str(), "tied_with_frontier_step": tie(a) })
            })
            .collect();
        let body = json!({ "task": task.raw, "author": author, "attempts": attempts, "frontier": chain, "truncated": truncated });
        detail.insert(id, Arc::new(serde_json::to_vec(&body).unwrap_or_default()));
    }
    items.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let list = serde_json::to_vec(&json!({ "tasks": items.into_iter().map(|i| i.2).collect::<Vec<_>>(), "truncated": truncated })).unwrap_or_default();
    Index { list, detail }
}

/// The index, from the cache or built (by one builder at a time).
fn cached(st: &AppState) -> Arc<Index> {
    let x = &st.trials.0;
    let fresh = |x: &Inner| x.index.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(at, _)| at.elapsed() < TTL).map(|(_, i)| i.clone());
    if let Some(i) = fresh(x) {
        return i;
    }
    let _b = x.build.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = fresh(x) {
        return i;
    }
    let i = Arc::new(build(st));
    *x.index.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), i.clone()));
    i
}

fn json_response(body: Vec<u8>) -> Response {
    let mut r = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static(crate::explore::ALLOW_ORIGIN));
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("Origin"));
    r
}

async fn index(st: AppState) -> Result<Arc<Index>, ApiError> {
    tokio::task::spawn_blocking(move || cached(&st)).await.map_err(|e| ApiError::Read(crate::error::ReadError::Join(e.to_string())))
}

/// `GET /api/v1/trials`: `{tasks: [{id, title, summary, metric, author, attempts, accepted,
/// frontier_score, baseline_score, last_unix}], truncated}`. Public data; no cookie or token is read.
async fn list(AxState(st): AxState<AppState>) -> Result<Response, ApiError> {
    Ok(json_response(index(st).await?.list.clone()))
}

/// `GET /api/v1/trials/<project>/<slug>`: the task with its attempts, their checks and the
/// frontier; 404 for an unknown task and for one of a project that is not public alike.
async fn detail(AxState(st): AxState<AppState>, Path((project, slug)): Path<(String, String)>) -> Result<Response, ApiError> {
    let idx = index(st).await?;
    let body = idx.detail.get(&format!("{project}/{slug}")).ok_or(ApiError::NotFound)?;
    Ok(json_response(body.as_ref().clone()))
}

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new().route("/api/v1/trials", axum::routing::get(list)).route("/api/v1/trials/:project/:slug", axum::routing::get(detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: [f64; 5] = [83.4, 83.8, 83.3, 84.5, 83.7];
    const PROTO: Protocol = Protocol { dev_seeds: Vec::new(), hidden_seeds: 5, min_effect: 1.0, se_multiple: 2.0 };

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// The design's appendix vectors. The gains and verdicts are the design's; its printed s.e. of
    /// rows 1 and 3 (0.0663325, 1.1129241) are not the sample s.e. of those rows: the correct
    /// values are asserted (0.0583095, 1.1927279). Row 4's s.e. is zero up to float noise.
    #[test]
    fn appendix_vectors() {
        let rows: [([f64; 5], f64, f64, Verdict); 4] = [
            ([85.2, 85.9, 85.1, 86.3, 85.6], 1.88, 0.05830951894845505, Verdict::Holds),
            ([84.0, 84.1, 83.2, 84.9, 83.5], 0.20, 0.15165750888103036, Verdict::Fails),
            ([86.0, 82.0, 87.5, 83.0, 86.0], 1.16, 1.1927279656317273, Verdict::Fails),
            ([84.5, 84.9, 84.4, 85.6, 84.8], 1.10, 0.0, Verdict::Holds),
        ];
        for (s, gain, se, v) in rows {
            let p = paired(&s, &P, true).unwrap();
            assert!(near(p.gain, gain) && near(p.se, se) && p.n == 5, "{s:?}: {p:?}");
            assert_eq!(verdict(true, true, true, true, &p, &PROTO), v, "{s:?}");
        }
        // lower is better: the signs flip
        let p = paired(&rows[0].0, &P, false).unwrap();
        assert!(near(p.gain, -1.88) && near(p.se, 0.05830951894845505));
        assert_eq!(verdict(true, true, true, true, &p, &PROTO), Verdict::Fails);
        // flags
        let p = paired(&rows[0].0, &P, true).unwrap();
        assert_eq!(verdict(false, true, true, true, &p, &PROTO), Verdict::Invalid);
        assert_eq!(verdict(true, true, false, false, &p, &PROTO), Verdict::Invalid);
        assert_eq!(verdict(true, true, true, false, &p, &PROTO), Verdict::NotReproduced);
        // refused input
        assert!(paired(&[1.0], &[1.0], true).is_none());
        assert!(paired(&[1.0, 2.0], &[1.0], true).is_none());
        assert!(paired(&[1.0, f64::NAN], &[1.0, 2.0], true).is_none());
    }

    #[test]
    fn tie_band() {
        // design vectors: 0.5 <= 1.96 * sqrt(0.13) = 0.70668 -> tied; 1.0 > 0.43827 -> not tied
        assert!(tied(1.0, 0.3, 1.5, 0.2));
        assert!(!tied(0.5, 0.1, 1.5, 0.2));
        assert!(tied(2.0, 0.0, 1.5, 0.0), "a larger gain is never separated from the best");
        assert!(tied(1.5, 0.0, 1.5, 0.0), "equal gains tie");
        assert!(!tied(1.0, 0.0, 1.5, 0.0), "no noise, no band");
    }

    fn attempt(f: impl FnOnce(&mut Value)) -> Res {
        let mut v = json!({
            "trial_schema": 2, "kind": "attempt", "task": "lab/ex", "parent": "baseline", "title": "t", "rationale": "r", "predicted_gain": 1.0,
            "source": { "repo": "https://example.org/f", "commit": "d".repeat(40) },
            "dev": { "scores": [1.0, 2.0], "parent_scores": [1.0, 2.0], "rows_digest": format!("sha256:{}", "f".repeat(64)) }, "created_unix": 0
        });
        f(&mut v);
        serde_json::from_value::<Attempt>(v).map_err(|_| "parse").and_then(|a| a.validate())
    }

    #[test]
    fn attempt_patch_or_weights() {
        let patch = |v: &mut Value| v["patch_sha256"] = json!("e".repeat(64));
        let weights = |v: &mut Value| {
            v["weights"] = json!({ "format": "lora", "parent_content_hash": "a".repeat(64), "content_hash": "b".repeat(64),
                                   "artifacts": [ { "name": "weights.safetensors", "sha256": "c".repeat(64), "size_bytes": 1024 } ] })
        };
        assert!(attempt(patch).is_ok(), "schema 2 patch");
        assert!(attempt(weights).is_ok(), "schema 2 weights");
        assert!(attempt(|v| { patch(v); v["trial_schema"] = json!(1) }).is_ok(), "schema 1 patch");
        assert!(attempt(|v| { weights(v); v["trial_schema"] = json!(1) }).is_err(), "schema 1 with weights");
        assert!(attempt(|v| { patch(v); weights(v) }).is_err(), "both");
        assert!(attempt(|_| {}).is_err(), "neither");
        assert!(attempt(|v| { weights(v); v["weights"]["format"] = json!("pickle") }).is_err());
        assert!(attempt(|v| { weights(v); v["weights"]["content_hash"] = json!("b") }).is_err());
        assert!(attempt(|v| { weights(v); v["weights"]["artifacts"] = json!([]) }).is_err());
        assert!(attempt(|v| { weights(v); v["weights"]["artifacts"][0]["extra"] = json!(1) }).is_err());
    }

    #[test]
    fn statuses() {
        use Verdict::*;
        assert_eq!(status(&[]), Status::Open);
        assert_eq!(status(&[(Holds, false)]), Status::Open, "a replication does not count");
        assert_eq!(status(&[(Holds, true)]), Status::Accepted);
        assert_eq!(status(&[(Holds, true), (Fails, false)]), Status::Accepted);
        for v in [Fails, Invalid, NotReproduced] {
            assert_eq!(status(&[(v, true)]), Status::Rejected);
            assert_eq!(status(&[(v, true), (Holds, true)]), Status::Disputed);
        }
        assert_eq!(status(&[(Fails, true), (Invalid, true)]), Status::Rejected);
    }

    #[test]
    fn frontier_chain() {
        let a = |run, parent, at| Accepted { run, parent, at: (at, "c") };
        // baseline -> x (late) / y (early, wins) ; y -> z ; x's parent is baseline, w builds on x (never reached)
        let list = [a("x", "baseline", 5.0), a("y", "baseline", 2.0), a("z", "y", 9.0), a("w", "x", 6.0)];
        assert_eq!(frontier(&list), ["y", "z"]);
        assert!(frontier(&[]).is_empty());
        // a cycle ends
        assert_eq!(frontier(&[a("p", "baseline", 1.0), a("q", "p", 1.0), a("p", "q", 1.0)]), ["p", "q"]);
    }

    #[test]
    fn run_names() {
        assert_eq!(slug_of_run("task", "lab/task.example"), Some("example"));
        assert_eq!(slug_of_run("attempt", "lab/attempt.my-task.12"), Some("my-task"));
        assert_eq!(slug_of_run("check", "lab/check.a.1"), Some("a"));
        for (k, r) in [("task", "lab/task.Example"), ("task", "lab/task."), ("task", "lab/task.a.b"), ("attempt", "lab/attempt.a"), ("attempt", "lab/attempt.a.x"), ("attempt", "lab/attempt.a.1/extra"), ("check", "lab/attempt.a.1"), ("task", "task.a"), ("attempt", "lab/attempt..1"), ("attempt", "lab/attempt.a.1234567890")] {
            assert_eq!(slug_of_run(k, r), None, "{r}");
        }
        assert_eq!(slug_of_task_id("lab/ex"), Some("ex"));
        assert_eq!(slug_of_task_id("lab/Ex"), None);
    }

    fn task() -> Value {
        json!({
            "trial_schema": 1, "kind": "task", "slug": "example", "title": "t", "summary": "s",
            "metric": { "name": "acc", "unit": "%", "higher_better": true },
            "package": { "repo": "https://example.org/r", "commit": "0123456789abcdef0123456789abcdef01234567", "path": "trials/example", "surface": ["a.rs"],
                         "sealed": [ { "path": "h.rs", "sha256": "a".repeat(64) } ] },
            "budget": { "wall_seconds": 120, "max_params": 2000000 },
            "protocol": { "dev_seeds": [1, 2, 3], "hidden_seeds": 3, "min_effect": 1.0, "se_multiple": 2.0 },
            "baseline": { "dev_scores": [83.1, 84.0, 83.5], "rows_digest": format!("sha256:{}", "b".repeat(64)) },
            "verifiers": ["ver-one"], "created_unix": 0
        })
    }

    fn check_task(f: impl FnOnce(&mut Value)) -> Res {
        let mut v = task();
        f(&mut v);
        serde_json::from_value::<Task>(v).map_err(|_| "parse").and_then(|t| t.validate())
    }

    #[test]
    fn task_validation() {
        assert_eq!(check_task(|_| {}), Ok(()));
        assert!(check_task(|v| v["trial_schema"] = json!(3)).is_err());
        assert!(check_task(|v| v["trial_schema"] = json!(2)).is_ok(), "schema 2 without weights");
        let w = |f: &dyn Fn(&mut Value)| check_task(|v| {
            v["trial_schema"] = json!(2);
            v["package"]["weights"] = json!({ "base_content_hash": "a".repeat(64), "formats": ["lora", "sparse-diff"], "frozen": ["embed."] });
            f(v);
        });
        assert!(w(&|_| {}).is_ok());
        assert!(w(&|v| v["trial_schema"] = json!(1)).is_err(), "schema 1 with weights");
        assert!(w(&|v| v["package"]["weights"]["formats"] = json!([])).is_err());
        assert!(w(&|v| v["package"]["weights"]["formats"] = json!(["pickle"])).is_err());
        assert!(w(&|v| v["package"]["weights"]["formats"] = json!(["lora", "lora"])).is_err());
        assert!(w(&|v| v["package"]["weights"]["base_content_hash"] = json!("a".repeat(63))).is_err());
        assert!(w(&|v| v["package"]["weights"]["extra"] = json!(1)).is_err());
        assert!(check_task(|v| v["kind"] = json!("attempt")).is_err());
        assert!(check_task(|v| v["slug"] = json!("Bad_Slug")).is_err());
        assert!(check_task(|v| v["slug"] = json!("a".repeat(41))).is_err());
        assert!(check_task(|v| v["title"] = json!("x".repeat(121))).is_err());
        assert!(check_task(|v| v["summary"] = json!("x".repeat(4001))).is_err());
        assert!(check_task(|v| v["summary"] = json!("line\nbreak\ttab")).is_ok());
        assert!(check_task(|v| v["title"] = json!("no\nnewline")).is_err());
        assert!(check_task(|v| v["package"]["commit"] = json!("0123")).is_err());
        assert!(check_task(|v| v["package"]["commit"] = json!("G".repeat(40))).is_err());
        assert!(check_task(|v| v["package"]["sealed"][0]["sha256"] = json!("a".repeat(63))).is_err());
        assert!(check_task(|v| v["package"]["repo"] = json!("javascript:alert(1)")).is_err());
        assert!(check_task(|v| v["baseline"]["rows_digest"] = json!("b".repeat(64))).is_err());
        assert!(check_task(|v| v["baseline"]["dev_scores"] = json!([1.0, 2.0])).is_err(), "length differs from the seeds");
        assert!(check_task(|v| {
            v["protocol"]["dev_seeds"] = json!([1, 1, 2]);
        })
        .is_err());
        assert!(check_task(|v| {
            v["protocol"]["dev_seeds"] = json!([1]);
            v["baseline"]["dev_scores"] = json!([1.0]);
        })
        .is_err());
        assert!(check_task(|v| v["protocol"]["hidden_seeds"] = json!(1)).is_err());
        assert!(check_task(|v| v["protocol"]["min_effect"] = json!(-1.0)).is_err());
        assert!(check_task(|v| v["protocol"]["se_multiple"] = json!(-0.5)).is_err());
        assert!(check_task(|v| v["verifiers"] = json!(["Not A Handle"])).is_err());
        assert!(check_task(|v| v["extra"] = json!(1)).is_err(), "unknown field");
        assert!(check_task(|v| v["metric"]["extra"] = json!(1)).is_err(), "unknown nested field");
        assert!(check_task(|v| v["created_unix"] = json!(-1)).is_err());
    }
}
