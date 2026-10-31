//! The browser's `RunStore` (design `docs/design/obs-client-side.md` §4.2):
//! the committed bytes of one run in, columns out.
//!
//! * **Columnar.** `steps` (sorted, one slot per distinct step), `t`, and one
//!   `f32` column per *wanted* metric key, as long as `steps`. A cell the
//!   row did not carry is [`GAP`]; a logged `null`/NaN is an ordinary NaN, so
//!   a chart can draw a diverged run's NaN and skip a gap. Rows are the
//!   server history's rows: a repeated step overwrites its cells, a row with
//!   no wanted key creates no slot.
//! * **Interned keys.** A key name is stored once ([`Interner`]); columns and
//!   array metadata refer to it by id.
//! * **Selective.** [`RunStore::want_keys`] says which keys to materialise; every
//!   other key on a line is scanned past without allocation
//!   (`modgrad_obs_format::MetricSel::Keys`). Wanting a key the stream was
//!   already read past returns the offset to refetch from (0): the store keeps
//!   no raw bytes, and replaying a metrics stream is idempotent.
//! * **Arrays are metadata** (key, kind, step, shape) until
//!   [`RunStore::want_array_keys`] opens a key, which keeps that key's records
//!   with data (a rescan from 0, as for metrics).
//! * **Incremental.** [`RunStore::ingest`] takes `(stream, offset, bytes)`;
//!   offsets must be contiguous (a gap answers [`Ingest::Refetch`], an
//!   overlap is trimmed), a line cut by the end of a range is carried to the
//!   next call.
//! * **Accounted.** [`RunStore::mem_bytes`] is what the store holds, so the
//!   tab can enforce a budget across runs.
//!
//! The parsing is `modgrad-obs-format`'s (one parser, invariant 4); the
//! downsampling is `modgrad-obs-analysis`'s.

use modgrad_obs_format::{ChunkScanner, MetricSel, f32s, parse_array_line};
use std::collections::{BTreeSet, HashMap, VecDeque};

#[cfg(feature = "wasm")]
pub mod wasm;

/// A column cell the row did not carry. A NaN with a payload, so it differs
/// from the NaN a logged `null` becomes; every other use of the value treats
/// it as NaN.
pub const GAP: f32 = f32::from_bits(0x7fc0_0001);

pub fn is_gap(x: f32) -> bool {
    x.to_bits() == GAP.to_bits()
}

/// Events kept (the newest), by count and by text bytes.
pub const EVENTS_KEEP: usize = 2000;
pub const EVENTS_KEEP_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Metrics,
    Arrays,
    Events,
}

impl Stream {
    pub fn parse(s: &str) -> Option<Stream> {
        match s {
            "metrics" => Some(Stream::Metrics),
            "arrays" => Some(Stream::Arrays),
            "events" => Some(Stream::Events),
            _ => None,
        }
    }
}

/// What an ingest did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ingest {
    /// Consumed; the stream is now read up to `next` (ask for bytes from there).
    Ok { next: u64 },
    /// The bytes start past what the store has: fetch from `from`.
    Refetch { from: u64 },
}

/// Key names, each stored once.
#[derive(Debug, Default)]
pub struct Interner {
    names: Vec<String>,
    ids: HashMap<String, u32>,
}

impl Interner {
    pub fn intern(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.ids.get(s) {
            return i;
        }
        let i = self.names.len() as u32;
        self.names.push(s.to_string());
        self.ids.insert(s.to_string(), i);
        i
    }
    pub fn get(&self, s: &str) -> Option<u32> {
        self.ids.get(s).copied()
    }
    pub fn name(&self, id: u32) -> &str {
        &self.names[id as usize]
    }
    fn bytes(&self) -> usize {
        self.names.iter().map(|n| 2 * n.capacity() + 56).sum()
    }
}

#[derive(Default)]
struct Cursor {
    next: u64,
    scan: ChunkScanner,
}

impl Cursor {
    fn reset(&mut self) {
        *self = Cursor::default();
    }
}

#[derive(Default)]
struct Rows {
    steps: Vec<u64>,
    ts: Vec<f64>,
    /// (key id, values)
    cols: Vec<(u32, Vec<f32>)>,
    /// key id -> index in `cols`
    col_of: Vec<Option<usize>>,
}

