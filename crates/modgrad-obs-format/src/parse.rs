//! Selective, typed parsing of one JSONL line (review r12), shared by the
//! native reader, the server and the wasm dashboard (design
//! `obs-client-side.md` invariant 4: one parser).
//!
//! The reader used to parse every line into a `serde_json::Value` and then
//! into one `String` per cell: 12 to 20 times the bytes on disk. Here a line
//! is parsed with typed serde visitors: a value the caller did not ask for
//! is skipped without being allocated, so memory is the caller's selection
//! plus one line.
//!
//! Invariants:
//!
//! * A line that does not parse, or lacks what its stream requires (`step`
//!   for a metric row; `step`, `key`, `shape` and a valid `b64` for an
//!   array; `step` and `text` for an event), is skipped and counted.
//!   Blank lines are ignored. Invalid UTF-8 is replaced, not refused.
//! * A final segment without its newline is skipped and counted
//!   ([`ChunkScanner::finish`]); a line over the cap is consumed unkept and
//!   counted ([`crate::split`]).
//! * Nothing is retained between lines except the splitter's carry and one
//!   reusable decode buffer.
//!
//! [`ChunkScanner`] is the streaming entry point: feed it byte chunks (a
//! file read in 64 KiB pieces, or HTTP ranges) and it calls back per record.

use crate::split::{LineSplitter, Piece};
use crate::{ArrayRecord, B64, shape_len};
use alloc::borrow::{Cow, ToOwned};
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use base64::Engine;
use core::fmt;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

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
    Keys(BTreeSet<String>),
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
    Key { key: String, steps: Option<BTreeSet<u64>> },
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

/// Little-endian f32s of `b`; a trailing partial word is ignored.
pub fn f32s(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Parse one array line. `want(key, step)` decides before any decoding
/// whether the line is wanted (an unwanted well-formed line counts as good);
/// `data` whether its values are decoded and handed over. Returns whether
/// the line was good.
pub fn parse_array_line(line: &str, scratch: &mut Vec<u8>, want: impl Fn(&str, u64) -> bool, data: bool, f: impl FnOnce(&ArrayView)) -> bool {
    if !line.trim_start().starts_with('{') {
        return false;
    }
    let Ok(a) = serde_json::from_str::<ArrayLine>(line) else { return false };
    let (Some(step), Some(key), Some(shape), Some(b64)) = (a.step.and_then(Scalar::as_u64), a.key.0, a.shape, a.b64.0) else { return false };
    // a line of another key or step is not examined (and cannot be counted as bad)
    if !want(&key, step) {
        return true;
    }
    // a stored record over the dimension cap is dropped (review r13)
    if shape.len() > crate::MAX_SHAPE_DIMS {
        return false;
    }
    let shape: Vec<usize> = shape.into_iter().map(|u| u as usize).collect();
    scratch.clear();
    if B64.decode_vec(b64.as_bytes(), scratch).is_err() || scratch.len() % 4 != 0 || shape_len(&shape) != Some(scratch.len() / 4) {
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

/// Parse one event line to `f(step, t, text)`; whether it was good.
pub fn parse_event_line(line: &str, f: impl FnOnce(u64, f64, &str)) -> bool {
    if !line.trim_start().starts_with('{') {
        return false;
    }
    let Ok(e) = serde_json::from_str::<EventLine>(line) else { return false };
    match (e.step.and_then(Scalar::as_u64), e.text.0) {
        // a stored event over the text cap is dropped (review r13)
        (Some(_), Some(text)) if text.len() > crate::MAX_EVENT_TEXT => false,
        (Some(step), Some(text)) => {
            f(step, e.t.map_or(f64::NAN, Scalar::num), &text);
            true
        }
        _ => false,
    }
}

// ----------------------------------------------------------------- samples

#[derive(Deserialize)]
struct SampleHead<'a> {
    #[serde(default)]
    step: Option<Scalar>,
    #[serde(borrow, default)]
    key: Str<'a>,
}

/// The `step` and `key` of one sample line, without parsing the rest (the
/// prompt and completion are skipped unallocated). `None` when the line is
/// not an object; `step` is `None` when absent or not a non-negative integer.
pub fn parse_sample_head(line: &str) -> Option<(Option<u64>, Option<String>)> {
    if !line.trim_start().starts_with('{') || !sample_meta_ok(line) {
        return None;
    }
    let h = serde_json::from_str::<SampleHead>(line).ok()?;
    Some((h.step.and_then(Scalar::as_u64), h.key.0.map(|k| k.to_string())))
}

/// Whether a sample line's top-level `meta` value is within
/// [`crate::MAX_SAMPLE_META_BYTES`] and [`crate::MAX_META_DEPTH`] (review r13). A byte scan, no
/// parse and no allocation, so a stored line over the limits is dropped without being built.
/// Lines without a `meta` pass.
pub fn sample_meta_ok(line: &str) -> bool {
    let b = line.as_bytes();
    let (mut i, mut depth, mut in_str, mut esc) = (0usize, 0usize, false, false);
    let (mut key_start, mut want_value) = (0usize, false);
    // (start byte of the meta value, depth at its start, deepest level seen inside it)
    let mut meta: Option<(usize, usize, usize)> = None;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
                if depth == 1 && meta.is_none() {
                    let mut j = i + 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < b.len() && b[j] == b':' && &b[key_start..i] == b"meta" {
                        want_value = true;
                        i = j;
                    }
                }
            }
        } else {
            match c {
                b'"' => {
                    in_str = true;
                    key_start = i + 1;
                    if want_value {
                        meta = Some((i, depth, depth));
                        want_value = false;
                    }
                }
                b'{' | b'[' => {
                    if want_value {
                        meta = Some((i, depth, depth));
                        want_value = false;
                    }
                    depth += 1;
                    if let Some((_, base, deepest)) = meta.as_mut() {
                        *deepest = (*deepest).max(depth);
                        if depth - *base > crate::MAX_META_DEPTH {
                            return false;
                        }
                    }
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if let Some((start, base, _)) = meta {
                        if depth == base {
                            return i + 1 - start <= crate::MAX_SAMPLE_META_BYTES;
                        }
                    }
                }
                b',' if depth == 1 => {
                    if let Some((start, _, _)) = meta {
                        return i - start <= crate::MAX_SAMPLE_META_BYTES;
                    }
                }
                b' ' | b'\t' | b'\n' | b'\r' => {}
                _ => {
                    if want_value {
                        meta = Some((i, depth, depth));
                        want_value = false;
                    }
                }
            }
        }
        i += 1;
    }
    true
}

