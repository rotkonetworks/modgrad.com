//! Selective, streaming readers for a run's JSONL files (review r12).
//!
//! The reader used to load every file whole, parse each line into a
//! `serde_json::Value` and then into one `String` per cell: 12 to 20 times
//! the bytes on disk, for every request, whatever the request needed (a
//! `history?keys=k1` on a 47 MB run cost 580 MB; `/events` on a 70 MB run
//! killed a 700 MB process). This module reads one line at a time through a
//! reused buffer and parses it with typed serde visitors: a value the caller
//! did not ask for is skipped without being allocated, so memory is the
//! caller's selection plus one line.
//!
//! Invariants, kept from [`crate::read_jsonl_limited`]:
//!
//! * `limit` is a committed byte length ([`crate::Run::committed`]); bytes
//!   past it are never read, so a reader sees a consistent snapshot.
//! * A final segment without its newline is skipped and counted.
//! * A line that does not parse, or lacks what its file requires (`step`
//!   for a metric row; `step`, `key`, `shape` and a valid `b64` for an
//!   array; `step` and `text` for an event), is skipped and counted.
//!   Blank lines are ignored. Invalid UTF-8 is replaced, not refused.
//! * A line longer than [`MAX_LINE_BYTES`] is consumed without being kept
//!   and counted as skipped, so one hostile line cannot grow the buffer.
//!
//! [`scan_metrics`], [`scan_arrays`], [`scan_array_meta`] and
//! [`scan_events`] hand each record to a callback (nothing is retained);
//! [`read_run_parts`] collects them into a [`RunData`] for the callers that
//! want one, loading only the [`Parts`] asked for.

use crate::{ArrayRecord, B64, EventRecord, MetricRow, RunData, shape_len};
use base64::Engine;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::ops::Range;
use std::path::Path;

/// Longest line any reader keeps (review r12). The largest legal record is
/// an array of [`crate::MAX_ARRAY_ELEMS`] f32 with labels, about 3 MB as
/// base64; events and samples are far smaller.
pub const MAX_LINE_BYTES: usize = 16 << 20;

/// Which metric keys to load.
#[derive(Debug, Clone, Default)]
pub enum MetricSel {
    None,
    #[default]
    All,
    /// Only these keys; any other key on a line is skipped unallocated.
    Keys(HashSet<String>),
}

/// Which array records to load.
#[derive(Debug, Clone, Default)]
pub enum ArraySel {
    None,
    /// Key, kind, step, shape of every record; no data and no labels or
    /// edges. The record is still checked (the base64 must decode to the
    /// shape's size) into a reused scratch buffer, so the skipped count is
    /// the same as a full read's, but nothing is kept.
    Meta,
    /// The records of one key, with data; `steps` (when given) keeps only
    /// those steps, the others are not decoded.
    Key { key: String, steps: Option<HashSet<u64>> },
    #[default]
    All,
}

impl ArraySel {
    pub fn key(key: impl Into<String>) -> ArraySel {
        ArraySel::Key { key: key.into(), steps: None }
    }
}

/// Which events to load.
#[derive(Debug, Clone, Copy, Default)]
pub enum EventSel {
    None,
    /// The newest `n`, in file order.
    Last(usize),
    #[default]
    All,
}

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

// ------------------------------------------------------------- line reader

enum Line {
    Eof,
    /// A newline-terminated line, now in the buffer.
    Complete,
    /// A final segment without its newline, now in the buffer.
    Partial,
    /// Longer than the cap: consumed, not kept.
    Overlong,
    /// Overlong and unterminated.
    OverlongPartial,
}

fn read_line(r: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<Line> {
    buf.clear();
    let (mut any, mut over) = (false, false);
    loop {
        let avail = r.fill_buf()?;
        if avail.is_empty() {
            return Ok(match (any, over) {
                (false, _) => Line::Eof,
                (true, false) => Line::Partial,
                (true, true) => Line::OverlongPartial,
            });
        }
        any = true;
        let (take, done) = match avail.iter().position(|&b| b == b'\n') {
            Some(i) => (i, true),
            None => (avail.len(), false),
        };
        if !over {
            if buf.len() + take > MAX_LINE_BYTES {
                over = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&avail[..take]);
            }
        }
        r.consume(take + usize::from(done));
        if done {
            return Ok(if over { Line::Overlong } else { Line::Complete });
        }
    }
}

