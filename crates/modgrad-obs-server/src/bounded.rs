//! Parsing a request body at a cost the server chose, not the sender (review r16, R16-01).
//!
//! The server is one process for every tenant. A JSON tree costs 10-180x its text: a body of
//! 1 MiB of `{"a":1},` rows is 131k objects, ~150 MB once parsed into a [`Value`], and eight of
//! them at once killed a 700 MB process before any token was looked at. Three rules now bound
//! it, none of which depends on the body's length:
//!
//! 1. **Authorise first.** Handlers check the credential, the CSRF/origin and the rate limit from
//!    the headers and the path before they read or parse the body (see `v1::preauth`).
//! 2. **Limits while parsing.** [`parse_limited`] builds the [`Value`] itself, from serde's
//!    visitor, counting as it goes: rows (the top-level array, an NDJSON file, or an array one
//!    level in such as an envelope's `rows`), nodes (every value, containers included), string
//!    length and depth. The first limit passed aborts the parse, so peak memory is a small
//!    multiple of the limits ([`Limits::LOG`]: 65,536 nodes, a few MB), not of the body.
//! 3. **A reservation for what remains.** [`reserve`] takes bytes from a process-wide parse
//!    budget ([`BUDGET`]) in proportion to the body ([`cost`]) for as long as the parsed value
//!    lives, and answers 503 when it cannot within [`WAIT`]: many parses at once wait their turn
//!    instead of adding up.

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::cell::Cell;
use std::fmt;
use std::time::Duration;

/// What one parse may build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Elements of an array at the top level or one level in (a log body's rows, an envelope's
    /// `rows` / `events` / `samples`), and lines of an NDJSON body. The SDK sends at most 256.
    pub rows: usize,
    /// Values in the whole body, containers included.
    pub nodes: usize,
    /// Levels of nesting.
    pub depth: usize,
    /// Bytes of one string or key.
    pub string: usize,
    /// Estimated memory of the tree, in bytes: what the values really cost, not their text. A
    /// `{"a":1}` is 8 bytes of body and ~700 of tree (a `BTreeMap` allocates a leaf of 11 slots), so
    /// the node count alone lets 131k tiny objects through at 90 MB.
    pub bytes: usize,
}

impl Limits {
    /// Native ingest bodies (`log`, `samples`, `finish`, create): the SDK batches 256 rows.
    pub const LOG: Limits = Limits { rows: 4096, nodes: 65_536, depth: crate::quota::MAX_DEPTH, string: 2 << 20, bytes: 12 << 20 };
    /// Boards: one document, no rows, a bigger tree than a log call.
    pub const BOARD: Limits = Limits { rows: 65_536, nodes: 131_072, depth: crate::quota::MAX_DEPTH, string: 1 << 20, bytes: 16 << 20 };
    /// Sign-in and account bodies: a handful of short strings (a passkey attestation is the largest).
    pub const PORTAL: Limits = Limits { rows: 16, nodes: 1024, depth: 8, string: 32 << 10, bytes: 1 << 20 };
    /// The `--dev` routes: tensors arrive as arrays of numbers.
    pub const DEV: Limits = Limits { rows: 65_536, nodes: 262_144, depth: 32, string: 1 << 20, bytes: 16 << 20 };
    /// W&B GraphQL requests: `variables` may list files or run keys.
    pub const GRAPHQL: Limits = Limits { rows: 65_536, nodes: 262_144, depth: 64, string: 4 << 20, bytes: 32 << 20 };

    /// A JSON document carried inside a string of an already-parsed request (a `wandb-history.jsonl`
    /// line, a table file): the bytes of the string are the cost, so it is checked against
    /// [`EMBEDDED_MAX`] before this parse starts (review r17, R17-01).
    pub const EMBEDDED: Limits = Limits { rows: 16_384, nodes: 65_536, depth: 32, string: 2 << 20, bytes: 12 << 20 };
    /// A small document in a string: a GraphQL `filters`, a history spec, a `runState`
    /// (review r17, R17-01).
    pub const SMALL: Limits = Limits { rows: 256, nodes: 2048, depth: 16, string: 16 << 10, bytes: 1 << 20 };
    /// An MCP JSON-RPC message: a tool call with short arguments (review r17, R17-02).
    pub const MCP: Limits = Limits { rows: 64, nodes: 4096, depth: 16, string: 64 << 10, bytes: 2 << 20 };
}

