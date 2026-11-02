//! Static export for the dashboard: walk `<obs>/runs/**` for run
//! directories (anything with a `config.json`), and write next to each run
//! small, plot-ready JSON files plus a global `<obs>/index.json`.
//!
//! Per run (all paths relative to the run directory):
//!
//! * `metrics/<file>.json` — `{"key", "step":[…], "value":[…]}` for one
//!   metric, rows merged by step (later wins), sorted, NaN → `null`.
//! * `metrics.small.json` — only when the run has more than
//!   [`SMALL_THRESHOLD`] history rows: every key, block-mean downsampled to
//!   at most [`SMALL_ROWS`] rows (`{"step":[…], "keys":{k:[…]}}`).
//! * `arrays/<file>.json` — `{"key","kind","step":[…],"shape":[[…]],"edges":[[…]]?,"b64":[…]}`,
//!   each record downsampled to at most [`ARRAY_ELEMS`] elements and at
//!   most [`ARRAY_STEPS`] records (evenly strided, last always kept).
//!   `trajectory`, `points` and `volume` records are capped at
//!   [`STATE_ELEMS`] instead; no analysis (PCA, smoothing, surfaces) happens
//!   here — the dashboard does it in wasm (modgrad-obs-analysis).
//! * `events.json` — the last 200 events.
//! * `samples.json` — text samples (only when the run logged any), as
//!   [`samples_json`] shapes them: `{"samples", "steps", "keys", "n"}`; the
//!   index entry carries `n_samples`.
//!
//! The dashboard fetches only the keys it plots.

use crate::{RunData, downsample, encode_f32, read_run};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub const SMALL_THRESHOLD: usize = 2000;
pub const SMALL_ROWS: usize = 1000;
pub const ARRAY_ELEMS: usize = 4096;
pub const ARRAY_STEPS: usize = 200;
/// Cap for `trajectory` / `points` / `volume` records (raw state goes to
/// the browser, which runs PCA in wasm).
pub const STATE_ELEMS: usize = 65536;

/// Filesystem-safe name for a key.
pub fn key_file(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' }).collect()
}

fn jnum(x: f64) -> Value {
    if x.is_finite() { json!(x) } else { Value::Null }
}