/// Call `f` with each complete, non-blank line of `path` (at most `limit`
/// bytes of it); `f` says whether the line was good. Returns the number of
/// skipped lines. A missing file has no lines.
fn each_line(path: &Path, limit: Option<u64>, mut f: impl FnMut(&str) -> bool) -> io::Result<usize> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut r = BufReader::with_capacity(64 << 10, file.take(limit.unwrap_or(u64::MAX)));
    let (mut buf, mut skipped) = (Vec::new(), 0);
    loop {
        match read_line(&mut r, &mut buf)? {
            Line::Eof => return Ok(skipped),
            Line::Partial | Line::Overlong | Line::OverlongPartial => skipped += 1,
            Line::Complete => {
                let text = String::from_utf8_lossy(&buf);
                if text.trim().is_empty() {
                    continue;
                }
                if !f(&text) {
                    skipped += 1;
                }
            }
        }
    }
}

// ----------------------------------------------------- lenient value types

/// A JSON scalar read without allocating; anything else is `Other` (and
/// consumed).
#[derive(Debug, Clone, Copy)]
enum Scalar {
    U(u64),
    I(i64),
    F(f64),
    Null,
    Other,
}

impl Scalar {
    fn as_u64(self) -> Option<u64> {
        match self {
            Scalar::U(u) => Some(u),
            Scalar::I(i) => u64::try_from(i).ok(),
            _ => None,
        }
    }
    /// `Some` for a number or null (null = NaN), as the old reader's
    /// `is_number() || is_null()`.
    fn cell(self) -> Option<f64> {
        match self {
            Scalar::U(u) => Some(u as f64),
            Scalar::I(i) => Some(i as f64),
            Scalar::F(f) => Some(f),
            Scalar::Null => Some(f64::NAN),
            Scalar::Other => None,
        }
    }
    /// A number, else NaN (the old `num`).
    fn num(self) -> f64 {
        match self {
            Scalar::Null | Scalar::Other => f64::NAN,
            s => s.cell().unwrap_or(f64::NAN),
        }
    }
}

struct ScalarV;
impl<'de> Visitor<'de> for ScalarV {
    type Value = Scalar;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_u64<E>(self, v: u64) -> Result<Scalar, E> {
        Ok(Scalar::U(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Scalar, E> {
        Ok(Scalar::I(v))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Scalar, E> {
        Ok(Scalar::F(v))
    }
    fn visit_unit<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Null)
    }
    fn visit_none<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Null)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Scalar, E> {
        Ok(Scalar::Other)
    }
    fn visit_str<E>(self, _: &str) -> Result<Scalar, E> {
        Ok(Scalar::Other)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Scalar, A::Error> {
        while a.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Scalar::Other)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Scalar, A::Error> {
        while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Scalar::Other)
    }
}
impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Scalar, D::Error> {
        d.deserialize_any(ScalarV)
    }
}

/// A string if the value is one (borrowed from the line when it has no
/// escapes), else `None`; never an error.
#[derive(Debug, Default)]
struct Str<'a>(Option<Cow<'a, str>>);

struct StrV;
impl<'de> Visitor<'de> for StrV {
    type Value = Str<'de>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Str<'de>, E> {
        Ok(Str(Some(Cow::Borrowed(v))))
    }
    fn visit_str<E>(self, v: &str) -> Result<Str<'de>, E> {
        Ok(Str(Some(Cow::Owned(v.to_owned()))))
    }
    fn visit_string<E>(self, v: String) -> Result<Str<'de>, E> {
        Ok(Str(Some(Cow::Owned(v))))
    }
    fn visit_u64<E>(self, _: u64) -> Result<Str<'de>, E> {
        Ok(Str(None))
    }
    fn visit_i64<E>(self, _: i64) -> Result<Str<'de>, E> {
        Ok(Str(None))
    }
    fn visit_f64<E>(self, _: f64) -> Result<Str<'de>, E> {
        Ok(Str(None))
    }
    fn visit_bool<E>(self, _: bool) -> Result<Str<'de>, E> {
        Ok(Str(None))
    }
    fn visit_unit<E>(self) -> Result<Str<'de>, E> {
        Ok(Str(None))
    }
    fn visit_none<E>(self) -> Result<Str<'de>, E> {
        Ok(Str(None))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Str<'de>, A::Error> {
        while a.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Str(None))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Str<'de>, A::Error> {
        while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Str(None))
    }
}
impl<'de: 'a, 'a> Deserialize<'de> for Str<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Str<'a>, D::Error> {
        d.deserialize_any(StrV)
    }
}