// ---------------------------------------------------------- chunk scanner

/// A [`LineSplitter`] plus a skipped-line count and a decode buffer: the
/// streaming reader. Feed chunks in file order; call [`finish`] at the end
/// of a snapshot to count a torn tail. One scanner reads one stream (a
/// scanner's methods may be mixed, but a stream has one record type).
///
/// [`finish`]: ChunkScanner::finish
#[derive(Debug, Clone)]
pub struct ChunkScanner {
    split: LineSplitter,
    scratch: Vec<u8>,
    /// Lines skipped so far: unparsable, overlong, or (after `finish`) torn.
    pub skipped: usize,
}

impl Default for ChunkScanner {
    fn default() -> Self {
        Self::new(MAX_LINE_BYTES)
    }
}

impl ChunkScanner {
    pub fn new(max_line: usize) -> Self {
        ChunkScanner { split: LineSplitter::new(max_line), scratch: Vec::new(), skipped: 0 }
    }

    /// Bytes of an unfinished line being carried.
    pub fn pending(&self) -> usize {
        self.split.pending()
    }

    /// End of input: a carried unfinished line is a torn tail and is
    /// counted as skipped. Returns the total skipped count. The scanner may
    /// be reused afterwards (it starts a fresh line).
    pub fn finish(&mut self) -> usize {
        if self.split.finish() {
            self.skipped += 1;
        }
        self.skipped
    }

    /// Every non-blank line of `chunk` as text; `f` says whether it was good.
    pub fn lines(&mut self, chunk: &[u8], mut f: impl FnMut(&str) -> bool) {
        let skipped = &mut self.skipped;
        self.split.feed(chunk, |p| match p {
            Piece::Overlong => *skipped += 1,
            Piece::Line(b) => {
                let text = String::from_utf8_lossy(b);
                if text.trim().is_empty() {
                    return;
                }
                if !f(&text) {
                    *skipped += 1;
                }
            }
        });
    }