/// Find run directories (containing `config.json`) under `root`, up to 4 levels.
pub fn find_runs(root: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if d.join("config.json").is_file() {
            out.push(d.to_path_buf());
            return;
        }
        if depth == 0 {
            return;
        }
        if let Ok(rd) = std::fs::read_dir(d) {
            let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect();
            v.sort();
            for p in v {
                walk(&p, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 4, &mut out);
    out
}

/// Merge history rows by step: step → key → value.
fn merged(rd: &RunData) -> BTreeMap<u64, BTreeMap<String, f64>> {
    let mut m: BTreeMap<u64, BTreeMap<String, f64>> = BTreeMap::new();
    for r in &rd.metrics {
        let e = m.entry(r.step).or_default();
        for (k, v) in &r.values {
            e.insert(k.clone(), *v);
        }
    }
    m
}

/// Flatten a JSON object to `a.b` → scalar (numbers, bools, short strings).
fn flatten(prefix: &str, v: &Value, out: &mut Map<String, Value>, depth: usize) {
    match v {
        Value::Object(m) if depth > 0 => {
            for (k, x) in m {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&key, x, out, depth - 1);
            }
        }
        Value::Number(_) | Value::Bool(_) => {
            out.insert(prefix.into(), v.clone());
        }
        Value::String(s) if s.len() <= 120 => {
            out.insert(prefix.into(), v.clone());
        }
        Value::Array(a) if a.len() <= 16 && a.iter().all(|x| x.is_number()) => {
            out.insert(prefix.into(), json!(a.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")));
        }
        _ => {}
    }
}

fn write_json(p: &Path, v: &Value) -> io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(v)?)?;
    std::fs::rename(tmp, p)
}

/// Source label of a run: explicit provenance, else the first path
/// component under `runs/`, else its project.
pub fn source_of(rd: &RunData, runs_rel: Option<&str>) -> String {
    rd.config["meta"]["extra"]["source"].as_str().map(String::from).unwrap_or_else(|| match runs_rel.map(|r| r.split('/').collect::<Vec<_>>()) {
        Some(parts) if parts.len() >= 2 => parts[0].to_string(),
        // a run directly under runs/: label it by its project if any
        _ => rd.config["meta"]["project"].as_str().unwrap_or("local").to_string(),
    })
}

/// `{"key","step":[…],"value":[…]}` for one metric over merged rows
/// (`range`/`stride` select rows; they never average).
pub fn metric_json(rd: &RunData, key: &str, range: std::ops::Range<u64>, stride: usize) -> Value {
    let (mut st, mut va) = (Vec::new(), Vec::new());
    for (s, r) in merged(rd).range(range) {
        if let Some(v) = r.get(key) {
            st.push(*s);
            va.push(jnum(*v));
        }
    }
    let stride = stride.max(1);
    if stride > 1 {
        let n = st.len();
        let keep: Vec<usize> = (0..n).filter(|i| i % stride == 0 || *i + 1 == n).collect();
        st = keep.iter().map(|&i| st[i]).collect();
        va = keep.iter().map(|&i| va[i].clone()).collect();
    }
    json!({ "key": key, "step": st, "value": va })
}

/// The dashboard JSON for one array key: records at evenly strided steps
/// (at most `max_steps`, last kept), each mean-pooled to its kind's cap.
pub fn array_json(rd: &RunData, key: &str, max_steps: usize) -> Option<Value> {
    array_json_of(&rd.array_series(key), key, max_steps)
}

/// [`array_json`] over one key's records, already selected.
fn array_json_of(recs: &[&crate::ArrayRecord], key: &str, max_steps: usize) -> Option<Value> {
    let n = recs.len();
    if n == 0 {
        return None;
    }
    let max_steps = max_steps.max(2);
    let pick: Vec<usize> = if n <= max_steps {
        (0..n).collect()
    } else {
        let mut v: Vec<usize> = (0..max_steps - 1).map(|i| i * (n - 1) / (max_steps - 1)).collect();
        v.push(n - 1);
        v.dedup();
        v
    };
    let kind = recs[0].kind.clone();
    let (mut steps, mut shapes, mut b64s, mut edges, mut labels) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for &i in &pick {
        let r = recs[i];
        let (shape, data) = match r.kind.as_str() {
            "histogram" => (r.shape.clone(), r.data.clone()),
            // high-dim states go out raw (PCA runs in the browser, wasm)
            "trajectory" | "points" | "volume" => downsample(&r.shape, &r.data, STATE_ELEMS),
            _ => downsample(&r.shape, &r.data, ARRAY_ELEMS),
        };
        steps.push(r.step);
        shapes.push(shape);
        b64s.push(encode_f32(&data));
        edges.push(r.edges.clone().map(|e| json!(e)).unwrap_or(Value::Null));
        labels.push(r.labels.as_ref().map(|l| json!(encode_f32(l))).unwrap_or(Value::Null));
    }
    let mut v = json!({ "key": key, "kind": kind, "step": steps, "shape": shapes, "b64": b64s });
    match kind.as_str() {
        "histogram" => v["edges"] = json!(edges),
        "trajectory" | "points" if labels.iter().any(|l| !l.is_null()) => v["labels_b64"] = json!(labels),
        _ => {}
    }
    Some(v)
}

/// The index entry and every plot file of one run, without touching disk.
/// `rel` is the run's path relative to the obs root (e.g. `runs/bkk07/mid`);
/// file names in the entry are relative to that path.
pub fn build_run(rd: &RunData, rel: &str, source: &str) -> (Value, Vec<(String, Value)>) {
    build(rd, rel, source, true)
}

/// The index entry alone: no plot files are built (what the server's index
/// needs; building and dropping every file made a cold index read cost
/// keys x chunks: review r11). Linear in the run's records.
pub fn build_entry(rd: &RunData, rel: &str, source: &str) -> Value {
    build(rd, rel, source, false).0
}

/// Most (key, step) pairs plus row steps the out-of-order fallback of
/// [`build_entry_streaming`] keeps (16 bytes each: 128 MB).
const ENTRY_DISORDER_CAP: usize = 8_000_000;

/// [`build_entry`] from the run's files, without loading them (review r12):
/// one streaming pass in O(keys + distinct array keys) memory (plus the
/// distinct steps when a file's steps are not in order, see below), where
/// the in-memory builder held every cell of the run. `rd` carries config and
/// summary only (`read_run_parts(dir, limits, &Parts::none())`); `limits`
/// are the committed lengths, as for the reader. The result equals
/// `build_entry(&read_run_limited(dir, limits)?, rel, source)` (pinned by a
/// test) with one exception: an out-of-order history of more than
/// [`ENTRY_DISORDER_CAP`] cells reports per-key counts as if its steps were
/// in order.
///
/// A history whose steps never decrease (every writer but a replayed one)
/// is counted by comparison with the previous step, per key and overall;
/// one that does is read again and its distinct steps are collected and
/// sorted.
pub fn build_entry_streaming(rd: &RunData, limits: Option<[u64; 3]>, rel: &str, source: &str) -> io::Result<Value> {
    use crate::stream::{MetricSel, scan_array_meta, scan_events, scan_metrics};
    let lim = |i: usize| limits.map(|l| l[i]);
    let dir = &rd.dir;
    let mut skipped = 0usize;

    // history, pass 1: in-order counting (also the fallback's approximation)
    struct Key {
        n: usize,
        last: Option<u64>,
    }
    let mut ids: std::collections::HashMap<String, usize> = Default::default();
    let mut names: Vec<String> = Vec::new();
    let mut keys: Vec<Key> = Vec::new();
    let (mut n_rows, mut prev, mut disordered) = (0usize, None::<u64>, false);
    let (mut last_step, mut last_t) = (None::<u64>, None::<f64>);
    skipped += scan_metrics(&dir.join("metrics.jsonl"), lim(0), &MetricSel::All, |step, t, cells| {
        if prev != Some(step) {
            n_rows += 1;
        }
        disordered |= prev.is_some_and(|p| step < p);
        prev = Some(step);
        last_step = last_step.max(Some(step));
        if t.is_finite() {
            last_t = Some(last_t.map_or(t, |a| a.max(t)));
        }
        for (k, _) in cells {
            let id = match ids.get(&**k) {
                Some(&i) => i,
                None => {
                    ids.insert(k.to_string(), keys.len());
                    names.push(k.to_string());
                    keys.push(Key { n: 0, last: None });
                    keys.len() - 1
                }
            };
            if keys[id].last != Some(step) {
                keys[id].n += 1;
                keys[id].last = Some(step);
            }
        }
    })?;

    // history, pass 2 (only for a history whose steps go backwards): exact distinct steps
    if disordered {
        let (mut row_steps, mut pairs): (Vec<u64>, Vec<(u32, u64)>) = (Vec::new(), Vec::new());
        let mut over = false;
        scan_metrics(&dir.join("metrics.jsonl"), lim(0), &MetricSel::All, |step, _, cells| {
            if over {
                return;
            }
            if row_steps.len() + pairs.len() + cells.len() + 1 > ENTRY_DISORDER_CAP {
                over = true;
                return;
            }
            row_steps.push(step);
            for (k, _) in cells {
                if let Some(&i) = ids.get(&**k) {
                    pairs.push((i as u32, step));
                }
            }
        })?;
        if !over {
            row_steps.sort_unstable();
            row_steps.dedup();
            n_rows = row_steps.len();
            drop(row_steps);
            pairs.sort_unstable();
            pairs.dedup();
            for k in keys.iter_mut() {
                k.n = 0;
            }
            for (i, _) in pairs {
                keys[i as usize].n += 1;
            }
        }
    }
    // keys in name order, as the in-memory builder's BTreeMap has them
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_unstable_by(|&a, &b| names[a].cmp(&names[b]));
    let mut metric_files = Map::new();
    for i in order {
        metric_files.insert(names[i].clone(), json!({ "file": format!("metrics/{}.json", key_file(&names[i])), "n": keys[i].n }));
    }

    // arrays: metadata only
    let mut by_key: BTreeMap<String, (String, Vec<usize>, usize)> = BTreeMap::new();
    skipped += scan_array_meta(&dir.join("arrays.jsonl"), lim(1), |a| {
        last_step = last_step.max(Some(a.step));
        match by_key.get_mut(a.key) {
            Some((_, shape, n)) => {
                shape.clone_from(&a.shape);
                *n += 1;
            }
            None => {
                by_key.insert(a.key.to_string(), (a.kind.to_string(), a.shape.clone(), 1));
            }
        }
    })?;
    let mut array_index = Map::new();
    for (k, (kind, shape, n)) in by_key {
        array_index.insert(k.clone(), json!({ "file": format!("arrays/{}.json", key_file(&k)), "kind": kind, "shape": shape, "n_steps": n }));
    }

    // events: a count
    let mut n_events = 0usize;
    skipped += scan_events(&dir.join("events.jsonl"), lim(2), |_, _, _| n_events += 1)?;

    Ok(entry_json(rd, rel, source, EntryParts { metrics: metric_files, n_rows, has_small: n_rows > SMALL_THRESHOLD, last_step, last_t, arrays: array_index, n_events, skipped }))
}

fn build(rd: &RunData, rel: &str, source: &str, with_files: bool) -> (Value, Vec<(String, Value)>) {
    let mut files: Vec<(String, Value)> = Vec::new();
    let rows = merged(rd);
    let keys = rd.metric_keys();
    // every series in one pass over the merged rows: per-key scans were keys x rows (review r10)
    let mut series: BTreeMap<&str, (Vec<u64>, Vec<Value>)> = keys.iter().map(|k| (k.as_str(), (Vec::new(), Vec::new()))).collect();
    for (s, r) in &rows {
        for (k, v) in r {
            if let Some((st, va)) = series.get_mut(k.as_str()) {
                st.push(*s);
                va.push(jnum(*v));
            }
        }
    }
    let mut metric_files = Map::new();
    for (k, (st, va)) in series {
        let file = format!("metrics/{}.json", key_file(k));
        metric_files.insert(k.to_string(), json!({ "file": file, "n": st.len() }));
        if with_files {
            files.push((file, json!({ "key": k, "step": st, "value": va })));
        }
    }
    let has_small = rows.len() > SMALL_THRESHOLD;
    if has_small && with_files {
        let all: Vec<(&u64, &BTreeMap<String, f64>)> = rows.iter().collect();
        let block = all.len().div_ceil(SMALL_ROWS);
        let mut steps = Vec::new();
        let mut cols: BTreeMap<&str, Vec<Value>> = keys.iter().map(|k| (k.as_str(), Vec::new())).collect();
        for ch in all.chunks(block) {
            steps.push(*ch.last().unwrap().0);
            // sums over the values present in the chunk, not every key over every row
            let mut acc: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
            for (_, r) in ch {
                for (k, v) in r.iter().filter(|(_, v)| v.is_finite()) {
                    let e = acc.entry(k.as_str()).or_insert((0.0, 0));
                    e.0 += v;
                    e.1 += 1;
                }
            }
            for (k, col) in cols.iter_mut() {
                col.push(jnum(acc.get(k).map_or(f64::NAN, |(s, n)| s / *n as f64)));
            }
        }
        files.push(("metrics.small.json".into(), json!({ "step": steps, "keys": cols, "block": block })));
    }
    // arrays grouped by key in one pass (a per-key scan was records x keys: review r11)
    let mut by_key: BTreeMap<&str, Vec<&crate::ArrayRecord>> = BTreeMap::new();
    for a in &rd.arrays {
        by_key.entry(a.key.as_str()).or_default().push(a);
    }
    let mut array_index = Map::new();
    for (k, recs) in &by_key {
        let file = format!("arrays/{}.json", key_file(k));
        array_index.insert(k.to_string(), json!({ "file": file, "kind": recs[0].kind, "shape": recs[recs.len() - 1].shape, "n_steps": recs.len() }));
        if with_files && let Some(v) = array_json_of(recs, k, ARRAY_STEPS) {
            files.push((file, v));
        }
    }
    if with_files {
        let ev: Vec<Value> = rd.events.iter().rev().take(200).rev().map(|e| json!({"step": e.step, "t": jnum(e.t), "text": e.text})).collect();
        files.push(("events.json".into(), json!(ev)));
    }

    let last_step = rows.iter().next_back().map(|(s, _)| *s).into_iter().chain(rd.arrays.iter().map(|a| a.step)).max();
    let last_t = rd.metrics.iter().map(|r| r.t).filter(|t| t.is_finite()).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))));
    let index = entry_json(rd, rel, source, EntryParts { metrics: metric_files, n_rows: rows.len(), has_small, last_step, last_t, arrays: array_index, n_events: rd.events.len(), skipped: rd.skipped });
    (index, files)
}