/// Histogram edges: an array of numbers (a non-number is NaN), else `None`.
#[derive(Debug, Default)]
struct Edges(Option<Vec<f64>>);

struct EdgesV;
impl<'de> Visitor<'de> for EdgesV {
    type Value = Edges;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Edges, A::Error> {
        let mut v = Vec::new();
        while let Some(s) = a.next_element::<Scalar>()? {
            v.push(s.num());
        }
        Ok(Edges(Some(v)))
    }
    fn visit_u64<E>(self, _: u64) -> Result<Edges, E> {
        Ok(Edges(None))
    }
    fn visit_i64<E>(self, _: i64) -> Result<Edges, E> {
        Ok(Edges(None))
    }
    fn visit_f64<E>(self, _: f64) -> Result<Edges, E> {
        Ok(Edges(None))
    }
    fn visit_bool<E>(self, _: bool) -> Result<Edges, E> {
        Ok(Edges(None))
    }
    fn visit_str<E>(self, _: &str) -> Result<Edges, E> {
        Ok(Edges(None))
    }
    fn visit_unit<E>(self) -> Result<Edges, E> {
        Ok(Edges(None))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Edges, A::Error> {
        while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Edges(None))
    }
}
impl<'de> Deserialize<'de> for Edges {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Edges, D::Error> {
        d.deserialize_any(EdgesV)
    }
}

/// An object key, borrowed from the line unless it had escapes.
struct Key<'a>(Cow<'a, str>);
struct KeyV;
impl<'de> Visitor<'de> for KeyV {
    type Value = Key<'de>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a string key")
    }
    fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Key<'de>, E> {
        Ok(Key(Cow::Borrowed(v)))
    }
    fn visit_str<E>(self, v: &str) -> Result<Key<'de>, E> {
        Ok(Key(Cow::Owned(v.to_owned())))
    }
    fn visit_string<E>(self, v: String) -> Result<Key<'de>, E> {
        Ok(Key(Cow::Owned(v)))
    }
}
impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Key<'de>, D::Error> {
        d.deserialize_str(KeyV)
    }
}

// ----------------------------------------------------------------- metrics

/// One parsed history line: `step` (None = the line is not a row), `t`, and
/// the selected `(key, value)` cells (null = NaN; strings and nested values
/// are not cells). A key repeated on a line appears repeatedly; the last wins.
struct Row<'a> {
    step: Option<u64>,
    t: f64,
    cells: Vec<(Cow<'a, str>, f64)>,
}

struct RowSeed<'s>(&'s MetricSel);
impl<'de, 's> DeserializeSeed<'de> for RowSeed<'s> {
    type Value = Row<'de>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Row<'de>, D::Error> {
        d.deserialize_map(RowV(self.0))
    }
}

struct RowV<'s>(&'s MetricSel);
impl<'de, 's> Visitor<'de> for RowV<'s> {
    type Value = Row<'de>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a history row object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Row<'de>, A::Error> {
        let mut row = Row { step: None, t: f64::NAN, cells: Vec::new() };
        while let Some(Key(k)) = m.next_key::<Key>()? {
            match &*k {
                "step" => row.step = m.next_value::<Scalar>()?.as_u64(),
                "t" => row.t = m.next_value::<Scalar>()?.num(),
                _ => {
                    let wanted = match self.0 {
                        MetricSel::All => true,
                        MetricSel::Keys(set) => set.contains(&*k),
                        MetricSel::None => false,
                    };
                    if wanted {
                        if let Some(v) = m.next_value::<Scalar>()?.cell() {
                            row.cells.push((k, v));
                        }
                    } else {
                        m.next_value::<IgnoredAny>()?;
                    }
                }
            }
        }
        Ok(row)
    }
}