/// Most bytes of a JSON string embedded in a request that is parsed at all ([`Limits::EMBEDDED`]).
pub const EMBEDDED_MAX: usize = 4 << 20;
/// Most bytes of a [`Limits::SMALL`] embedded document.
pub const SMALL_MAX: usize = 64 << 10;

/// The limit a body passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Rows(usize),
    Nodes(usize),
    Depth(usize),
    String(usize),
    Size(usize),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Rows(n) => write!(f, "a body holds at most {n} rows (array elements or NDJSON lines); send them in several calls"),
            Refusal::Nodes(n) => write!(f, "a body holds at most {n} JSON values in all; send less per call"),
            Refusal::Depth(n) => write!(f, "a body nests at most {n} levels"),
            Refusal::String(n) => write!(f, "a string or key in the body is at most {n} bytes"),
            Refusal::Size(n) => write!(f, "the body parses to more than about {} MiB of values (many small objects cost far more than their text); send less per call", n >> 20),
        }
    }
}

/// Why a body did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// A [`Limits`] field was passed (413).
    Limit(Refusal),
    /// Not JSON; for NDJSON the message names the line.
    Syntax(String),
    NotUtf8,
}

/// The running count of one parse.
struct Run<'a> {
    lim: &'a Limits,
    nodes: Cell<usize>,
    bytes: Cell<usize>,
    hit: Cell<Option<Refusal>>,
}

