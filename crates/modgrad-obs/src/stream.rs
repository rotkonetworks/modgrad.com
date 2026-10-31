//! Selective, streaming readers for a run's JSONL files (review r12): the
//! std wrapper over [`modgrad_obs_format`], which holds the one parser
//! (design `obs-client-side.md`, invariant 4). The wasm dashboard drives the
//! same [`ChunkScanner`] with HTTP ranges; this module drives it with file
//! reads.
//!
//! What lives here and not in the format crate: opening files, reading them
//! in fixed 64 KiB chunks, the committed byte limit, and collecting records
//! into a [`RunData`].
//!
//! Invariants (the parsing ones are documented on the format crate):
//!
//! * `limit` is a committed byte length ([`crate::Run::committed`]); bytes
//!   past it are never read, so a reader sees a consistent snapshot.
//! * A final segment without its newline is skipped and counted.
//! * Memory is the caller's selection plus one line plus one 64 KiB chunk.
//!
//! [`scan_metrics`], [`scan_arrays`], [`scan_array_meta`] and
//! [`scan_events`] hand each record to a callback (nothing is retained);
//! [`read_run_parts`] collects them into a [`RunData`] for the callers that
//! want one, loading only the [`Parts`] asked for.

use crate::{ArrayRecord, EventRecord, MetricRow, RunData};
pub use modgrad_obs_format::{ArraySel, ArrayView, ChunkScanner, EventSel, MAX_LINE_BYTES, MetricSel};
use modgrad_obs_format::parse_sample_head;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;

/// What [`read_run_parts`] loads. Config and summary are small and always
/// loaded.
#[derive(Debug, Clone, Default)]
pub struct Parts {
    pub metrics: MetricSel,
    pub arrays: ArraySel,
    pub events: EventSel,
}

impl Parts {
    /// Everything: what [`crate::read_run_limited`] loads.
    pub fn all() -> Parts {
        Parts::default()
    }
    /// Config and summary only; no JSONL file is opened.
    pub fn none() -> Parts {
        Parts { metrics: MetricSel::None, arrays: ArraySel::None, events: EventSel::None }
    }
    pub fn metrics(keys: impl IntoIterator<Item = String>) -> Parts {
        Parts { metrics: MetricSel::Keys(keys.into_iter().collect()), ..Parts::none() }
    }
    pub fn events(last: usize) -> Parts {
        Parts { events: EventSel::Last(last), ..Parts::none() }
    }
}

// ------------------------------------------------------------ file driver