fn parse_row<'a>(line: &'a str, sel: &MetricSel) -> Option<Row<'a>> {
    let mut de = serde_json::Deserializer::from_str(line);
    let row = RowSeed(sel).deserialize(&mut de).ok()?;
    de.end().ok()?;
    row.step.map(|_| row)
}

/// Stream `path`'s history rows to `on_row(step, t, cells)`; `cells` are the
/// numeric (or null) values of the selected keys, borrowed from a reused
/// line buffer. Returns the skipped-line count. Nothing is retained.
pub fn scan_metrics(path: &Path, limit: Option<u64>, sel: &MetricSel, mut on_row: impl FnMut(u64, f64, &[(Cow<'_, str>, f64)])) -> io::Result<usize> {
    if matches!(sel, MetricSel::None) {
        return Ok(0);
    }
    each_line(path, limit, |line| match parse_row(line, sel) {
        Some(Row { step: Some(s), t, cells }) => {
            on_row(s, t, &cells);
            true
        }
        _ => false,
    })
}

// ------------------------------------------------------------------ arrays

#[derive(Deserialize)]
struct ArrayLine<'a> {
    #[serde(default)]
    step: Option<Scalar>,
    #[serde(default)]
    t: Option<Scalar>,
    #[serde(borrow, default)]
    key: Str<'a>,
    #[serde(borrow, default)]
    kind: Str<'a>,
    #[serde(default)]
    shape: Option<Vec<u64>>,
    #[serde(borrow, default)]
    b64: Str<'a>,
    #[serde(borrow, default)]
    labels_b64: Str<'a>,
    #[serde(default)]
    edges: Edges,
}

/// One valid array record as the scanner sees it. `bytes` (the decoded
/// little-endian f32s) is borrowed from a scratch buffer and present only
/// when the scan decodes data.
pub struct ArrayView<'a> {
    pub step: u64,
    pub t: f64,
    pub key: &'a str,
    /// `"tensor"` when the line has no (string) kind.
    pub kind: &'a str,
    pub shape: Vec<usize>,
    pub bytes: Option<&'a [u8]>,
    pub edges: Option<Vec<f64>>,
    pub labels: Option<Vec<f32>>,
}

fn f32s(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Core of the array scans: `want(key, step)` decides before any decoding
/// whether a line is wanted at all; `data` whether its values are kept.
fn scan_array_lines(path: &Path, limit: Option<u64>, want: impl Fn(&str, u64) -> bool, data: bool, mut f: impl FnMut(&ArrayView)) -> io::Result<usize> {
    let mut scratch: Vec<u8> = Vec::new();
    each_line(path, limit, |line| {
        if !line.trim_start().starts_with('{') {
            return false;
        }
        let Ok(a) = serde_json::from_str::<ArrayLine>(line) else { return false };
        let (Some(step), Some(key), Some(shape), Some(b64)) = (a.step.and_then(Scalar::as_u64), a.key.0, a.shape, a.b64.0) else { return false };
        // a line of another key or step is not examined (and cannot be counted as bad)
        if !want(&key, step) {
            return true;
        }
        let shape: Vec<usize> = shape.into_iter().map(|u| u as usize).collect();
        scratch.clear();
        if B64.decode_vec(b64.as_bytes(), &mut scratch).is_err() || scratch.len() % 4 != 0 || shape_len(&shape) != Some(scratch.len() / 4) {
            return false;
        }
        let kind = a.kind.0.as_deref().unwrap_or("tensor");
        f(&ArrayView {
            step,
            t: a.t.map_or(f64::NAN, Scalar::num),
            key: &key,
            kind,
            shape,
            bytes: data.then_some(&scratch[..]),
            edges: if data { a.edges.0 } else { None },
            labels: if data { a.labels_b64.0.as_deref().and_then(crate::decode_f32) } else { None },
        });
        true
    })
}

/// Stream the array records `sel` selects, with data, as owned records.
/// `ArraySel::Meta` yields records with empty `data`.
pub fn scan_arrays(path: &Path, limit: Option<u64>, sel: &ArraySel, mut on_record: impl FnMut(ArrayRecord)) -> io::Result<usize> {
    let (data, key, steps) = match sel {
        ArraySel::None => return Ok(0),
        ArraySel::Meta => (false, None, None),
        ArraySel::Key { key, steps } => (true, Some(key.as_str()), steps.as_ref()),
        ArraySel::All => (true, None, None),
    };
    scan_array_lines(path, limit, |k, s| key.is_none_or(|w| w == k) && steps.is_none_or(|st| st.contains(&s)), data, |v| {
        on_record(ArrayRecord {
            step: v.step,
            t: v.t,
            key: v.key.to_string(),
            shape: v.shape.clone(),
            data: v.bytes.map(f32s).unwrap_or_default(),
            kind: v.kind.to_string(),
            edges: v.edges.clone(),
            labels: v.labels.clone(),
        })
    })
}

/// Stream every valid array record without keeping or decoding its values
/// (validated into a scratch buffer): what an index entry needs.
pub fn scan_array_meta(path: &Path, limit: Option<u64>, f: impl FnMut(&ArrayView)) -> io::Result<usize> {
    scan_array_lines(path, limit, |_, _| true, false, f)
}

// ------------------------------------------------------------------ events

#[derive(Deserialize)]
struct EventLine<'a> {
    #[serde(default)]
    step: Option<Scalar>,
    #[serde(default)]
    t: Option<Scalar>,
    #[serde(borrow, default)]
    text: Str<'a>,
}

/// Stream every valid event to `f(step, t, text)`.
pub fn scan_events(path: &Path, limit: Option<u64>, mut f: impl FnMut(u64, f64, &str)) -> io::Result<usize> {
    each_line(path, limit, |line| {
        if !line.trim_start().starts_with('{') {
            return false;
        }
        let Ok(e) = serde_json::from_str::<EventLine>(line) else { return false };
        match (e.step.and_then(Scalar::as_u64), e.text.0) {
            (Some(step), Some(text)) => {
                f(step, e.t.map_or(f64::NAN, Scalar::num), &text);
                true
            }
            _ => false,
        }
    })
}

// ----------------------------------------------------------------- samples

#[derive(Deserialize)]
struct SampleHead<'a> {
    #[serde(default)]
    step: Option<Scalar>,
    #[serde(borrow, default)]
    key: Str<'a>,
}