impl Rows {
    fn add_column(&mut self, id: u32) {
        if self.col_of.len() <= id as usize {
            self.col_of.resize(id as usize + 1, None);
        }
        if self.col_of[id as usize].is_none() {
            self.col_of[id as usize] = Some(self.cols.len());
            self.cols.push((id, vec![GAP; self.steps.len()]));
        }
    }

    fn put(&mut self, intern: &Interner, step: u64, t: f64, cells: &[(std::borrow::Cow<'_, str>, f64)]) {
        let slot = match self.steps.last() {
            Some(&last) if step > last => None,
            None => None,
            _ => Some(self.steps.binary_search(&step)),
        };
        let at = match slot {
            None => {
                if cells.is_empty() {
                    return;
                }
                self.steps.push(step);
                self.ts.push(t);
                for (_, c) in &mut self.cols {
                    c.push(GAP);
                }
                self.steps.len() - 1
            }
            Some(Ok(i)) => {
                self.ts[i] = t;
                i
            }
            Some(Err(i)) => {
                if cells.is_empty() {
                    return;
                }
                self.steps.insert(i, step);
                self.ts.insert(i, t);
                for (_, c) in &mut self.cols {
                    c.insert(i, GAP);
                }
                i
            }
        };
        for (k, v) in cells {
            let Some(c) = intern.get(k).and_then(|id| self.col_of.get(id as usize).copied().flatten()) else { continue };
            self.cols[c].1[at] = if v.is_nan() { f32::NAN } else { *v as f32 };
        }
    }

    fn bytes(&self) -> usize {
        self.steps.capacity() * 8 + self.ts.capacity() * 8 + self.cols.iter().map(|c| c.1.capacity() * 4 + 32).sum::<usize>() + self.col_of.capacity() * 16
    }
}

/// One array record's metadata.
#[derive(Debug, Clone)]
pub struct ArrayMeta {
    pub key: u32,
    pub kind: u32,
    pub step: u64,
    pub shape: Vec<usize>,
}

/// One array record with data (a key that was opened).
#[derive(Debug, Clone)]
pub struct ArrayRec {
    pub step: u64,
    pub t: f64,
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
    pub labels: Option<Vec<f32>>,
    pub edges: Option<Vec<f64>>,
}

#[derive(Debug, Clone)]
pub struct ArrayKeyInfo {
    pub key: String,
    pub kind: String,
    pub n_steps: usize,
    /// Shape of the newest record.
    pub shape: Vec<usize>,
    pub open: bool,
}

#[derive(Debug, Clone)]
pub struct EventRec {
    pub step: u64,
    pub t: f64,
    pub text: String,
}

/// A downsampled series: `(steps, mean, min, max)` of
/// `modgrad_obs_analysis::downsample_series`.
#[derive(Debug, Clone, Default)]
pub struct Chart {
    pub steps: Vec<f64>,
    pub mean: Vec<f64>,
    pub min: Vec<f64>,
    pub max: Vec<f64>,
    /// Points of the key inside the range, before downsampling.
    pub n: usize,
}

pub struct RunStore {
    intern: Interner,
    want: BTreeSet<String>,
    sel: MetricSel,
    rows: Rows,
    metrics: Cursor,
    arrays: Cursor,
    events: Cursor,
    ameta: Vec<ArrayMeta>,
    awant: BTreeSet<u32>,
    adata: HashMap<u32, Vec<ArrayRec>>,
    scratch: Vec<u8>,
    ev: VecDeque<EventRec>,
    ev_bytes: usize,
    ev_total: u64,
    /// Lines the parser skipped, over the three streams.
    pub skipped: usize,
}

impl Default for RunStore {
    fn default() -> Self {
        RunStore::new()
    }
}

impl RunStore {
    pub fn new() -> RunStore {
        RunStore {
            intern: Interner::default(),
            want: BTreeSet::new(),
            sel: MetricSel::Keys(BTreeSet::new()),
            rows: Rows::default(),
            metrics: Cursor::default(),
            arrays: Cursor::default(),
            events: Cursor::default(),
            ameta: Vec::new(),
            awant: BTreeSet::new(),
            adata: HashMap::new(),
            scratch: Vec::new(),
            ev: VecDeque::new(),
            ev_bytes: 0,
            ev_total: 0,
            skipped: 0,
        }
    }

    fn cursor(&self, s: Stream) -> &Cursor {
        match s {
            Stream::Metrics => &self.metrics,
            Stream::Arrays => &self.arrays,
            Stream::Events => &self.events,
        }
    }

    /// Bytes of `stream` consumed so far (where the next range starts).
    pub fn next_offset(&self, s: Stream) -> u64 {
        self.cursor(s).next
    }

    /// Forget `stream` (it was rewritten, or the project's epoch changed):
    /// the next ingest must start at 0. Metrics rows and keys stay (a replay
    /// overwrites them) unless `s` is `Metrics` and the caller wants them
    /// gone: use [`RunStore::clear`] for that.
    pub fn reset_stream(&mut self, s: Stream) {
        match s {
            Stream::Metrics => self.metrics.reset(),
            Stream::Arrays => {
                self.arrays.reset();
                self.ameta.clear();
                self.adata.clear();
            }
            Stream::Events => {
                self.events.reset();
                self.ev.clear();
                self.ev_bytes = 0;
                self.ev_total = 0;
            }
        }
    }

    /// Drop every row, record and event; wanted keys stay.
    pub fn clear(&mut self) {
        let ids: Vec<u32> = self.rows.cols.iter().map(|c| c.0).collect();
        self.rows = Rows::default();
        for id in ids {
            self.rows.add_column(id);
        }
        for s in [Stream::Metrics, Stream::Arrays, Stream::Events] {
            self.reset_stream(s);
        }
    }

    /// Materialise `keys` (in addition to those already wanted). Returns the
    /// offset to refetch the metrics stream from when it was already read
    /// past the start (`Some(0)`): the new columns are filled by the replay.
    pub fn want_keys<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) -> Option<u64> {
        let mut added = false;
        for k in keys {
            if self.want.insert(k.to_string()) {
                let id = self.intern.intern(k);
                self.rows.add_column(id);
                added = true;
            }
        }
        if !added {
            return None;
        }
        self.sel = MetricSel::Keys(self.want.clone());
        if self.metrics.next > 0 {
            self.metrics.reset();
            Some(0)
        } else {
            None
        }
    }

    /// Open array keys: keep their records with data. As [`want_keys`]: the
    /// arrays stream is replayed from 0 (the metadata is rebuilt with it).
    ///
    /// [`want_keys`]: RunStore::want_keys
    pub fn want_array_keys<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) -> Option<u64> {
        let mut added = false;
        for k in keys {
            let id = self.intern.intern(k);
            added |= self.awant.insert(id);
        }
        if !added {
            return None;
        }
        if self.arrays.next > 0 {
            self.reset_stream(Stream::Arrays);
            Some(0)
        } else {
            None
        }
    }