/// Feed `path` (at most `limit` bytes of it) to `feed` in 64 KiB chunks
/// through one [`ChunkScanner`], then count a torn tail. Returns the number
/// of skipped lines. A missing file has no lines.
fn drive(path: &Path, limit: Option<u64>, mut feed: impl FnMut(&mut ChunkScanner, &[u8])) -> io::Result<usize> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut r = file.take(limit.unwrap_or(u64::MAX));
    let (mut sc, mut buf) = (ChunkScanner::default(), vec![0u8; 64 << 10]);
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(sc.finish()),
            Ok(n) => feed(&mut sc, &buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Stream `path`'s history rows to `on_row(step, t, cells)`; `cells` are the
/// numeric (or null) values of the selected keys, borrowed from the line.
/// Returns the skipped-line count. Nothing is retained.
pub fn scan_metrics(path: &Path, limit: Option<u64>, sel: &MetricSel, mut on_row: impl FnMut(u64, f64, &[(Cow<'_, str>, f64)])) -> io::Result<usize> {
    if matches!(sel, MetricSel::None) {
        return Ok(0);
    }
    drive(path, limit, |sc, chunk| sc.metrics(chunk, sel, &mut on_row))
}

/// Stream the array records `sel` selects, with data, as owned records.
/// `ArraySel::Meta` yields records with empty `data`.
pub fn scan_arrays(path: &Path, limit: Option<u64>, sel: &ArraySel, mut on_record: impl FnMut(ArrayRecord)) -> io::Result<usize> {
    if matches!(sel, ArraySel::None) {
        return Ok(0);
    }
    drive(path, limit, |sc, chunk| sc.arrays(chunk, sel, &mut on_record))
}

/// Stream every valid array record without keeping or decoding its values
/// (validated into a scratch buffer): what an index entry needs.
pub fn scan_array_meta(path: &Path, limit: Option<u64>, mut f: impl FnMut(&ArrayView)) -> io::Result<usize> {
    drive(path, limit, |sc, chunk| sc.array_views(chunk, |_, _| true, false, &mut f))
}

/// Stream every valid event to `f(step, t, text)`.
pub fn scan_events(path: &Path, limit: Option<u64>, mut f: impl FnMut(u64, f64, &str)) -> io::Result<usize> {
    drive(path, limit, |sc, chunk| sc.events(chunk, &mut f))
}

// ----------------------------------------------------------------- samples

/// Most bytes of sample lines [`samples_window`] keeps for the window (review r13: 64 MiB was
/// 64 MiB held per read).
pub const MAX_SAMPLE_WINDOW_BYTES: usize = 16 << 20;

/// Most distinct steps and keys [`samples_window`] lists (a run of a million samples listed a
/// million steps).
pub const MAX_SAMPLE_LISTED: usize = 100_000;

/// [`crate::export::samples_json`] over `path` without loading it: every
/// line is read once for `steps`, `keys` and `n`, and only the newest
/// `limit` matching lines (at most [`MAX_SAMPLE_WINDOW_BYTES`] of them) are
/// kept (review r12). The answer is JSON text built from the kept lines as they are
/// (review r13: they were parsed into trees, and a `meta` of a million zeros was 2 MB on disk and
/// 32 MB parsed). A line is valid JSON when [`parse_sample_head`] accepts it, which also drops
/// lines whose `meta` is over its limits.
pub fn samples_window(path: &Path, range: Range<u64>, key: Option<&str>, limit: usize) -> io::Result<Vec<u8>> {
    let (mut steps, mut keys) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::<String>::new());
    let (mut n, mut kept_bytes) = (0usize, 0usize);
    let mut keep: VecDeque<String> = VecDeque::new();
    drive(path, None, |sc, chunk| {
        sc.lines(chunk, |line| {
            let Some((step, k)) = parse_sample_head(line) else { return false };
            n += 1;
            if let Some(s) = step {
                if steps.len() < MAX_SAMPLE_LISTED || steps.contains(&s) {
                    steps.insert(s);
                }
            }
            if let Some(k) = k.as_deref() {
                if keys.len() < MAX_SAMPLE_LISTED && !keys.contains(k) {
                    keys.insert(k.to_string());
                }
            }
            if step.is_some_and(|s| range.contains(&s)) && key.is_none_or(|w| k.as_deref() == Some(w)) && limit > 0 {
                keep.push_back(line.to_string());
                kept_bytes += line.len();
                while keep.len() > limit || kept_bytes > MAX_SAMPLE_WINDOW_BYTES {
                    match keep.pop_front() {
                        Some(old) => kept_bytes -= old.len(),
                        None => break,
                    }
                }
            }
            true
        })
    })?;
    let mut out = Vec::with_capacity(kept_bytes + 64 + 12 * (steps.len() + keys.len()));
    out.extend_from_slice(b"{\"samples\":[");
    for (i, l) in keep.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(l.as_bytes());
    }
    out.extend_from_slice(b"],\"steps\":");
    serde_json::to_writer(&mut out, &steps).map_err(io::Error::other)?;
    out.extend_from_slice(b",\"keys\":");
    serde_json::to_writer(&mut out, &keys).map_err(io::Error::other)?;
    out.extend_from_slice(format!(",\"n\":{n}}}").as_bytes());
    Ok(out)
}

/// Number of complete samples (newline count of `path`), streamed.
pub fn count_lines(path: &Path) -> usize {
    let Ok(mut f) = File::open(path) else { return 0 };
    let (mut buf, mut n) = (vec![0u8; 64 << 10], 0);
    loop {
        match f.read(&mut buf) {
            Ok(0) | Err(_) => return n,
            Ok(k) => n += buf[..k].iter().filter(|&&c| c == b'\n').count(),
        }
    }
}

// ------------------------------------------------------------- run reading

/// Read a run, each JSONL file only up to the committed `limits`
/// ([`crate::JSONL_FILES`] order) and only the [`Parts`] asked for. Config
/// and summary are always read. `skipped` counts the bad lines of the files
/// that were scanned (and, for an [`ArraySel::Key`], only of that key's
/// lines).
pub fn read_run_parts(dir: &Path, limits: Option<[u64; 3]>, parts: &Parts) -> io::Result<RunData> {
    let lim = |i: usize| limits.map(|l| l[i]);
    let mut rd = RunData { dir: dir.to_path_buf(), ..Default::default() };
    rd.config = std::fs::read(dir.join("config.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    rd.summary = std::fs::read(dir.join("summary.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());

    rd.skipped += scan_metrics(&dir.join("metrics.jsonl"), lim(0), &parts.metrics, |step, t, cells| {
        rd.metrics.push(MetricRow { step, t, values: cells.iter().map(|(k, v)| (k.to_string(), *v)).collect() });
    })?;
    rd.skipped += scan_arrays(&dir.join("arrays.jsonl"), lim(1), &parts.arrays, |r| rd.arrays.push(r))?;
    match parts.events {
        EventSel::None => {}
        EventSel::All => {
            rd.skipped += scan_events(&dir.join("events.jsonl"), lim(2), |step, t, text| rd.events.push(EventRecord { step, t, text: text.into() }))?;
        }
        EventSel::Last(n) => {
            let mut ring: VecDeque<EventRecord> = VecDeque::with_capacity(n.min(1024));
            rd.skipped += scan_events(&dir.join("events.jsonl"), lim(2), |step, t, text| {
                if n == 0 {
                    return;
                }
                if ring.len() == n {
                    ring.pop_front();
                }
                ring.push_back(EventRecord { step, t, text: text.into() });
            })?;
            rd.events = ring.into();
        }
    }
    Ok(rd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Histogram, Run, read_jsonl_limited};
    use serde_json::json;
    use std::path::PathBuf;

    /// The Value-based reader this module replaced, kept as the reference the
    /// streaming one must agree with line for line.
    fn reference(dir: &Path, limits: Option<[u64; 3]>) -> RunData {
        let lim = |i: usize| limits.map(|l| l[i]);
        let num = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
        let mut rd = RunData { dir: dir.to_path_buf(), ..Default::default() };
        let (lines, s) = read_jsonl_limited(&dir.join("metrics.jsonl"), lim(0)).unwrap();
        rd.skipped += s;
        for v in lines {
            let Some(step) = v.get("step").and_then(|s| s.as_u64()) else {
                rd.skipped += 1;
                continue;
            };
            let values = v.as_object().unwrap().iter().filter(|(k, _)| !crate::RESERVED_KEYS.contains(&k.as_str())).filter(|(_, v)| v.is_number() || v.is_null()).map(|(k, v)| (k.clone(), num(v))).collect();
            rd.metrics.push(MetricRow { step, t: v.get("t").map(num).unwrap_or(f64::NAN), values });
        }
        let (lines, s) = read_jsonl_limited(&dir.join("arrays.jsonl"), lim(1)).unwrap();
        rd.skipped += s;
        for v in lines {
            match crate::array_record(&v) {
                Some(r) => rd.arrays.push(r),
                None => rd.skipped += 1,
            }
        }
        let (lines, s) = read_jsonl_limited(&dir.join("events.jsonl"), lim(2)).unwrap();
        rd.skipped += s;
        for v in lines {
            match (v.get("step").and_then(|x| x.as_u64()), v.get("text").and_then(|x| x.as_str())) {
                (Some(step), Some(text)) => rd.events.push(EventRecord { step, t: v.get("t").map(num).unwrap_or(f64::NAN), text: text.into() }),
                _ => rd.skipped += 1,
            }
        }
        rd
    }

    fn same(a: &RunData, b: &RunData, what: &str) {
        // Debug text compares NaN as equal, which `==` would not
        assert_eq!(format!("{:?}", (&a.metrics, &a.arrays, &a.events, a.skipped)), format!("{:?}", (&b.metrics, &b.arrays, &b.events, b.skipped)), "{what}");
    }

    fn dir_with(tag: &str, metrics: &str, arrays: &str, events: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("modgrad-obs-parts-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("config.json"), r#"{"name":"x","config":{"a":1},"meta":{}}"#).unwrap();
        std::fs::write(d.join("metrics.jsonl"), metrics).unwrap();
        std::fs::write(d.join("arrays.jsonl"), arrays).unwrap();
        std::fs::write(d.join("events.jsonl"), events).unwrap();
        d
    }

    fn written(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("modgrad-obs-parts-w-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut r = Run::init(&root, "p", "w", &json!({})).unwrap();
        for s in 0..30u64 {
            r.log_scalars(s, &[("loss", 1.0 / (1.0 + s as f64)), ("acc", s as f64), ("odd", if s % 2 == 1 { 1.0 } else { f64::NAN })]).unwrap();
            r.event(s, &format!("e{s}")).unwrap();
        }
        r.log_array(3, "t", &[2, 2], &[1.0, 2.0, 3.0, 4.0]).unwrap();
        r.log_array(7, "t", &[2, 2], &[5.0, 6.0, 7.0, 8.0]).unwrap();
        r.log_array(7, "u", &[3], &[1.0, 2.0, 3.0]).unwrap();
        r.log_histogram(8, "h", &Histogram::from_data(&[1.0, 2.0, 3.0], 3)).unwrap();
        r.log_points(9, "pts", &[2, 2], &[1.0, 2.0, 3.0, 4.0], Some(&[0.0, 1.0])).unwrap();
        r.dir().to_path_buf()
    }

    #[test]
    fn streaming_reader_agrees_with_the_value_reader() {
        // lines the old reader had opinions about: lenient fields, bad types, escapes, odd JSON
        let metrics = concat!(
            "{\"step\":1,\"t\":0.5,\"a\":1,\"b\":null,\"c\":\"s\",\"d\":true,\"e\":[1],\"f\":{\"x\":1},\"g\":-2,\"h\":1.5e3}\n",
            "{\"step\":2,\"t\":null,\"a\":2}\n{\"step\":3,\"t\":\"x\"}\n{\"step\":-1,\"a\":1}\n{\"step\":1.5,\"a\":1}\n{\"step\":4.0,\"a\":1}\n",
            "{\"step\":\"5\",\"a\":1}\n{\"a\":1}\n[1,2]\n5\n\"s\"\nnull\n{\"step\":6,\"\\u0061\":1,\"step2\":2}\n",
            "{\"step\":7,\"a\":1,\"a\":2}\n{\"step\":8} trailing\n{\"step\":9,\"a\":1}  \r\n\n  \n{\"step\":10,\"t\":3,\"t\":4,\"a\":1}\n",
            "{\"step\":11,\"a\":1e999}\n{\"step\":12,\"x\":1}\n{\"step\":13,\"a\":9"
        );
        let arr = |step: &str, key: &str, shape: &str, b64: &str, extra: &str| format!("{{\"step\":{step},\"key\":{key},\"shape\":{shape},\"b64\":{b64}{extra}}}\n");
        let arrays = [
            arr("1", "\"k\"", "[2]", "\"AACAPwAAAEA=\"", ",\"t\":2.5,\"kind\":\"tensor\""),
            arr("2", "\"k\"", "[2]", "\"AACAPwAAAEA=\"", ",\"kind\":5,\"t\":\"x\""),
            arr("3", "\"h\"", "[2]", "\"AACAPwAAAEA=\"", ",\"kind\":\"histogram\",\"edges\":[1,2,\"x\"]"),
            arr("4", "\"p\"", "[2]", "\"AACAPwAAAEA=\"", ",\"labels_b64\":\"AACAPwAAAEA=\""),
            arr("5", "\"p\"", "[2]", "\"AACAPwAAAEA=\"", ",\"labels_b64\":5,\"edges\":5"),
            arr("6", "\"k\"", "[3]", "\"AACAPwAAAEA=\"", ""),
            arr("7", "\"k\"", "[2.0]", "\"AACAPwAAAEA=\"", ""),
            arr("8", "5", "[2]", "\"AACAPwAAAEA=\"", ""),
            arr("-1", "\"k\"", "[2]", "\"AACAPwAAAEA=\"", ""),
            arr("9", "\"k\"", "[2]", "\"%%%\"", ""),
            arr("10", "\"k\"", "[2]", "5", ""),
            arr("11", "\"k\"", "\"2\"", "\"AACAPwAAAEA=\"", ""),
            arr("12", "\"k\\n\"", "[]", "\"\"", ""),
            "[1]\nnot json\n{\"step\":13,\"key\":\"k\",\"shape\":[1],\"b64\":\"AAAA".to_string(),
        ]
        .concat();
        let events = concat!(
            "{\"step\":1,\"text\":\"a\",\"t\":1}\n{\"step\":2,\"text\":5}\n{\"step\":2}\n{\"text\":\"x\"}\n{\"step\":3,\"text\":\"esc\\\"aped \\u00e9\\n\"}\n",
            "{\"step\":4,\"text\":\"b\",\"t\":\"x\"}\n[1]\n{\"step\":5,\"text\":\"c\"}\n{\"step\":6,\"text\":\"torn"
        );
        let d = dir_with("agree", metrics, &arrays, events);
        let (m, a, e) = (std::fs::metadata(d.join("metrics.jsonl")).unwrap().len(), std::fs::metadata(d.join("arrays.jsonl")).unwrap().len(), std::fs::metadata(d.join("events.jsonl")).unwrap().len());
        for limits in [None, Some([m, a, e]), Some([m / 2, a / 3, e / 2]), Some([7, 7, 7]), Some([0, 0, 0])] {
            same(&reference(&d, limits), &read_run_parts(&d, limits, &Parts::all()).unwrap(), &format!("{limits:?}"));
        }
        let w = written("agree");
        same(&reference(&w, None), &read_run_parts(&w, None, &Parts::all()).unwrap(), "written");
    }

    #[test]
    fn parts_load_only_what_was_asked() {
        let d = written("parts");
        let all = read_run_parts(&d, None, &Parts::all()).unwrap();
        assert_eq!((all.metrics.len(), all.arrays.len(), all.events.len()), (30, 5, 30));

        // none: config only, no file is touched (a missing file would not tell, a bad one would)
        let none = read_run_parts(&d, None, &Parts::none()).unwrap();
        assert!((none.metrics.is_empty(), none.arrays.is_empty(), none.events.is_empty()) == (true, true, true));
        assert_eq!(none.config["name"], "w");

        // keys: the others are not in the rows
        let k = read_run_parts(&d, None, &Parts::metrics(["acc".to_string(), "nope".to_string()])).unwrap();
        assert_eq!(k.metrics.len(), 30);
        assert!(k.metrics.iter().all(|r| r.values.keys().map(String::as_str).eq(["acc"])));
        assert_eq!(k.series("acc"), all.series("acc"));
        assert!(k.arrays.is_empty() && k.events.is_empty());

        // events: the newest n, in order
        let e = read_run_parts(&d, None, &Parts::events(3)).unwrap();
        assert_eq!(e.events.iter().map(|e| e.step).collect::<Vec<_>>(), [27, 28, 29]);
        assert_eq!(read_run_parts(&d, None, &Parts::events(0)).unwrap().events.len(), 0);
        assert_eq!(read_run_parts(&d, None, &Parts::events(1000)).unwrap().events.len(), 30);

        // arrays: metadata has no data; one key has its data and only that key
        let meta = read_run_parts(&d, None, &Parts { arrays: ArraySel::Meta, ..Parts::none() }).unwrap();
        assert_eq!(meta.arrays.len(), 5);
        assert!(meta.arrays.iter().all(|a| a.data.is_empty() && a.edges.is_none() && a.labels.is_none()));
        assert_eq!(meta.arrays.iter().map(|a| (a.key.as_str(), a.step, a.shape.clone(), a.kind.as_str())).collect::<Vec<_>>()[0], ("t", 3, vec![2, 2], "tensor"));
        let one = read_run_parts(&d, None, &Parts { arrays: ArraySel::key("t"), ..Parts::none() }).unwrap();
        assert_eq!(one.arrays.iter().map(|a| a.step).collect::<Vec<_>>(), [3, 7]);
        assert_eq!(one.arrays[1].data, [5.0, 6.0, 7.0, 8.0]);
        let stepped = read_run_parts(&d, None, &Parts { arrays: ArraySel::Key { key: "t".into(), steps: Some([7].into()) }, ..Parts::none() }).unwrap();
        assert_eq!(stepped.arrays.len(), 1);
        assert_eq!(stepped.arrays[0].step, 7);
        let h = read_run_parts(&d, None, &Parts { arrays: ArraySel::key("h"), ..Parts::none() }).unwrap();
        assert_eq!(h.arrays[0].edges.as_ref().map(Vec::len), Some(4));
    }

    #[test]
    fn an_overlong_line_is_dropped_not_buffered() {
        let big = format!("{{\"step\":1,\"x\":1,\"pad\":\"{}\"}}\n", "a".repeat(MAX_LINE_BYTES));
        let d = dir_with("long", &format!("{{\"step\":0,\"x\":1}}\n{big}{{\"step\":2,\"x\":1}}\n"), "", "");
        let rd = read_run_parts(&d, None, &Parts::all()).unwrap();
        assert_eq!(rd.metrics.iter().map(|r| r.step).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(rd.skipped, 1);
    }

    #[test]
    fn samples_window_matches_samples_json() {
        let root = std::env::temp_dir().join(format!("modgrad-obs-parts-s-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut r = Run::init(&root, "p", "s", &json!({})).unwrap();
        for s in [0u64, 10, 20, 30] {
            for k in ["train", "eval"] {
                r.log_sample(s, &crate::Sample { key: k.into(), prompt: "p".into(), completion: format!("{k} {s}"), reward: Some(1.0), ..Default::default() }).unwrap();
            }
        }
        let dir = r.dir().to_path_buf();
        let _ = std::fs::OpenOptions::new().append(true).open(dir.join(crate::SAMPLES_FILE)).map(|mut f| std::io::Write::write_all(&mut f, b"junk\n{\"nostep\":1}\n[1]\n{\"step\":40")).unwrap();
        let all = crate::read_samples(&dir).unwrap();
        for (range, key, limit) in [(0..u64::MAX, None, 5000), (10..30, Some("eval"), 1), (0..u64::MAX, Some("train"), 3), (5..6, None, 10), (0..u64::MAX, None, 0)] {
            let got: Value = serde_json::from_slice(&samples_window(&dir.join(crate::SAMPLES_FILE), range.clone(), key, limit).unwrap()).unwrap();
            assert_eq!(got, crate::export::samples_json(&all, range, key, limit));
        }
        assert_eq!(crate::count_samples(&dir), 11);
    }
}