/// Most bytes of sample lines [`samples_window`] keeps for the window.
pub const MAX_SAMPLE_WINDOW_BYTES: usize = 64 << 20;

/// [`crate::export::samples_json`] over `path` without loading it: every
/// line is read once for `steps`, `keys` and `n`, and only the newest
/// `limit` matching lines (at most [`MAX_SAMPLE_WINDOW_BYTES`] of them) are
/// kept and parsed (review r12).
pub fn samples_window(path: &Path, range: Range<u64>, key: Option<&str>, limit: usize) -> io::Result<Value> {
    let (mut steps, mut keys) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::<String>::new());
    let (mut n, mut kept_bytes) = (0usize, 0usize);
    let mut keep: VecDeque<String> = VecDeque::new();
    each_line(path, None, |line| {
        if !line.trim_start().starts_with('{') {
            return false;
        }
        let Ok(h) = serde_json::from_str::<SampleHead>(line) else { return false };
        n += 1;
        let step = h.step.and_then(Scalar::as_u64);
        if let Some(s) = step {
            steps.insert(s);
        }
        if let Some(k) = h.key.0.as_deref() {
            if !keys.contains(k) {
                keys.insert(k.to_string());
            }
        }
        if step.is_some_and(|s| range.contains(&s)) && key.is_none_or(|w| h.key.0.as_deref() == Some(w)) && limit > 0 {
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
    })?;
    let samples: Vec<Value> = keep.iter().filter_map(|l| serde_json::from_str(l).ok()).collect();
    Ok(serde_json::json!({ "samples": samples, "steps": steps, "keys": keys, "n": n }))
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
            assert_eq!(samples_window(&dir.join(crate::SAMPLES_FILE), range.clone(), key, limit).unwrap(), crate::export::samples_json(&all, range, key, limit));
        }
        assert_eq!(crate::count_samples(&dir), 11);
    }
}