    pub fn wanted_keys(&self) -> Vec<&str> {
        self.want.iter().map(String::as_str).collect()
    }

    /// Feed bytes `[offset, offset + bytes.len())` of `stream`.
    pub fn ingest(&mut self, stream: Stream, offset: u64, bytes: &[u8]) -> Ingest {
        let next = self.cursor(stream).next;
        if offset > next {
            return Ingest::Refetch { from: next };
        }
        let skip = ((next - offset) as usize).min(bytes.len());
        let chunk = &bytes[skip..];
        if chunk.is_empty() {
            return Ingest::Ok { next };
        }
        match stream {
            Stream::Metrics => {
                self.metrics.next += chunk.len() as u64;
                let (rows, intern) = (&mut self.rows, &self.intern);
                self.metrics.scan.metrics(chunk, &self.sel, |step, t, cells| rows.put(intern, step, t, cells));
            }
            Stream::Events => {
                self.events.next += chunk.len() as u64;
                let (ev, ev_bytes, total) = (&mut self.ev, &mut self.ev_bytes, &mut self.ev_total);
                self.events.scan.events(chunk, |step, t, text| {
                    *total += 1;
                    *ev_bytes += text.len();
                    ev.push_back(EventRec { step, t, text: text.to_string() });
                    while ev.len() > EVENTS_KEEP || (*ev_bytes > EVENTS_KEEP_BYTES && ev.len() > 1) {
                        if let Some(old) = ev.pop_front() {
                            *ev_bytes -= old.text.len();
                        }
                    }
                });
            }
            Stream::Arrays => {
                self.arrays.next += chunk.len() as u64;
                let (intern, ameta, awant, adata, scratch) = (&mut self.intern, &mut self.ameta, &self.awant, &mut self.adata, &mut self.scratch);
                self.arrays.scan.lines(chunk, |line| {
                    parse_array_line(line, scratch, |_, _| true, true, |v| {
                        let (key, kind) = (intern.intern(v.key), intern.intern(v.kind));
                        ameta.push(ArrayMeta { key, kind, step: v.step, shape: v.shape.clone() });
                        if awant.contains(&key) {
                            adata.entry(key).or_default().push(ArrayRec {
                                step: v.step,
                                t: v.t,
                                shape: v.shape.clone(),
                                data: v.bytes.map(f32s).unwrap_or_default(),
                                labels: v.labels.clone(),
                                edges: v.edges.clone(),
                            });
                        }
                    })
                });
            }
        }
        let c = self.cursor(stream);
        Ingest::Ok { next: c.next }
    }