    /// History rows to `on_row(step, t, cells)`; `cells` are the numeric (or
    /// null) values of the selected keys, borrowed from the line.
    pub fn metrics(&mut self, chunk: &[u8], sel: &MetricSel, mut on_row: impl FnMut(u64, f64, &[(Cow<'_, str>, f64)])) {
        if matches!(sel, MetricSel::None) {
            return;
        }
        self.lines(chunk, |line| match parse_row(line, sel) {
            Some(Row { step: Some(s), t, cells }) => {
                on_row(s, t, &cells);
                true
            }
            _ => false,
        });
    }

    /// Valid array records `want(key, step)` selects; with `data` their
    /// values are decoded into the view.
    pub fn array_views(&mut self, chunk: &[u8], want: impl Fn(&str, u64) -> bool, data: bool, mut f: impl FnMut(&ArrayView)) {
        let scratch = &mut self.scratch;
        let skipped = &mut self.skipped;
        self.split.feed(chunk, |p| match p {
            Piece::Overlong => *skipped += 1,
            Piece::Line(b) => {
                let text = String::from_utf8_lossy(b);
                if text.trim().is_empty() {
                    return;
                }
                if !parse_array_line(&text, scratch, &want, data, |v| f(v)) {
                    *skipped += 1;
                }
            }
        });
    }

    /// The array records `sel` selects as owned records; [`ArraySel::Meta`]
    /// yields records with empty `data`.
    pub fn arrays(&mut self, chunk: &[u8], sel: &ArraySel, mut on_record: impl FnMut(ArrayRecord)) {
        let (data, key, steps) = match sel {
            ArraySel::None => return,
            ArraySel::Meta => (false, None, None),
            ArraySel::Key { key, steps } => (true, Some(key.as_str()), steps.as_ref()),
            ArraySel::All => (true, None, None),
        };
        self.array_views(chunk, |k, s| key.is_none_or(|w| w == k) && steps.is_none_or(|st| st.contains(&s)), data, |v| {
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
        });
    }

    /// Valid events to `f(step, t, text)`.
    pub fn events(&mut self, chunk: &[u8], mut f: impl FnMut(u64, f64, &str)) {
        self.lines(chunk, |line| parse_event_line(line, |s, t, x| f(s, t, x)));
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use alloc::{format, vec, vec::Vec};

    #[test]
    fn sample_meta_bounds_are_checked_without_parsing() {
        assert!(sample_meta_ok(r#"{"step":1,"prompt":"meta","meta":{"a":[1,2]},"completion":"x"}"#));
        assert!(sample_meta_ok(r#"{"step":1,"completion":"x"}"#));
        let zeros = format!(r#"{{"step":1,"meta":[{}],"completion":"x"}}"#, vec!["0"; 40_000].join(","));
        assert!(!sample_meta_ok(&zeros), "80 KB of meta");
        let deep = format!(r#"{{"step":1,"meta":{}1{},"completion":"x"}}"#, "[".repeat(20), "]".repeat(20));
        assert!(!sample_meta_ok(&deep), "20 levels");
        let ok = format!(r#"{{"step":1,"meta":{}1{}}}"#, "[".repeat(15), "]".repeat(15));
        assert!(sample_meta_ok(&ok));
        assert!(parse_sample_head(&zeros).is_none());
    }

    #[test]
    fn a_stored_event_or_array_over_its_cap_is_dropped() {
        let big = "a".repeat(crate::MAX_EVENT_TEXT + 1);
        assert!(!parse_event_line(&format!(r#"{{"step":1,"text":"{big}"}}"#), |_, _, _| {}));
        assert!(parse_event_line(r#"{"step":1,"text":"ok"}"#, |_, _, _| {}));
        let dims = vec!["1"; 9].join(",");
        let line = format!(r#"{{"step":1,"key":"k","kind":"tensor","shape":[{dims}],"dtype":"f32le","b64":"AAAAAA=="}}"#);
        assert!(!parse_array_line(&line, &mut Vec::new(), |_, _| true, true, |_| {}));
        let line = line.replace(&dims, &vec!["1"; 8].join(","));
        assert!(parse_array_line(&line, &mut Vec::new(), |_, _| true, true, |_| {}));
    }
}