/// What an index entry holds besides config, summary and provenance.
struct EntryParts {
    /// key -> `{file, n}`.
    metrics: Map<String, Value>,
    n_rows: usize,
    has_small: bool,
    last_step: Option<u64>,
    last_t: Option<f64>,
    /// key -> `{file, kind, shape, n_steps}`.
    arrays: Map<String, Value>,
    n_events: usize,
    skipped: usize,
}

/// The index entry JSON, shared by the in-memory builder and the streaming
/// one ([`build_entry_streaming`]) so the two cannot drift apart. `rd`
/// supplies config, summary and name only.
fn entry_json(rd: &RunData, rel: &str, source: &str, p: EntryParts) -> Value {
    let mut cfg = Map::new();
    flatten("", &rd.config["config"], &mut cfg, 3);
    let mut summ = Map::new();
    let sum_obj = rd.summary.as_ref().map(|s| s["summary"].clone()).unwrap_or(Value::Null);
    flatten("", &sum_obj, &mut summ, 2);
    let unparsed: Vec<Value> = sum_obj["legacy_unparsed"].as_array().cloned().unwrap_or_default();
    json!({
        "id": rel.trim_start_matches("runs/"),
        "name": rd.name(),
        "source": source,
        "path": rel,
        "project": rd.config["meta"]["project"],
        "meta": {
            "git": rd.config["meta"]["git"], "hostname": rd.config["meta"]["hostname"],
            "start_unix": rd.config["meta"]["start_unix"],
            "legacy_log": rd.config["meta"]["extra"]["legacy_log"],
        },
        "config": cfg,
        "summary": summ,
        "finished": rd.summary.as_ref().map(|s| s["finished"] == true).unwrap_or(false),
        // a row may hold only arrays (a histogram step): it is still a logged step
        "last_step": p.last_step,
        "last_t": p.last_t,
        "n_rows": p.n_rows,
        "metrics": p.metrics,
        "has_small": p.has_small,
        "arrays": p.arrays,
        "n_events": p.n_events,
        "skipped_lines": p.skipped,
        "unparsed": unparsed.into_iter().take(50).collect::<Vec<_>>(),
    })
}