impl<'a> Run<'a> {
    fn new(lim: &'a Limits) -> Run<'a> {
        Run { lim, nodes: Cell::new(0), bytes: Cell::new(0), hit: Cell::new(None) }
    }
    fn trip<E: de::Error>(&self, r: Refusal) -> E {
        self.hit.set(Some(r));
        E::custom(r)
    }
    /// One more value.
    fn node<E: de::Error>(&self) -> Result<(), E> {
        let n = self.nodes.get() + 1;
        if n > self.lim.nodes {
            return Err(self.trip(Refusal::Nodes(self.lim.nodes)));
        }
        self.nodes.set(n);
        Ok(())
    }
    fn string<E: de::Error>(&self, s: &str) -> Result<(), E> {
        if s.len() > self.lim.string { Err(self.trip(Refusal::String(self.lim.string))) } else { Ok(()) }
    }
    /// Charge `n` estimated bytes of tree.
    fn charge<E: de::Error>(&self, n: usize) -> Result<(), E> {
        let b = self.bytes.get().saturating_add(n);
        if b > self.lim.bytes {
            return Err(self.trip(Refusal::Size(self.lim.bytes)));
        }
        self.bytes.set(b);
        Ok(())
    }
}

/// A `Value` slot.
const VALUE: usize = 32;
/// A `BTreeMap` with one entry holds a leaf of 11 slots (key 24 + value 32 each).
const MAP: usize = 640;
/// Per object entry: the key's header, an allocator's rounding, the slot.
const ENTRY: usize = 72;

/// A value, built under the limits.
#[derive(Clone, Copy)]
struct Seed<'a> {
    run: &'a Run<'a>,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Value;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        self.run.node()?;
        self.run.charge(VALUE)?;
        Ok(Value::Bool(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        self.run.node()?;
        self.run.charge(VALUE)?;
        Ok(Value::Number(v.into()))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        self.run.node()?;
        self.run.charge(VALUE)?;
        Ok(Value::Number(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        self.run.node()?;
        self.run.charge(VALUE)?;
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        self.run.node()?;
        // checked before the copy
        self.run.string(v)?;
        self.run.charge(VALUE + 16 + v.len())?;
        Ok(Value::String(v.to_owned()))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        self.run.node()?;
        self.run.charge(VALUE)?;
        Ok(Value::Null)
    }
    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        self.visit_unit()
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        self.run.node()?;
        self.run.charge(VALUE)?;
        if self.depth >= self.run.lim.depth {
            return Err(self.run.trip(Refusal::Depth(self.run.lim.depth)));
        }
        let mut out = Vec::new();
        // a slot per element, doubled for the Vec's growth
        while let Some(v) = seq.next_element_seed(Seed { run: self.run, depth: self.depth + 1 })? {
            self.run.charge(2 * VALUE)?;
            // one element past the limit is built (it is bounded by the node count) to know there is one
            if self.depth <= 1 && out.len() >= self.run.lim.rows {
                return Err(self.run.trip(Refusal::Rows(self.run.lim.rows)));
            }
            out.push(v);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        self.run.node()?;
        self.run.charge(VALUE + MAP)?;
        if self.depth >= self.run.lim.depth {
            return Err(self.run.trip(Refusal::Depth(self.run.lim.depth)));
        }
        let mut out = Map::new();
        while let Some(k) = map.next_key_seed(Key(self.run))? {
            let v = map.next_value_seed(Seed { run: self.run, depth: self.depth + 1 })?;
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
}

/// An object key, length-checked before it is copied.
struct Key<'a>(&'a Run<'a>);

impl<'de> DeserializeSeed<'de> for Key<'_> {
    type Value = String;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<String, D::Error> {
        d.deserialize_str(self)
    }
}

impl Visitor<'_> for Key<'_> {
    type Value = String;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string key")
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<String, E> {
        self.0.string(v)?;
        self.0.charge(ENTRY + v.len())?;
        Ok(v.to_owned())
    }
}

fn one(b: &[u8], run: &Run) -> Result<Value, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(b);
    let v = Seed { run, depth: 0 }.deserialize(&mut de)?;
    de.end()?;
    Ok(v)
}

/// Parse a body that is exactly one JSON value (no NDJSON, no empty body), under `lim`.
pub fn parse_one(b: &[u8], lim: &Limits) -> Result<Value, ParseError> {
    let run = Run::new(lim);
    one(b, &run).map_err(|e| run.hit.get().map_or_else(|| ParseError::Syntax(e.to_string()), ParseError::Limit))
}

/// Parse a body, one JSON value else NDJSON (one value per line), refusing it at the first
/// limit it passes. Whitespace only is `Null`.
pub fn parse_limited(b: &[u8], lim: &Limits) -> Result<Value, ParseError> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    let run = Run::new(lim);
    match one(b, &run) {
        Ok(v) => return Ok(v),
        Err(_) if run.hit.get().is_some() => return Err(ParseError::Limit(run.hit.get().unwrap())),
        Err(_) => {}
    }
    let text = std::str::from_utf8(b).map_err(|_| ParseError::NotUtf8)?;
    // lines share one node count; each is a fresh value (own depth)
    let run = Run::new(lim);
    let mut rows = Vec::new();
    for (i, l) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        if rows.len() >= lim.rows {
            return Err(ParseError::Limit(Refusal::Rows(lim.rows)));
        }
        match one(l.as_bytes(), &run) {
            Ok(v) => rows.push(v),
            Err(_) if run.hit.get().is_some() => return Err(ParseError::Limit(run.hit.get().unwrap())),
            Err(e) => return Err(ParseError::Syntax(format!("line {}: {e}", i + 1))),
        }
    }
    Ok(Value::Array(rows))
}

/// Parse JSON held in a string of an already-parsed request (review r17, R17-01). The length is
/// checked against `max` before anything is built, then the parse runs under `lim`: a 12 MiB
/// string of `{"b":0}` was 694 MB of tree when it went through `serde_json::from_str`.
pub fn parse_embedded(s: &str, max: usize, lim: &Limits) -> Result<Value, ParseError> {
    if s.len() > max {
        return Err(ParseError::Limit(Refusal::Size(lim.bytes)));
    }
    parse_one(s.as_bytes(), lim)
}

/// [`parse_embedded`] for JSON that may carry bare `NaN` / `Infinity` / `-Infinity` (W&B's SDK
/// sends them in history; each becomes `null`). The rewrite is a bounded byte scan of a string
/// already checked against `max`, and only runs when the strict parse fails on syntax.
pub fn parse_embedded_lenient(s: &str, max: usize, lim: &Limits) -> Result<Value, ParseError> {
    match parse_embedded(s, max, lim) {
        Err(ParseError::Syntax(_)) => parse_one(&nonfinite_to_null(s), lim),
        r => r,
    }
}

/// `s` with bare `NaN`, `Infinity` and `-Infinity` outside strings replaced by `null`.
fn nonfinite_to_null(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let (mut o, mut in_str, mut esc, mut i) = (Vec::with_capacity(b.len() + 16), false, false, 0);
    while i < b.len() {
        let c = b[i];
        if in_str {
            o.push(c);
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == b'"' {
            in_str = true;
            o.push(c);
            i += 1;
            continue;
        }
        match [&b"-Infinity"[..], b"Infinity", b"NaN"].into_iter().find(|t| b[i..].starts_with(t)) {
            Some(t) => {
                o.extend_from_slice(b"null");
                i += t.len();
            }
            None => {
                o.push(c);
                i += 1;
            }
        }
    }
    o
}

// ---------------------------------------------------------------- the parse budget

/// Parse memory the process lends out at once, in total (a unit is 1 KiB).
pub const BUDGET: usize = 128 << 20;
const UNIT: usize = 1 << 10;
/// What a parse reserves per byte of body: a tree of tiny values is 30-90x its text.
pub const PER_BYTE: usize = 64;
/// The least (a body of a few bytes still builds a map).
pub const MIN_COST: usize = 16 << 10;
/// How long a parse waits for its reservation before 503.
pub const WAIT: Duration = Duration::from_secs(2);

static PARSE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(BUDGET / UNIT);

/// Bytes reserved for parsing a body of `len` bytes under `lim`: in proportion to the body, and
/// never more than twice the tree the limits allow (the tree, and what is built from it).
pub fn cost(len: usize, lim: &Limits) -> usize {
    len.saturating_mul(PER_BYTE).clamp(MIN_COST, (2 * lim.bytes).max(MIN_COST))
}

/// Parse memory reserved; dropping it gives it back.
#[derive(Debug)]
pub struct Reservation(#[allow(dead_code)] tokio::sync::SemaphorePermit<'static>);

/// The budget could not lend what was asked within [`WAIT`].
#[derive(Debug, PartialEq, Eq)]
pub struct Busy;

/// Reserve [`cost`]`(len, lim)` of the parse budget, waiting up to [`WAIT`]. Hold the result for
/// as long as the parsed value (and what is built from it) lives.
pub async fn reserve(len: usize, lim: &Limits) -> Result<Reservation, Busy> {
    reserve_bytes(cost(len, lim)).await
}

/// Reserve `n` bytes (rounded up to KiB) of the parse budget, for work whose memory is bounded by
/// something other than the body (a text body, stored in batches).
pub async fn reserve_bytes(n: usize) -> Result<Reservation, Busy> {
    let units = n.div_ceil(UNIT).clamp(1, BUDGET / UNIT) as u32;
    match tokio::time::timeout(WAIT, PARSE.acquire_many(units)).await {
        Ok(Ok(p)) => Ok(Reservation(p)),
        _ => Err(Busy),
    }
}

/// Bytes reserved now (for tests and the like).
pub fn reserved() -> usize {
    (BUDGET / UNIT - PARSE.available_permits()) * UNIT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> Vec<u8> {
        let mut b = b"[".to_vec();
        for i in 0..n {
            if i > 0 {
                b.push(b',');
            }
            b.extend_from_slice(b"{\"a\":1}");
        }
        b.push(b']');
        b
    }

    /// Review r16: the body that killed the server (1 MiB of tiny rows, ~131k) is refused at the
    /// row limit, and the same rows within it parse as before.
    #[test]
    fn rows_are_refused_at_the_limit() {
        assert_eq!(parse_limited(&rows(4096), &Limits::LOG).unwrap().as_array().unwrap().len(), 4096);
        assert_eq!(parse_limited(&rows(4097), &Limits::LOG), Err(ParseError::Limit(Refusal::Rows(4096))));
        let big = rows(131_000);
        assert!(big.len() < 1 << 20 && parse_limited(&big, &Limits::LOG).is_err());
    }

    #[test]
    fn ndjson_lines_count_as_rows() {
        let nd: Vec<u8> = (0..4097).flat_map(|_| b"{\"a\":1}\n".to_vec()).collect();
        assert_eq!(parse_limited(&nd, &Limits::LOG), Err(ParseError::Limit(Refusal::Rows(4096))));
        assert_eq!(parse_limited(&nd[..8 * 100], &Limits::LOG).unwrap().as_array().unwrap().len(), 100);
        assert_eq!(parse_limited(b"{\"a\":1}\n\n{\"b\":2}\n", &Limits::LOG).unwrap().as_array().unwrap().len(), 2);
        assert!(matches!(parse_limited(b"{\"a\":1}\n{nope\n", &Limits::LOG), Err(ParseError::Syntax(m)) if m.starts_with("line 2:")));
    }

    #[test]
    fn nodes_depth_and_strings_are_limited() {
        // one row of many leaves (the row limit does not see it; the node count does)
        let wide: Vec<u8> = format!("{{{}}}", (0..70_000).map(|i| format!("\"k{i}\":1")).collect::<Vec<_>>().join(",")).into_bytes();
        assert_eq!(parse_limited(&wide, &Limits::LOG), Err(ParseError::Limit(Refusal::Nodes(65_536))));
        let deep = format!("{}1{}", "[".repeat(40), "]".repeat(40));
        assert_eq!(parse_limited(deep.as_bytes(), &Limits::LOG), Err(ParseError::Limit(Refusal::Depth(32))));
        let ok = format!("{}1{}", "[".repeat(10), "]".repeat(10));
        assert!(parse_limited(ok.as_bytes(), &Limits::LOG).is_ok());
        let s = format!("{{\"a\":\"{}\"}}", "x".repeat(Limits::PORTAL.string + 1));
        assert_eq!(parse_limited(s.as_bytes(), &Limits::PORTAL), Err(ParseError::Limit(Refusal::String(32 << 10))));
        let k = format!("{{\"{}\":1}}", "x".repeat(Limits::PORTAL.string + 1));
        assert!(matches!(parse_limited(k.as_bytes(), &Limits::PORTAL), Err(ParseError::Limit(Refusal::String(_)))));
    }

    /// An envelope's `rows` is an array one level in: limited like a top-level one; a deeper array
    /// (a config value) is limited by the node count only.
    #[test]
    fn envelope_rows_are_limited() {
        let mut b = b"{\"rows\":".to_vec();
        b.extend(rows(4097));
        b.push(b'}');
        assert_eq!(parse_limited(&b, &Limits::LOG), Err(ParseError::Limit(Refusal::Rows(4096))));
        let mut c = b"{\"config\":{\"xs\":".to_vec();
        c.extend(rows(5000));
        c.extend(b"}}");
        assert!(parse_limited(&c, &Limits::LOG).is_ok());
    }

    #[test]
    fn same_values_as_serde_json() {
        for s in [r#"{"a":[1,2.5,-3,"x",null,true],"b":{"c":{}} ,"a":9}"#, "[]", "3", r#""s""#, "1e3", r#"{"é":"é\n"}"#, "[18446744073709551615,-9223372036854775808]"] {
            let want: Value = serde_json::from_str(s).unwrap();
            assert_eq!(parse_limited(s.as_bytes(), &Limits::LOG).unwrap(), want, "{s}");
        }
        assert_eq!(parse_limited(b"  \n", &Limits::LOG).unwrap(), Value::Null);
        assert_eq!(parse_limited(&[0xff, b'\n', b'1'], &Limits::LOG), Err(ParseError::NotUtf8));
    }

    /// Peak memory of a refused body is a small multiple of the limits, not of the body: the
    /// parse stops at the 4,097th row, having built 4,096.
    #[test]
    fn a_refused_body_stops_early() {
        let b = rows(131_000);
        let t = std::time::Instant::now();
        let _ = parse_limited(&b, &Limits::LOG);
        assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
    }

    /// Many small objects cost ~90x their text; the size estimate refuses them at the limit that
    /// keeps the tree to a few MB (the node count alone allowed 131k objects).
    #[test]
    fn small_objects_are_charged_what_they_cost() {
        let b = rows(4096);
        let v = parse_limited(&b, &Limits::LOG).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 4096);
        let objs = format!("[{}]", vec![r#"{"a":1}"#; 20_000].join(","));
        assert_eq!(parse_limited(objs.as_bytes(), &Limits::GRAPHQL).map(|v| v.as_array().unwrap().len()), Ok(20_000));
        let many = format!("{{\"a\":{}}}", String::from_utf8(rows(30_000)).unwrap());
        assert_eq!(parse_limited(many.as_bytes(), &Limits::BOARD), Err(ParseError::Limit(Refusal::Size(16 << 20))));
        // a SDK-sized batch is nowhere near: 256 rows of 40 keys
        let row = format!("{{{}}}", (0..40).map(|i| format!("\"train/metric_{i}\":0.5")).collect::<Vec<_>>().join(","));
        let batch = format!("[{}]", vec![row; 256].join(","));
        assert!(parse_limited(batch.as_bytes(), &Limits::LOG).is_ok());
    }

    /// Review r17, R17-01: an embedded string is size-checked before it is parsed, then parsed
    /// under limits; the NaN / Infinity W&B sends still become null.
    #[test]
    fn embedded_strings_are_bounded() {
        let line = format!("{{\"a\":[{}]}}", vec!["{\"b\":0}"; 12 << 17].join(","));
        assert!(line.len() > 1 << 20);
        assert!(matches!(parse_embedded_lenient(&line, EMBEDDED_MAX, &Limits::EMBEDDED), Err(ParseError::Limit(_))));
        let huge = "x".repeat(SMALL_MAX + 1);
        assert!(matches!(parse_embedded(&huge, SMALL_MAX, &Limits::SMALL), Err(ParseError::Limit(Refusal::Size(_)))));
        let v = parse_embedded_lenient(r#"{"a":NaN,"b":"NaN","c":-Infinity,"d":[Infinity,1],"e":"say \"NaN\" é"}"#, EMBEDDED_MAX, &Limits::EMBEDDED).unwrap();
        assert_eq!(v, serde_json::json!({"a": null, "b": "NaN", "c": null, "d": [null, 1], "e": "say \"NaN\" é"}));
        assert!(parse_embedded("{nope", SMALL_MAX, &Limits::SMALL).is_err());
        let nodes = format!("{{\"a\":{{\"b\":[{}]}}}}", vec!["1"; 3000].join(","));
        assert_eq!(parse_embedded(&nodes, SMALL_MAX, &Limits::SMALL), Err(ParseError::Limit(Refusal::Nodes(2048))));
    }

    #[tokio::test]
    async fn reservations_are_proportional_and_capped() {
        let lim = Limits::LOG;
        assert_eq!(cost(10, &lim), MIN_COST);
        assert_eq!(cost(100 << 10, &lim), 100 * PER_BYTE << 10);
        assert_eq!(cost(2 << 20, &lim), 2 * lim.bytes);
        let before = reserved();
        let a = reserve(2 << 20, &lim).await.unwrap();
        assert!(reserved() >= before + 2 * lim.bytes);
        drop(a);
        // the budget is full: another is told 503 after the wait, nothing is held for it
        let mut held = Vec::new();
        while let Ok(Ok(p)) = tokio::time::timeout(Duration::from_millis(5), PARSE.acquire_many(((2 * lim.bytes) / UNIT) as u32)).await {
            held.push(p);
        }
        tokio::time::pause();
        assert_eq!(reserve(2 << 20, &lim).await.map(|_| ()), Err(Busy));
        drop(held);
        assert!(reserve(2 << 20, &lim).await.is_ok());
    }
}