    /// Lines skipped so far in all streams (unparsable, overlong).
    pub fn skipped_lines(&self) -> usize {
        self.skipped + self.metrics.scan.skipped + self.arrays.scan.skipped + self.events.scan.skipped
    }

    // ------------------------------------------------------------ metrics

    pub fn n_rows(&self) -> usize {
        self.rows.steps.len()
    }
    pub fn steps(&self) -> &[u64] {
        &self.rows.steps
    }
    pub fn times(&self) -> &[f64] {
        &self.rows.ts
    }
    pub fn column(&self, key: &str) -> Option<&[f32]> {
        let c = self.intern.get(key).and_then(|id| self.rows.col_of.get(id as usize).copied().flatten())?;
        Some(&self.rows.cols[c].1)
    }

    /// `key` over steps `from..=to` (NaN bounds are open), gaps dropped,
    /// block-reduced to at most `max_points` by the analysis kernel.
    pub fn chart(&self, key: &str, from: f64, to: f64, max_points: usize) -> Option<Chart> {
        let col = self.column(key)?;
        let steps = &self.rows.steps;
        let lo = if from.is_nan() { 0 } else { steps.partition_point(|&s| (s as f64) < from) };
        let hi = if to.is_nan() { steps.len() } else { steps.partition_point(|&s| (s as f64) <= to) };
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        for i in lo..hi.max(lo) {
            if !is_gap(col[i]) {
                xs.push(steps[i] as f64);
                ys.push(f64::from(col[i]));
            }
        }
        let n = xs.len();
        let (steps, mean, min, max) = modgrad_obs_analysis::downsample_series(&xs, &ys, max_points);
        Some(Chart { steps, mean, min, max, n })
    }

    // ------------------------------------------------------------- events

    /// The newest `n` events kept, oldest first.
    pub fn events_last(&self, n: usize) -> Vec<&EventRec> {
        self.ev.iter().skip(self.ev.len().saturating_sub(n)).collect()
    }
    /// Events seen since the stream's start (kept or not).
    pub fn events_total(&self) -> u64 {
        self.ev_total
    }

    // ------------------------------------------------------------- arrays

    /// Every array key with its kind, number of records and newest shape.
    pub fn array_keys(&self) -> Vec<ArrayKeyInfo> {
        let mut order: Vec<u32> = Vec::new();
        let mut by: HashMap<u32, ArrayKeyInfo> = HashMap::new();
        for m in &self.ameta {
            let e = by.entry(m.key).or_insert_with(|| {
                order.push(m.key);
                ArrayKeyInfo { key: self.intern.name(m.key).to_string(), kind: String::new(), n_steps: 0, shape: Vec::new(), open: self.awant.contains(&m.key) }
            });
            e.n_steps += 1;
            e.kind = self.intern.name(m.kind).to_string();
            e.shape = m.shape.clone();
        }
        order.into_iter().filter_map(|k| by.remove(&k)).collect()
    }

    /// The kept records of an opened key, in file order.
    pub fn array_records(&self, key: &str) -> Option<&[ArrayRec]> {
        let id = self.intern.get(key)?;
        self.adata.get(&id).map(Vec::as_slice)
    }

    /// Indices of at most `max_steps` records, evenly spread, first and last
    /// kept: the server's `?max_steps=`.
    pub fn array_pick(n: usize, max_steps: usize) -> Vec<usize> {
        if max_steps < 2 || n <= max_steps {
            return (0..n).collect();
        }
        let mut keep: Vec<usize> = (0..max_steps - 1).map(|i| i * (n - 1) / (max_steps - 1)).collect();
        keep.push(n - 1);
        keep.dedup();
        keep
    }

    // ------------------------------------------------------------- budget