/// Samples cut for the dashboard: `{"samples": [...], "steps": [distinct
/// steps], "keys": [distinct keys], "n": total}`. `samples` keeps those with
/// `range.start <= step < range.end` and (when given) `key`, the newest
/// `limit` of them in file order; `steps`, `keys` and `n` describe every
/// sample, so a viewer can offer the whole run while loading a window.
pub fn samples_json(all: &[Value], range: std::ops::Range<u64>, key: Option<&str>, limit: usize) -> Value {
    let mut steps: Vec<u64> = all.iter().filter_map(|v| v["step"].as_u64()).collect();
    steps.sort_unstable();
    steps.dedup();
    let mut keys: Vec<&str> = all.iter().filter_map(|v| v["key"].as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    let keep: Vec<&Value> = all
        .iter()
        .filter(|v| v["step"].as_u64().is_some_and(|s| range.contains(&s)) && key.is_none_or(|k| v["key"].as_str() == Some(k)))
        .collect();
    let from = keep.len().saturating_sub(limit);
    json!({ "samples": keep[from..], "steps": steps, "keys": keys, "n": all.len() })
}

/// Samples kept in a static export (the newest).
pub const EXPORT_SAMPLES: usize = 5000;

/// Export one run (write its plot files next to it); returns its index entry.
pub fn export_run(obs: &Path, dir: &Path) -> io::Result<Value> {
    let rd = read_run(dir)?;
    let rel = dir.strip_prefix(obs).unwrap_or(dir).to_string_lossy().replace('\\', "/");
    let runs_rel = dir.strip_prefix(obs.join("runs")).ok().map(|p| p.to_string_lossy().into_owned());
    let source = source_of(&rd, runs_rel.as_deref());
    for sub in ["metrics", "arrays"] {
        let _ = std::fs::remove_dir_all(dir.join(sub));
    }
    let _ = std::fs::remove_file(dir.join("metrics.small.json"));
    let (mut index, files) = build_run(&rd, &rel, &source);
    for (f, v) in files {
        write_json(&dir.join(f), &v)?;
    }
    let samples = crate::read_samples(dir)?;
    index["n_samples"] = json!(samples.len());
    if samples.is_empty() {
        let _ = std::fs::remove_file(dir.join("samples.json"));
    } else {
        write_json(&dir.join("samples.json"), &samples_json(&samples, 0..u64::MAX, None, EXPORT_SAMPLES))?;
    }
    Ok(index)
}

/// Export every run under `<obs>/runs` and write `<obs>/index.json`.
pub fn export_all(obs: &Path) -> io::Result<Value> {
    let mut runs = Vec::new();
    let mut errors = Vec::new();
    for dir in find_runs(&obs.join("runs")) {
        match export_run(obs, &dir) {
            Ok(v) => runs.push(v),
            Err(e) => errors.push(json!({ "dir": dir.to_string_lossy(), "error": e.to_string() })),
        }
    }
    let idx = json!({ "generated_unix": crate::now_unix(), "runs": runs, "errors": errors });
    write_json(&obs.join("index.json"), &idx)?;
    Ok(idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Histogram, Run, Tensor};

    #[test]
    fn export_index_and_small() {
        let obs = std::env::temp_dir().join(format!("modgrad-obs-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&obs);
        let mut run = Run::init(&obs.join("runs").join("local"), "p", "big", &json!({"brain_params": 1000})).unwrap();
        for s in 0..2500u64 {
            run.log_scalars(s, &[("loss", 1.0 / (1.0 + s as f64))]).unwrap();
        }
        run.log(10, [("act", Tensor::new(&[100, 100], vec![0.5; 10000]).into())]).unwrap();
        run.finish().unwrap();
        let idx = export_all(&obs).unwrap();
        let r = &idx["runs"][0];
        assert_eq!(r["id"], "local/runs/big");
        assert_eq!(r["last_step"], 2499);
        assert_eq!(r["has_small"], true);
        assert_eq!(r["config"]["brain_params"], 1000);
        assert_eq!(r["arrays"]["act"]["shape"], json!([100, 100]));
        let dir = obs.join(r["path"].as_str().unwrap());
        let small: Value = serde_json::from_slice(&std::fs::read(dir.join("metrics.small.json")).unwrap()).unwrap();
        assert!(small["step"].as_array().unwrap().len() <= SMALL_ROWS);
        let a: Value = serde_json::from_slice(&std::fs::read(dir.join("arrays/act.json")).unwrap()).unwrap();
        let sh: Vec<usize> = serde_json::from_value(a["shape"][0].clone()).unwrap();
        assert!(sh.iter().product::<usize>() <= ARRAY_ELEMS);
        let m: Value = serde_json::from_slice(&std::fs::read(dir.join("metrics/loss.json")).unwrap()).unwrap();
        assert_eq!(m["step"].as_array().unwrap().len(), 2500);
        assert_eq!(r["n_samples"], 0);
        assert!(!dir.join("samples.json").exists());
    }

    #[test]
    fn samples_exported_and_cut() {
        let obs = std::env::temp_dir().join(format!("modgrad-obs-export-samples-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&obs);
        let mut run = Run::init(&obs.join("runs"), "p", "rl", &json!({})).unwrap();
        run.log_scalars(0, &[("reward", 0.1)]).unwrap();
        for s in [0u64, 10, 20] {
            for k in ["train", "eval"] {
                run.log_sample(s, &crate::Sample { key: k.into(), prompt: "p".into(), completion: format!("{k} at {s}"), ..Default::default() }).unwrap();
            }
        }
        run.finish().unwrap();
        let idx = export_all(&obs).unwrap();
        let r = &idx["runs"][0];
        assert_eq!(r["n_samples"], 6);
        let dir = obs.join(r["path"].as_str().unwrap());
        let j: Value = serde_json::from_slice(&std::fs::read(dir.join("samples.json")).unwrap()).unwrap();
        assert_eq!((j["n"].as_u64(), j["steps"].clone(), j["keys"].clone()), (Some(6), json!([0, 10, 20]), json!(["eval", "train"])));
        let all = crate::read_samples(&dir).unwrap();
        let cut = samples_json(&all, 10..u64::MAX, Some("eval"), 1);
        assert_eq!(cut["samples"].as_array().unwrap().len(), 1);
        assert_eq!(cut["samples"][0]["completion"], "eval at 20");
        assert_eq!(cut["n"], 6);
    }

    /// One fixture run per case, each written through the public writer and then damaged or
    /// extended by hand where the case needs it.
    fn fixture(tag: &str, make: impl FnOnce(&mut Run, &Path)) -> PathBuf {
        let obs = std::env::temp_dir().join(format!("modgrad-obs-stream-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&obs);
        let mut run = Run::init(&obs.join("runs"), "p", tag, &json!({"lr": 0.1, "model": {"depth": 4, "name": "x"}})).unwrap();
        let dir = run.dir().to_path_buf();
        make(&mut run, &dir);
        drop(run);
        dir
    }

    fn append(dir: &Path, file: &str, bytes: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).create(true).open(dir.join(file)).unwrap().write_all(bytes.as_bytes()).unwrap();
    }

    /// The streaming builder is the in-memory one with less memory (review r12): the same JSON,
    /// byte for byte, on every shape of run, whole or cut at a committed length.
    #[test]
    fn streaming_entry_equals_in_memory_entry() {
        let dirs = vec![
            // metrics only, past SMALL_THRESHOLD
            fixture("plain", |r, _| {
                for s in 0..2300u64 {
                    r.log_scalars(s, &[("loss", 1.0 / (1.0 + s as f64)), ("acc", s as f64 / 2300.0)]).unwrap();
                }
            }),
            // sparse keys, a step logged twice (merged), a null, and rows with no key at all
            fixture("sparse", |r, d| {
                r.log_scalars(0, &[("a", 1.0)]).unwrap();
                r.log_scalars(0, &[("b", 2.0)]).unwrap();
                r.log_scalars(0, &[("a", 3.0)]).unwrap();
                r.log_scalars(5, &[("c", f64::NAN), ("a", 1.0)]).unwrap();
                r.log_scalars(9, &[]).unwrap();
                r.log_scalars(12, &[("d/e", 1.0), ("b", 1.0)]).unwrap();
                append(d, "metrics.jsonl", "{\"step\":13,\"t\":1.5,\"s\":\"text\",\"o\":{\"x\":1},\"n\":null,\"\\u0061\":2}\n");
            }),
            // every array kind, a histogram, shapes that change, and a record the entry must skip
            fixture("arrays", |r, d| {
                r.log_scalars(0, &[("loss", 1.0)]).unwrap();
                r.log_array(1, "t", &[2, 3], &[1.0; 6]).unwrap();
                r.log_array(2, "t", &[3, 3], &[1.0; 9]).unwrap();
                r.log_trajectory(3, "traj", &[4, 2], &[0.5; 8]).unwrap();
                r.log_points(4, "pts", &[3, 2], &[0.5; 6], Some(&[0.0, 1.0, 2.0])).unwrap();
                r.log_volume(5, "vol", &[2, 2, 2], &[0.5; 8]).unwrap();
                r.log_histogram(6, "h", &Histogram::from_data(&[1.0, 2.0, 3.0, 4.0], 4)).unwrap();
                append(d, "arrays.jsonl", "{\"step\":9,\"key\":\"bad\",\"shape\":[5],\"b64\":\"AAAA\"}\n{\"step\":10,\"key\":\"bad2\",\"shape\":[1],\"b64\":\"!!!!\"}\n");
            }),
            // events, with a non-event line
            fixture("events", |r, d| {
                r.log_scalars(0, &[("x", 1.0)]).unwrap();
                for i in 0..250u64 {
                    r.event(i, &format!("event {i} \"quoted\"")).unwrap();
                }
                append(d, "events.jsonl", "{\"step\":1}\n[1,2]\n");
            }),
            // a torn tail on each file, and garbage lines
            fixture("torn", |r, d| {
                r.log_scalars(0, &[("x", 1.0)]).unwrap();
                r.log_array(1, "t", &[2], &[1.0, 2.0]).unwrap();
                r.event(1, "e").unwrap();
                append(d, "metrics.jsonl", "not json\n[1]\n{\"t\":1}\n{\"step\":2,\"x\":\n\n   \n{\"step\":3,\"x\":4");
                append(d, "arrays.jsonl", "{\"step\":3,\"key\":\"t\"");
                append(d, "events.jsonl", "{\"step\":3,\"text\":\"torn");
            }),
            // legacy summaries: unparsed lines and a nested summary, finished
            fixture("legacy", |r, d| {
                r.log_scalars(0, &[("x", 1.0)]).unwrap();
                std::fs::write(d.join("summary.json"), r#"{"summary":{"loss":0.5,"nest":{"a":1,"b":"s"},"list":[1,2,3],"legacy_unparsed":["a","b"]},"elapsed_s":1.0,"finished":true}"#).unwrap();
            }),
            // steps that go backwards and repeat: the exact fallback
            fixture("disordered", |r, _| {
                for s in [5u64, 3, 3, 9, 1, 5, 9, 9, 2] {
                    r.log_scalars(s, &[("a", s as f64), ("b", 1.0)]).unwrap();
                }
                r.log_scalars(3, &[("c", 1.0)]).unwrap();
            }),
            // nothing at all
            fixture("empty", |_, _| {}),
        ];
        for dir in dirs {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            let committed = {
                let l = |f: &str| std::fs::metadata(dir.join(f)).map(|m| m.len()).unwrap_or(0);
                [l("metrics.jsonl"), l("arrays.jsonl"), l("events.jsonl")]
            };
            // whole, and cut in the middle of every file (a snapshot taken while a writer appends)
            for limits in [None, Some(committed), Some(committed.map(|c| c / 2))] {
                let full = crate::read_run_limited(&dir, limits).unwrap();
                let want = build_entry(&full, "runs/p/x", "local");
                let head = crate::read_run_parts(&dir, limits, &crate::Parts::none()).unwrap();
                let got = build_entry_streaming(&head, limits, "runs/p/x", "local").unwrap();
                assert_eq!(got, want, "{name} {limits:?}");
            }
        }
    }

    #[test]
    fn streaming_entry_is_bounded_for_wide_runs() {
        // many keys over few rows: the entry's own size is the only thing that grows
        let dir = fixture("wide", |r, _| {
            for s in 0..20u64 {
                let kv: Vec<(String, f64)> = (0..500).map(|i| (format!("k{i}"), i as f64)).collect();
                let kv: Vec<(&str, f64)> = kv.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                r.log_scalars(s, &kv).unwrap();
            }
        });
        let head = crate::read_run_parts(&dir, None, &crate::Parts::none()).unwrap();
        assert!(head.metrics.is_empty());
        let e = build_entry_streaming(&head, None, "runs/p/wide", "local").unwrap();
        assert_eq!((e["metrics"].as_object().unwrap().len(), e["n_rows"].as_u64()), (500, Some(20)));
        assert_eq!(e["metrics"]["k7"]["n"], 20);
    }
}