    /// Bytes this store holds (capacities, not lengths: what the allocator
    /// was asked for), so a tab can enforce a budget across runs.
    pub fn mem_bytes(&self) -> usize {
        let meta = self.ameta.capacity() * std::mem::size_of::<ArrayMeta>() + self.ameta.iter().map(|m| m.shape.capacity() * 8).sum::<usize>();
        let data: usize = self
            .adata
            .values()
            .flatten()
            .map(|r| r.data.capacity() * 4 + r.shape.capacity() * 8 + r.labels.as_ref().map_or(0, |l| l.capacity() * 4) + r.edges.as_ref().map_or(0, |e| e.capacity() * 8) + std::mem::size_of::<ArrayRec>())
            .sum();
        let ev = self.ev_bytes + self.ev.len() * std::mem::size_of::<EventRec>();
        let carry = self.metrics.scan.pending() + self.arrays.scan.pending() + self.events.scan.pending();
        self.rows.bytes() + meta + data + ev + carry + self.scratch.capacity() + self.intern.bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use modgrad_obs_format::encode_f32;
    use std::collections::BTreeMap;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    const KEYS: [&str; 6] = ["loss", "acc", "lr", "grad/norm", "sparse", "nan"];

    /// Metric lines: sparse keys, nulls, repeated and out-of-order steps,
    /// junk lines, a blank line, a row with no metric.
    fn metrics_fixture(seed: u64, rows: usize) -> Vec<u8> {
        let mut r = Lcg(seed);
        let mut out = String::new();
        for i in 0..rows {
            let step = match r.below(10) {
                0 if i > 3 => i as u64 - 3,
                1 if i > 0 => i as u64 - 1,
                _ => i as u64,
            };
            let mut line = format!("{{\"step\":{step},\"t\":{}", i as f64 * 0.25);
            for (j, k) in KEYS.iter().enumerate() {
                if j == 4 && r.below(20) != 0 {
                    continue;
                }
                if r.below(4) == 0 {
                    continue;
                }
                if *k == "nan" && r.below(3) == 0 {
                    line.push_str(&format!(",\"{k}\":null"));
                } else {
                    line.push_str(&format!(",\"{k}\":{}", (r.below(100000) as f64) / 997.0 - 20.0));
                }
            }
            line.push_str(",\"other\":{\"x\":[1,2,3]}}\n");
            out.push_str(&line);
            match r.below(40) {
                0 => out.push_str("not json\n"),
                1 => out.push_str("\n"),
                2 => out.push_str("{\"t\":1.0,\"loss\":3}\n"),
                _ => {}
            }
        }
        out.into_bytes()
    }

    /// What the server's history does, over `modgrad_obs_format`'s rows.
    fn reference(bytes: &[u8], keys: &[&str]) -> (Vec<u64>, Vec<f64>, Vec<Vec<f32>>) {
        let mut sc = ChunkScanner::default();
        let mut by: BTreeMap<u64, (f64, Vec<f32>, bool)> = BTreeMap::new();
        sc.metrics(bytes, &MetricSel::All, |step, t, cells| {
            let e = by.entry(step).or_insert((t, vec![GAP; keys.len()], false));
            e.0 = t;
            for (k, v) in cells {
                if let Some(i) = keys.iter().position(|w| *w == &**k) {
                    e.1[i] = if v.is_nan() { f32::NAN } else { *v as f32 };
                    e.2 = true;
                }
            }
        });
        let rows: Vec<_> = by.into_iter().filter(|(_, e)| e.2).collect();
        let cols = (0..keys.len()).map(|i| rows.iter().map(|(_, e)| e.1[i]).collect()).collect();
        (rows.iter().map(|r| r.0).collect(), rows.iter().map(|r| r.1.0).collect(), cols)
    }

    fn same(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
    }

    fn check(store: &RunStore, bytes: &[u8], keys: &[&str]) {
        let (steps, ts, cols) = reference(bytes, keys);
        assert_eq!(store.steps(), &steps[..]);
        assert_eq!(store.times().len(), ts.len());
        for (a, b) in store.times().iter().zip(&ts) {
            assert!(a == b || (a.is_nan() && b.is_nan()));
        }
        for (k, c) in keys.iter().zip(&cols) {
            assert!(same(store.column(k).unwrap(), c), "column {k}");
        }
    }

    #[test]
    fn columns_match_the_history_rows_in_any_chunking() {
        let keys = ["loss", "lr", "grad/norm", "sparse", "nan", "missing"];
        for seed in 0..12u64 {
            let bytes = metrics_fixture(seed, 400);
            let mut rng = Lcg(seed + 99);
            let mut s = RunStore::new();
            s.want_keys(keys.iter().copied());
            let mut at = 0;
            while at < bytes.len() {
                let n = (1 + rng.below(if seed % 2 == 0 { 40 } else { 700 }) as usize).min(bytes.len() - at);
                assert_eq!(s.ingest(Stream::Metrics, at as u64, &bytes[at..at + n]), Ingest::Ok { next: (at + n) as u64 });
                at += n;
            }
            check(&s, &bytes, &keys);
            assert_eq!(s.next_offset(Stream::Metrics), bytes.len() as u64);
        }
    }

    #[test]
    fn wanting_a_key_late_replays_to_the_same_columns() {
        let bytes = metrics_fixture(5, 300);
        let mut s = RunStore::new();
        assert_eq!(s.want_keys(["loss"]), None);
        assert_eq!(s.ingest(Stream::Metrics, 0, &bytes), Ingest::Ok { next: bytes.len() as u64 });
        check(&s, &bytes, &["loss"]);
        assert_eq!(s.want_keys(["acc", "loss", "sparse"]), Some(0));
        assert_eq!(s.next_offset(Stream::Metrics), 0);
        assert_eq!(s.want_keys(["acc"]), None, "already wanted");
        for c in bytes.chunks(333).enumerate() {
            s.ingest(Stream::Metrics, c.0 as u64 * 333, c.1);
        }
        check(&s, &bytes, &["loss", "acc", "sparse"]);
    }

    #[test]
    fn contiguity_overlap_and_partial_lines() {
        let a = b"{\"step\":1,\"loss\":1.5}\n{\"step\":2,\"lo";
        let b = b"ss\":2.5}\n{\"step\":3,\"loss\":3.5}\n";
        let mut s = RunStore::new();
        s.want_keys(["loss"]);
        assert_eq!(s.ingest(Stream::Metrics, 0, a), Ingest::Ok { next: a.len() as u64 });
        assert_eq!(s.n_rows(), 1, "the cut line waits");
        assert_eq!(s.ingest(Stream::Metrics, a.len() as u64 + 5, b), Ingest::Refetch { from: a.len() as u64 });
        assert_eq!(s.n_rows(), 1);
        // an overlapping range is trimmed to what is new
        let both = [&a[..], &b[..]].concat();
        assert_eq!(s.ingest(Stream::Metrics, 10, &both[10..]), Ingest::Ok { next: both.len() as u64 });
        assert_eq!(s.steps(), &[1, 2, 3]);
        assert_eq!(s.column("loss").unwrap(), &[1.5, 2.5, 3.5]);
        // already have it: no-op
        assert_eq!(s.ingest(Stream::Metrics, 0, &both), Ingest::Ok { next: both.len() as u64 });
        assert_eq!(s.n_rows(), 3);
        s.reset_stream(Stream::Metrics);
        assert_eq!(s.next_offset(Stream::Metrics), 0);
    }

    #[test]
    fn gap_is_not_a_logged_nan() {
        let mut s = RunStore::new();
        s.want_keys(["a", "b"]);
        s.ingest(Stream::Metrics, 0, b"{\"step\":0,\"a\":1}\n{\"step\":1,\"a\":null,\"b\":2}\n{\"step\":2,\"a\":3}\n");
        let a = s.column("a").unwrap();
        assert!(a[1].is_nan() && !is_gap(a[1]));
        let b = s.column("b").unwrap();
        assert!(is_gap(b[0]) && is_gap(b[2]) && !is_gap(b[1]));
        // the chart drops b's gaps, keeps a's NaN as a gap block of its own
        let c = s.chart("b", f64::NAN, f64::NAN, 100).unwrap();
        assert_eq!((c.n, c.steps.clone(), c.mean.clone()), (1, vec![1.0], vec![2.0]));
        let c = s.chart("a", f64::NAN, f64::NAN, 100).unwrap();
        assert_eq!(c.n, 3);
        assert!(c.mean[1].is_nan());
        let c = s.chart("a", 1.0, 2.0, 100).unwrap();
        assert_eq!(c.steps, vec![1.0, 2.0]);
        assert!(s.chart("nope", 0.0, 1.0, 10).is_none());
    }

    #[test]
    fn chart_reduces_with_the_analysis_kernel() {
        let mut text = String::new();
        for i in 0..1000 {
            text.push_str(&format!("{{\"step\":{i},\"v\":{i}}}\n"));
        }
        let mut s = RunStore::new();
        s.want_keys(["v"]);
        s.ingest(Stream::Metrics, 0, text.as_bytes());
        let c = s.chart("v", f64::NAN, f64::NAN, 100).unwrap();
        assert_eq!(c.steps.len(), 100);
        assert_eq!(c.steps[99], 999.0);
        assert_eq!((c.min[0], c.max[0], c.mean[0]), (0.0, 9.0, 4.5));
    }

    #[test]
    fn unwanted_keys_hold_no_memory() {
        let bytes = metrics_fixture(1, 2000);
        let mut one = RunStore::new();
        one.want_keys(["loss"]);
        one.ingest(Stream::Metrics, 0, &bytes);
        let mut all = RunStore::new();
        all.want_keys(KEYS);
        all.ingest(Stream::Metrics, 0, &bytes);
        assert!(one.mem_bytes() < all.mem_bytes());
        assert!(all.mem_bytes() < bytes.len(), "{} vs {}", all.mem_bytes(), bytes.len());
        let mut none = RunStore::new();
        none.ingest(Stream::Metrics, 0, &bytes);
        assert_eq!((none.n_rows(), none.next_offset(Stream::Metrics)), (0, bytes.len() as u64));
    }

    fn array_line(key: &str, step: u64, shape: &[usize], vals: &[f32]) -> String {
        format!("{{\"step\":{step},\"t\":0.5,\"key\":\"{key}\",\"kind\":\"tensor\",\"shape\":{shape:?},\"b64\":\"{}\"}}\n", encode_f32(vals))
    }

    #[test]
    fn arrays_are_metadata_until_a_key_is_opened() {
        let mut text = String::new();
        for i in 0..10u64 {
            text += &array_line("w", i, &[2, 2], &[i as f32; 4]);
            text += &array_line("b", i, &[3], &[1.0, 2.0, i as f32]);
        }
        text += "{\"step\":1,\"key\":\"bad\",\"shape\":[9],\"b64\":\"AAAA\"}\n";
        let bytes = text.as_bytes();
        let mut s = RunStore::new();
        for c in bytes.chunks(77).enumerate() {
            s.ingest(Stream::Arrays, c.0 as u64 * 77, c.1);
        }
        let ks = s.array_keys();
        assert_eq!(ks.iter().map(|k| (k.key.as_str(), k.n_steps, k.open)).collect::<Vec<_>>(), vec![("w", 10, false), ("b", 10, false)]);
        assert_eq!(ks[0].shape, vec![2, 2]);
        assert!(s.array_records("w").is_none());
        let before = s.mem_bytes();
        assert_eq!(s.want_array_keys(["w"]), Some(0));
        assert_eq!(s.array_keys().len(), 0, "rebuilt by the replay");
        s.ingest(Stream::Arrays, 0, bytes);
        let recs = s.array_records("w").unwrap();
        assert_eq!((recs.len(), recs[3].step, recs[3].data.clone()), (10, 3, vec![3.0; 4]));
        assert!(s.array_records("b").is_none());
        assert!(s.mem_bytes() > before);
        assert_eq!(s.skipped_lines(), 1);
        assert_eq!(RunStore::array_pick(10, 4), vec![0, 3, 6, 9]);
        assert_eq!(RunStore::array_pick(3, 4), vec![0, 1, 2]);
    }

    #[test]
    fn events_keep_the_newest() {
        let mut text = String::new();
        for i in 0..(EVENTS_KEEP + 50) {
            text += &format!("{{\"step\":{i},\"t\":1.0,\"text\":\"e{i}\"}}\n");
        }
        let mut s = RunStore::new();
        for c in text.as_bytes().chunks(1000).enumerate() {
            s.ingest(Stream::Events, c.0 as u64 * 1000, c.1);
        }
        assert_eq!(s.events_total(), (EVENTS_KEEP + 50) as u64);
        let last = s.events_last(3);
        assert_eq!(last.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), vec![format!("e{}", EVENTS_KEEP + 47), format!("e{}", EVENTS_KEEP + 48), format!("e{}", EVENTS_KEEP + 49)]);
        assert_eq!(s.events_last(usize::MAX).len(), EVENTS_KEEP);
    }
}
