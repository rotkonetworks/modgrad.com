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
//! * **Threaded.** With the `threads` feature a metrics range of at least two
//!   pieces is cut at line boundaries, the pieces are parsed in parallel
//!   (each by its own scanner, cells resolved to column indices), and the
//!   rows are applied in order: the same store as one thread makes, which a
//!   test pins ([`RunStore::set_piece_bytes`]).
//! * **Counted.** [`RowStats`]: rows, newest step and time of the metrics
//!   stream, as the same pass sees them; [`Census`] is the full count (keys,
//!   array records, events) for a run the dashboard has not opened.
//! * **Accounted.** [`RunStore::mem_bytes`] is what the store holds, so the
//!   tab can enforce a budget across runs.
//! * **Bounded inside `ingest`** (review r14). [`RunStore::set_budget`] is the most
//!   bytes this store may hold. A range is taken in stretches of at most
//!   [`STRETCH_LINES`] lines, and before each the store checks that the stretch
//!   fits (its lines times the cost of a row at the current column count, for
//!   arrays its records' metadata and data): the one that does not is cut at the
//!   last line that does, and the store is then [`RunStore::truncated`]: every
//!   stream stops, nothing more is kept. Nothing grows before the check, so a
//!   run of any width cannot take a page's worth of columns past the budget.
//!   At most [`MAX_WANTED_KEYS`] metric keys are wanted per store.
//! * **Ordered by sort, not by insertion.** A stretch of rows is sorted by step
//!   (stable: file order among equal steps, the later line wins), grouped, and
//!   merged into the columns in one pass, O(n log n) whatever the order of the
//!   steps (review r14: a descending history inserted every row at the front,
//!   400k rows took 19 s).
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

/// Piece size of the threaded metrics parse: small enough to spread an 8 MiB
/// page over every core, large enough that a piece outweighs its task.
pub const DEFAULT_PIECE_BYTES: usize = 256 << 10;

/// Metric keys one store materialises at most. A column costs 4 bytes a row, so the number of
/// columns times the rows is what the budget goes on; a run asked for more keys than this keeps
/// the first (review r14: 1,359 keys over 400k rows was 3.4 GB).
pub const MAX_WANTED_KEYS: usize = 256;

/// Lines of a metrics range taken between two checks of the budget, and the same for array
/// records (whose lines are large, so a stretch also stops at [`STRETCH_BYTES`]).
pub const STRETCH_LINES: usize = 16_384;
pub const STRETCH_ARRAY_LINES: usize = 1_024;
pub const STRETCH_BYTES: usize = 1 << 20;
/// A stretch that does not fit the budget is tried again at a quarter of the lines, down to this
/// many: the estimate counts every line as a row, so the store is cut only when even a stretch this
/// small cannot fit, which is within this many rows of the real limit.
pub const STRETCH_MIN_LINES: usize = 64;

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

    /// Merge a stretch of rows (file order, cells resolved to column indices) into the columns,
    /// with the history's semantics: the rows of one step are one row, a later line's cell
    /// replaces an earlier one's and its `t` is the row's `t`; a step with no wanted cell gets
    /// no slot (but updates the `t` of a slot it already has). Sort, group, then merge: the
    /// new slots are opened in every array in one backwards pass, O(n + m) with no copy of the
    /// columns (review r14: inserting each out-of-order row was O(n) per row).
    fn apply(&mut self, b: &PieceRows) {
        let n = b.steps.len();
        if n == 0 {
            return;
        }
        let mut order: Vec<u32> = (0..n as u32).collect();
        order.sort_by_key(|&i| b.steps[i as usize]);
        let cells_of = |i: usize| {
            let from = if i == 0 { 0 } else { b.ends[i - 1] };
            &b.cells[from..b.ends[i]]
        };
        let put = |cols: &mut Vec<(u32, Vec<f32>)>, at: usize, i: usize| {
            for &(c, v) in cells_of(i) {
                if c != u32::MAX {
                    cols[c as usize].1[at] = if v.is_nan() { f32::NAN } else { v as f32 };
                }
            }
        };
        // groups of equal steps; rows that already have a slot are updated now, the others wait
        let mut new_groups: Vec<(u64, std::ops::Range<usize>)> = Vec::new();
        let mut g = 0;
        while g < n {
            let step = b.steps[order[g] as usize];
            let mut e = g;
            while e < n && b.steps[order[e] as usize] == step {
                e += 1;
            }
            let last = order[e - 1] as usize;
            match self.steps.binary_search(&step) {
                Ok(at) => {
                    self.ts[at] = b.ts[last];
                    for &i in &order[g..e] {
                        put(&mut self.cols, at, i as usize);
                    }
                }
                Err(_) if order[g..e].iter().any(|&i| !cells_of(i as usize).is_empty()) => new_groups.push((step, g..e)),
                Err(_) => {}
            }
            g = e;
        }
        if new_groups.is_empty() {
            return;
        }
        let ins: Vec<usize> = new_groups.iter().map(|(step, _)| self.steps.partition_point(|s| s < step)).collect();
        open_gaps(&mut self.steps, &ins, 0);
        open_gaps(&mut self.ts, &ins, 0.0);
        for (_, c) in &mut self.cols {
            open_gaps(c, &ins, GAP);
        }
        for (j, (step, range)) in new_groups.iter().enumerate() {
            let at = ins[j] + j;
            self.steps[at] = *step;
            self.ts[at] = b.ts[order[range.end - 1] as usize];
            for &i in &order[range.clone()] {
                put(&mut self.cols, at, i as usize);
            }
        }
    }

    fn bytes(&self) -> usize {
        self.steps.capacity() * 8 + self.ts.capacity() * 8 + self.cols.iter().map(|c| c.1.capacity() * 4 + 32).sum::<usize>() + self.col_of.capacity() * 16
    }
}

/// Open a slot of `fill` before each of the (non-decreasing) old positions `ins`, shifting what
/// follows right, in one backwards pass; capacity grows by exactly the slots added.
fn open_gaps<T: Copy>(v: &mut Vec<T>, ins: &[usize], fill: T) {
    let old = v.len();
    v.reserve_exact(ins.len());
    v.resize(old + ins.len(), fill);
    let mut end = old;
    for j in (0..ins.len()).rev() {
        v.copy_within(ins[j]..end, ins[j] + j + 1);
        v[ins[j] + j] = fill;
        end = ins[j];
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

/// What the metrics stream's rows add up to, counted by the pass that
/// materialises the columns (no extra parse). `n_rows` counts a row whenever
/// its step differs from the previous row's (the index entry's rule);
/// `disordered` says a step went backwards, in which case `n_rows` counts a
/// returning step again.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RowStats {
    pub n_rows: usize,
    pub last_step: Option<u64>,
    pub last_t: Option<f64>,
    pub disordered: bool,
    prev: Option<u64>,
}

impl RowStats {
    fn note(&mut self, step: u64, t: f64) {
        if self.prev != Some(step) {
            self.n_rows += 1;
        }
        self.disordered |= self.prev.is_some_and(|p| step < p);
        self.prev = Some(step);
        self.last_step = self.last_step.max(Some(step));
        if t.is_finite() {
            self.last_t = Some(self.last_t.map_or(t, |a| a.max(t)));
        }
    }
}

/// Rows of one piece of a metrics range, cells resolved to column indices
/// (`u32::MAX`: no column).
#[derive(Default)]
struct PieceRows {
    skipped: usize,
    steps: Vec<u64>,
    ts: Vec<f64>,
    /// end of each row's cells in `cells`
    ends: Vec<usize>,
    cells: Vec<(u32, f64)>,
}

fn parse_piece(piece: &[u8], sel: &MetricSel, intern: &Interner, col_of: &[Option<usize>]) -> PieceRows {
    let mut sc = ChunkScanner::default();
    let mut out = PieceRows::default();
    sc.metrics(piece, sel, |step, t, cells| {
        out.steps.push(step);
        out.ts.push(t);
        for (k, v) in cells {
            let c = intern.get(k).and_then(|id| col_of.get(id as usize).copied().flatten()).map_or(u32::MAX, |c| c as u32);
            out.cells.push((c, *v));
        }
        out.ends.push(out.cells.len());
    });
    out.skipped = sc.skipped;
    out
}

/// `bytes` cut after newlines into pieces of about `piece` bytes; `bytes`
/// must end with a newline.
fn split_lines(bytes: &[u8], piece: usize) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let mut end = (at + piece.max(1)).min(bytes.len());
        if end < bytes.len() {
            end += bytes[end - 1..].iter().position(|&b| b == b'\n').map_or(bytes.len() - end, |i| i);
        }
        out.push(&bytes[at..end]);
        at = end;
    }
    out
}

/// The first stretch of `bytes`: up to `max_lines` lines or `max_bytes` bytes (at least one line),
/// cut after a newline, or the whole of `bytes` when it has fewer. Returns its length and the
/// number of lines it can complete or hold (a trailing partial line counts as one, and so does a
/// carried one that its first bytes complete).
fn stretch(bytes: &[u8], max_lines: usize, max_bytes: usize) -> (usize, usize) {
    let (mut end, mut lines) = (0, 0);
    while end < bytes.len() && lines < max_lines {
        let line_end = bytes[end..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |i| end + i + 1);
        if lines > 0 && line_end > max_bytes {
            break;
        }
        end = line_end;
        lines += 1;
        if end >= max_bytes {
            break;
        }
    }
    (end, lines + 1)
}

/// The part of `bytes` (which start at `offset`) that a stream read up to
/// `next` has not seen; `Err` is the answer when there is none (a gap, or
/// nothing new).
fn fresh(next: u64, offset: u64, bytes: &[u8]) -> Result<&[u8], Ingest> {
    if offset > next {
        return Err(Ingest::Refetch { from: next });
    }
    let chunk = &bytes[((next - offset) as usize).min(bytes.len())..];
    if chunk.is_empty() { Err(Ingest::Ok { next }) } else { Ok(chunk) }
}

/// The full count of a run, for the dashboard's run list: every metric key
/// with its number of points, the array keys with record count, kind and
/// newest shape, the number of events, and the [`RowStats`]. One streaming
/// pass over the three streams with nothing kept but the counts (it parses
/// every key of every row, so it is the slow way to learn a run; the
/// [`RunStore`] learns the rows, the newest step and its wanted keys' counts
/// from the pass that fills its columns). A key's count is exact for a
/// history whose steps never decrease (the index entry's in-order count).
#[derive(Default)]
pub struct Census {
    metrics: Cursor,
    arrays: Cursor,
    events: Cursor,
    /// key -> (points, newest step counted)
    keys: HashMap<String, (usize, Option<u64>)>,
    stats: RowStats,
    /// key -> (kind, newest shape, records)
    by_array: std::collections::BTreeMap<String, (String, Vec<usize>, usize)>,
    array_step: Option<u64>,
    n_events: usize,
    scratch: Vec<u8>,
    skipped: usize,
}

impl Census {
    pub fn new() -> Census {
        Census::default()
    }

    pub fn next_offset(&self, s: Stream) -> u64 {
        match s {
            Stream::Metrics => self.metrics.next,
            Stream::Arrays => self.arrays.next,
            Stream::Events => self.events.next,
        }
    }

    /// As [`RunStore::ingest`].
    pub fn ingest(&mut self, stream: Stream, offset: u64, bytes: &[u8]) -> Ingest {
        let chunk = match fresh(self.next_offset(stream), offset, bytes) {
            Ok(c) => c,
            Err(done) => return done,
        };
        match stream {
            Stream::Metrics => {
                self.metrics.next += chunk.len() as u64;
                let (keys, stats) = (&mut self.keys, &mut self.stats);
                self.metrics.scan.metrics(chunk, &MetricSel::All, |step, t, cells| {
                    stats.note(step, t);
                    for (k, _) in cells {
                        let e = match keys.get_mut(&**k) {
                            Some(e) => e,
                            None => keys.entry(k.to_string()).or_insert((0, None)),
                        };
                        if e.1 != Some(step) {
                            e.0 += 1;
                            e.1 = Some(step);
                        }
                    }
                });
            }
            Stream::Arrays => {
                self.arrays.next += chunk.len() as u64;
                let (by, last, scratch) = (&mut self.by_array, &mut self.array_step, &mut self.scratch);
                self.arrays.scan.lines(chunk, |line| {
                    parse_array_line(line, scratch, |_, _| true, false, |v| {
                        *last = (*last).max(Some(v.step));
                        match by.get_mut(v.key) {
                            Some((kind, shape, n)) => {
                                *kind = v.kind.to_string();
                                shape.clone_from(&v.shape);
                                *n += 1;
                            }
                            None => {
                                by.insert(v.key.to_string(), (v.kind.to_string(), v.shape.clone(), 1));
                            }
                        }
                    })
                });
            }
            Stream::Events => {
                self.events.next += chunk.len() as u64;
                let n = &mut self.n_events;
                self.events.scan.events(chunk, |_, _, _| *n += 1);
            }
        }
        Ingest::Ok { next: self.next_offset(stream) }
    }

    pub fn row_stats(&self) -> RowStats {
        self.stats
    }
    /// Newest step over rows and array records.
    pub fn last_step(&self) -> Option<u64> {
        self.stats.last_step.max(self.array_step)
    }
    /// `(key, points)` in name order.
    pub fn metric_counts(&self) -> Vec<(&str, usize)> {
        let mut v: Vec<(&str, usize)> = self.keys.iter().map(|(k, e)| (k.as_str(), e.0)).collect();
        v.sort_unstable();
        v
    }
    /// Array keys in name order.
    pub fn array_infos(&self) -> Vec<ArrayKeyInfo> {
        self.by_array.iter().map(|(k, (kind, shape, n))| ArrayKeyInfo { key: k.clone(), kind: kind.clone(), n_steps: *n, shape: shape.clone(), open: false }).collect()
    }
    pub fn n_events(&self) -> usize {
        self.n_events
    }
    pub fn skipped_lines(&self) -> usize {
        self.skipped + self.metrics.scan.skipped + self.arrays.scan.skipped + self.events.scan.skipped
    }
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
    stats: RowStats,
    /// metrics ranges of at least two of these are parsed in pieces (0: never)
    piece_bytes: usize,
    ev: VecDeque<EventRec>,
    ev_bytes: usize,
    ev_total: u64,
    /// Lines the parser skipped, over the three streams.
    pub skipped: usize,
    /// Most bytes the store may hold ([`RunStore::set_budget`]).
    budget: usize,
    /// The budget ran out: every stream has stopped (review r14).
    truncated: bool,
    /// Wanted keys refused past [`MAX_WANTED_KEYS`].
    refused: usize,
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
            stats: RowStats::default(),
            piece_bytes: if cfg!(feature = "threads") { DEFAULT_PIECE_BYTES } else { 0 },
            ev: VecDeque::new(),
            ev_bytes: 0,
            ev_total: 0,
            skipped: 0,
            budget: usize::MAX,
            truncated: false,
            refused: 0,
        }
    }

    /// The most bytes this store may hold (default: no limit). The tab gives each store what is
    /// left of its budget; [`RunStore::ingest`] stops, and the store is [`truncated`], rather than
    /// pass it (review r14).
    ///
    /// [`truncated`]: RunStore::truncated
    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
    }

    /// Whether the budget ran out: the store keeps what it had and takes nothing more.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Wanted keys refused because [`MAX_WANTED_KEYS`] were already wanted.
    pub fn refused_keys(&self) -> usize {
        self.refused
    }

    /// Whether `key` is a wanted column (asked for and not refused).
    pub fn wants(&self, key: &str) -> bool {
        self.want.contains(key)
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
            Stream::Metrics => {
                self.metrics.reset();
                self.stats = RowStats::default();
            }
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
        self.truncated = false;
    }

    /// Materialise `keys` (in addition to those already wanted). Returns the
    /// offset to refetch the metrics stream from when it was already read
    /// past the start (`Some(0)`): the new columns are filled by the replay.
    pub fn want_keys<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) -> Option<u64> {
        let mut added = false;
        for k in keys {
            if self.want.contains(k) {
                continue;
            }
            if self.want.len() >= MAX_WANTED_KEYS {
                self.refused += 1;
                continue;
            }
            self.want.insert(k.to_string());
            let id = self.intern.intern(k);
            self.rows.add_column(id);
            added = true;
        }
        if !added {
            return None;
        }
        self.sel = MetricSel::Keys(self.want.clone());
        if self.metrics.next > 0 {
            // the replay fills every column from nothing: the rows are dropped first, so the
            // new columns are not made as long as the old ones before they hold anything
            self.reset_stream(Stream::Metrics);
            self.rows = Rows::default();
            for id in self.want.iter().filter_map(|k| self.intern.get(k)).collect::<Vec<_>>() {
                self.rows.add_column(id);
            }
            self.truncated = false;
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
            self.truncated = false;
            Some(0)
        } else {
            None
        }
    }

    pub fn wanted_keys(&self) -> Vec<&str> {
        self.want.iter().map(String::as_str).collect()
    }

    /// Feed bytes `[offset, offset + bytes.len())` of `stream`.
    ///
    /// Once the store is [`truncated`](RunStore::truncated) nothing is taken and the answer is the
    /// stream's current offset, so a caller that loops until the stream is read must stop when the
    /// store says so.
    pub fn ingest(&mut self, stream: Stream, offset: u64, bytes: &[u8]) -> Ingest {
        let chunk = match fresh(self.cursor(stream).next, offset, bytes) {
            Ok(c) => c,
            Err(done) => return done,
        };
        if self.truncated {
            return Ingest::Ok { next: self.cursor(stream).next };
        }
        match stream {
            Stream::Metrics => {
                let mut at = 0;
                while at < chunk.len() && !self.truncated {
                    let per_row = 16 + 4 * self.rows.cols.len();
                    let (take, _) = self.fit(&chunk[at..], STRETCH_LINES, usize::MAX, |_, lines| lines.saturating_mul(per_row));
                    self.metrics.next += take as u64;
                    self.ingest_metrics(&chunk[at..at + take]);
                    at += take;
                }
            }
            Stream::Events => {
                if self.mem_bytes() > self.budget {
                    self.truncated = true;
                    return Ingest::Ok { next: self.cursor(stream).next };
                }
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
                let mut at = 0;
                while at < chunk.len() && !self.truncated {
                    // a record's metadata (key, kind, step, shape of at most MAX_SHAPE_DIMS) and, for an
                    // opened key, its data: at most the line's bytes decoded, twice over for the edges
                    let opened = !self.awant.is_empty();
                    let (take, taken_lines) = self.fit(&chunk[at..], STRETCH_ARRAY_LINES, STRETCH_BYTES, |bytes, lines| lines.saturating_mul(128).saturating_add(if opened { bytes.saturating_mul(2) } else { 0 }));
                    self.arrays.next += take as u64;
                    self.ingest_arrays(&chunk[at..at + take], taken_lines);
                    at += take;
                }
            }
        }
        let c = self.cursor(stream);
        Ingest::Ok { next: c.next }
    }

    /// The next stretch of `rest` to take: up to `max_lines` lines and `max_bytes` bytes, tried at a
    /// quarter of the lines (down to [`STRETCH_MIN_LINES`]) until `cost(bytes, lines)`, the most it
    /// may add, fits the budget. When even the smallest does not, the store is truncated and the
    /// lines that do fit are taken (possibly none). Returns the bytes to take and the lines in them.
    fn fit(&mut self, rest: &[u8], max_lines: usize, max_bytes: usize, cost: impl Fn(usize, usize) -> usize) -> (usize, usize) {
        let room = self.budget.saturating_sub(self.mem_bytes());
        let mut cap = max_lines;
        loop {
            let (end, lines) = stretch(rest, cap, max_bytes);
            if cost(end, lines) <= room {
                return (end, lines);
            }
            if cap <= STRETCH_MIN_LINES {
                break;
            }
            cap = (cap / 4).max(STRETCH_MIN_LINES);
        }
        self.truncated = true;
        // the longest prefix of whole lines that fits (a line is costed whole: bytes and one line)
        let end = stretch(rest, STRETCH_MIN_LINES, max_bytes).0;
        let (mut take, mut n) = (0, 0);
        for nl in rest[..end].iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1) {
            if cost(nl, n + 1) > room {
                break;
            }
            take = nl;
            n += 1;
        }
        (take, n)
    }

    fn ingest_arrays(&mut self, chunk: &[u8], lines: usize) {
        // exactly the room the stretch was checked for: a doubling push could jump past the budget
        self.ameta.reserve_exact(lines);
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

    /// Cells of a metrics range, in order, through the carrying scanner.
    fn metrics_serial(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        let (intern, stats, col_of) = (&self.intern, &mut self.stats, &self.rows.col_of);
        let mut batch = PieceRows::default();
        self.metrics.scan.metrics(chunk, &self.sel, |step, t, cells| {
            stats.note(step, t);
            batch.steps.push(step);
            batch.ts.push(t);
            for (k, v) in cells {
                let c = intern.get(k).and_then(|id| col_of.get(id as usize).copied().flatten()).map_or(u32::MAX, |c| c as u32);
                batch.cells.push((c, *v));
            }
            batch.ends.push(batch.cells.len());
        });
        self.rows.apply(&batch);
    }

    /// A metrics range. A large one is cut at line boundaries: the first line
    /// (which may complete a carried one) and the unfinished tail go through
    /// the scanner, the whole lines between them are split into pieces that
    /// parse independently (in parallel with `threads`) and are applied in
    /// order. A piece ends with a newline, so its scanner never carries and
    /// sees each line as a whole, which is what the carrying scanner does to
    /// a line inside one chunk: the rows, the skipped count and the store
    /// are those of [`RunStore::metrics_serial`].
    fn ingest_metrics(&mut self, chunk: &[u8]) {
        let piece = self.piece_bytes;
        if piece == 0 || chunk.len() < 2 * piece {
            return self.metrics_serial(chunk);
        }
        let Some(first) = chunk.iter().position(|&b| b == b'\n') else { return self.metrics_serial(chunk) };
        let (head, rest) = chunk.split_at(first + 1);
        let Some(last) = rest.iter().rposition(|&b| b == b'\n') else { return self.metrics_serial(chunk) };
        let (mid, tail) = rest.split_at(last + 1);
        self.metrics_serial(head);
        let pieces = split_lines(mid, piece);
        let (sel, intern, col_of) = (&self.sel, &self.intern, &self.rows.col_of[..]);
        let parse = |p: &&[u8]| parse_piece(p, sel, intern, col_of);
        #[cfg(feature = "threads")]
        let parsed: Vec<PieceRows> = {
            use rayon::prelude::*;
            pieces.par_iter().map(parse).collect()
        };
        #[cfg(not(feature = "threads"))]
        let parsed: Vec<PieceRows> = pieces.iter().map(parse).collect();
        for p in parsed {
            self.skipped += p.skipped;
            for i in 0..p.steps.len() {
                self.stats.note(p.steps[i], p.ts[i]);
            }
            self.rows.apply(&p);
        }
        self.metrics_serial(tail);
    }

    /// Cut metrics ranges of at least `2 * bytes` into pieces of about
    /// `bytes` (0: never). Parsing in pieces gives the same store; the knob
    /// exists for the tests and for a build that wants no pieces.
    pub fn set_piece_bytes(&mut self, bytes: usize) {
        self.piece_bytes = bytes;
    }

    /// Rows, newest step and time of the metrics stream read so far.
    pub fn row_stats(&self) -> RowStats {
        self.stats
    }

    /// Points of a wanted key: the rows that carry it (a logged null counts).
    pub fn key_count(&self, key: &str) -> Option<usize> {
        self.column(key).map(|c| c.iter().filter(|&&x| !is_gap(x)).count())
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

    fn feed(s: &mut RunStore, bytes: &[u8], page: impl Fn(usize) -> usize) {
        let (mut at, mut i) = (0, 0);
        while at < bytes.len() {
            let n = page(i).clamp(1, bytes.len() - at);
            assert_eq!(s.ingest(Stream::Metrics, at as u64, &bytes[at..at + n]), Ingest::Ok { next: (at + n) as u64 });
            at += n;
            i += 1;
        }
    }

    /// Equal by value (not by capacity): the rows, the columns, what was skipped, the counts.
    fn assert_same(a: &RunStore, b: &RunStore, keys: &[&str], what: &str) {
        assert_eq!(a.steps(), b.steps(), "{what}: steps");
        assert!(same(&a.times().iter().map(|&t| t as f32).collect::<Vec<_>>(), &b.times().iter().map(|&t| t as f32).collect::<Vec<_>>()) && a.times().len() == b.times().len(), "{what}: times");
        for k in keys {
            assert!(same(a.column(k).unwrap(), b.column(k).unwrap()), "{what}: column {k}");
        }
        assert_eq!(a.skipped_lines(), b.skipped_lines(), "{what}: skipped");
        assert_eq!(a.row_stats(), b.row_stats(), "{what}: stats");
        assert_eq!(a.next_offset(Stream::Metrics), b.next_offset(Stream::Metrics), "{what}: next");
    }

    #[test]
    fn pieces_make_the_serial_store() {
        let keys = ["loss", "lr", "grad/norm", "sparse", "nan", "missing"];
        for seed in 0..6u64 {
            let mut bytes = metrics_fixture(seed, 1500);
            let whole = bytes.len();
            if seed % 2 == 1 {
                bytes.extend_from_slice(b"{\"step\":99999,\"loss\":1"); // a torn tail
            }
            let mut one = RunStore::new();
            one.want_keys(keys.iter().copied());
            one.set_piece_bytes(0);
            feed(&mut one, &bytes, |_| 1 << 20);
            check(&one, &bytes[..whole], &keys);
            for piece in [1, 40, 300, 4096] {
                for (name, page) in [("one page", 1usize << 30), ("pages of 5000", 5000), ("pages of 1777", 1777)] {
                    let mut many = RunStore::new();
                    many.want_keys(keys.iter().copied());
                    many.set_piece_bytes(piece);
                    feed(&mut many, &bytes, |_| page);
                    assert_same(&one, &many, &keys, &format!("seed {seed}, piece {piece}, {name}"));
                }
                // ragged pages: lines cut anywhere, including inside the first and the last line of a page
                let mut rng = Lcg(seed * 7 + piece as u64);
                let sizes: Vec<usize> = (0..bytes.len()).map(|_| 1 + rng.below(9000) as usize).collect();
                let mut many = RunStore::new();
                many.want_keys(keys.iter().copied());
                many.set_piece_bytes(piece);
                feed(&mut many, &bytes, |i| sizes[i % sizes.len()]);
                assert_same(&one, &many, &keys, &format!("seed {seed}, piece {piece}, ragged"));
            }
        }
    }

    #[test]
    fn an_overlong_line_is_skipped_the_same_in_pieces() {
        let mut bytes = Vec::new();
        for i in 0..200 {
            bytes.extend_from_slice(format!("{{\"step\":{i},\"loss\":{i}.5}}\n").as_bytes());
            if i == 100 {
                bytes.extend_from_slice(b"{\"step\":100,\"pad\":\"");
                bytes.resize(bytes.len() + modgrad_obs_format::MAX_LINE_BYTES + 10, b'x');
                bytes.extend_from_slice(b"\",\"loss\":-1}\n");
            }
        }
        let mut one = RunStore::new();
        one.want_keys(["loss"]);
        one.set_piece_bytes(0);
        feed(&mut one, &bytes, |_| 3 << 20);
        let mut many = RunStore::new();
        many.want_keys(["loss"]);
        many.set_piece_bytes(512);
        feed(&mut many, &bytes, |_| 3 << 20);
        assert_eq!(one.skipped_lines(), 1);
        assert_same(&one, &many, &["loss"], "overlong");
        assert_eq!(many.n_rows(), 200);
    }

    #[test]
    fn row_stats_and_the_census_count_what_the_index_entry_counts() {
        let bytes = metrics_fixture(3, 600);
        let mut s = RunStore::new();
        s.want_keys(["loss", "acc"]);
        feed(&mut s, &bytes, |_| 700);
        let mut c = Census::new();
        for ch in bytes.chunks(555).enumerate() {
            c.ingest(Stream::Metrics, ch.0 as u64 * 555, ch.1);
        }
        assert_eq!(s.row_stats(), c.row_stats());
        // the in-order rule, by hand
        let mut sc = ChunkScanner::default();
        let (mut n, mut prev, mut last) = (0, None, None);
        let mut per: BTreeMap<String, (usize, Option<u64>)> = BTreeMap::new();
        sc.metrics(&bytes, &MetricSel::All, |step, _, cells| {
            if prev != Some(step) {
                n += 1;
            }
            prev = Some(step);
            last = last.max(Some(step));
            for (k, _) in cells {
                let e = per.entry(k.to_string()).or_insert((0, None));
                if e.1 != Some(step) {
                    e.0 += 1;
                    e.1 = Some(step);
                }
            }
        });
        assert_eq!((c.row_stats().n_rows, c.row_stats().last_step), (n, last));
        assert_eq!(c.metric_counts(), per.iter().map(|(k, v)| (k.as_str(), v.0)).collect::<Vec<_>>());
        assert!(c.row_stats().disordered, "the fixture goes backwards");
        // an in-order history: a wanted key's count is the census's, and rows with no wanted key still count
        let ordered: String = (0..50).map(|i| format!("{{\"step\":{i},\"t\":{i}.5,\"a\":1{}}}\n", if i % 3 == 0 { ",\"b\":2" } else { "" })).collect();
        let mut s = RunStore::new();
        s.want_keys(["b"]);
        s.ingest(Stream::Metrics, 0, ordered.as_bytes());
        let mut c = Census::new();
        c.ingest(Stream::Metrics, 0, ordered.as_bytes());
        assert_eq!((s.n_rows(), s.row_stats().n_rows, c.row_stats().n_rows), (17, 50, 50));
        assert_eq!((s.key_count("b"), c.metric_counts()), (Some(17), vec![("a", 50), ("b", 17)]));
        assert_eq!((c.row_stats().last_step, c.row_stats().last_t, c.row_stats().disordered), (Some(49), Some(49.5), false));
        // a replay (a key wanted late) restarts the stats
        assert_eq!(s.want_keys(["a"]), Some(0));
        assert_eq!(s.row_stats(), RowStats::default());
        // arrays and events
        let mut text = String::new();
        for i in 0..5u64 {
            text += &array_line("w", i * 2, &[2], &[1.0, 2.0]);
        }
        text += &array_line("w", 12, &[3], &[1.0, 2.0, 3.0]);
        text += &array_line("z", 3, &[1], &[1.0]);
        let mut c = Census::new();
        c.ingest(Stream::Arrays, 0, text.as_bytes());
        let evs: &[u8] = b"{\"step\":1,\"t\":1.0,\"text\":\"a\"}\nbad\n{\"step\":2,\"t\":1.0,\"text\":\"b\"}\n";
        c.ingest(Stream::Events, 0, evs);
        let infos = c.array_infos();
        assert_eq!(infos.iter().map(|k| (k.key.as_str(), k.n_steps, k.shape.clone(), k.kind.as_str())).collect::<Vec<_>>(), vec![("w", 6, vec![3], "tensor"), ("z", 1, vec![1], "tensor")]);
        assert_eq!((c.last_step(), c.n_events(), c.skipped_lines()), (Some(12), 2, 1));
        assert_eq!(c.ingest(Stream::Events, 100, b"x"), Ingest::Refetch { from: evs.len() as u64 });
    }

    /// Review r14-05: a history in descending (or shuffled) step order is merged by sort, not by
    /// inserting each row at the front. 400k rows must take well under a second in a release build
    /// (it was 19 s); the bound here is generous for a debug build (0.1 s release; the old code took 18.6 s). The columns equal the reference.
    #[test]
    fn descending_and_shuffled_steps_are_n_log_n() {
        let n = 400_000u64;
        let desc: String = (0..n).map(|i| format!("{{\"step\":{},\"t\":{i}.5,\"loss\":{}}}\n", n - i, i % 97)).collect();
        let mut s = RunStore::new();
        s.want_keys(["loss"]);
        let t0 = std::time::Instant::now();
        feed(&mut s, desc.as_bytes(), |_| 1 << 20);
        let took = t0.elapsed();
        assert!(took.as_secs_f64() < 5.0, "400k descending rows took {took:?}");
        assert_eq!(s.n_rows(), n as usize);
        assert!(s.steps().windows(2).all(|w| w[0] < w[1]), "steps are sorted");
        assert_eq!(s.steps()[0], 1);
        assert_eq!(s.column("loss").unwrap()[0], ((n - 1) % 97) as f32);
        // a shuffled stream with repeats equals the reference rows, whatever the page size
        let mut r = Lcg(7);
        let text: String = (0..50_000).map(|i| format!("{{\"step\":{},\"t\":{i},\"loss\":{i},\"b\":{}}}\n", r.below(20_000), i * 2)).collect();
        for page in [1usize << 30, 4096, 999] {
            let mut s = RunStore::new();
            s.want_keys(["loss", "b"]);
            feed(&mut s, text.as_bytes(), |_| page);
            check(&s, text.as_bytes(), &["loss", "b"]);
        }
    }

    /// Review r14-04: the budget is checked inside `ingest`, before any column grows, and a run that
    /// does not fit is cut at the last line that does. All three streams stop.
    #[test]
    fn the_budget_holds_inside_ingest_and_truncation_stops_every_stream() {
        // a wide run: 64 wanted keys, a page of 30k rows would be 30k x (16 + 256) = 8 MB
        let keys: Vec<String> = (0..64).map(|k| format!("layers/{k}/grad_norm")).collect();
        let text: String = (0..60_000).map(|i| format!("{{\"step\":{i},\"t\":{i},{}}}\n", keys.iter().map(|k| format!("\"{k}\":1.5")).collect::<Vec<_>>().join(","))).collect();
        let mut s = RunStore::new();
        s.want_keys(keys.iter().map(String::as_str));
        let budget = 4 << 20;
        s.set_budget(budget);
        let out = s.ingest(Stream::Metrics, 0, text.as_bytes());
        assert!(s.truncated(), "60k rows x 64 keys do not fit 4 MiB");
        assert!(s.mem_bytes() <= budget, "{} over the budget {budget}", s.mem_bytes());
        assert!(s.n_rows() > 1000, "what fit was kept: {}", s.n_rows());
        let Ingest::Ok { next } = out else { panic!("{out:?}") };
        assert!(next < text.len() as u64 && text.as_bytes()[next as usize - 1] == b'\n', "cut after a whole line");
        // the other streams are stopped too, and nothing is taken
        let a = array_line("w", 1, &[2], &[1.0, 2.0]);
        let e = "{\"step\":1,\"t\":1.0,\"text\":\"x\"}\n";
        assert_eq!(s.ingest(Stream::Arrays, 0, a.as_bytes()), Ingest::Ok { next: 0 });
        assert_eq!(s.ingest(Stream::Events, 0, e.as_bytes()), Ingest::Ok { next: 0 });
        assert_eq!((s.array_keys().len(), s.events_total()), (0, 0));
        assert_eq!(s.ingest(Stream::Metrics, next, &text.as_bytes()[next as usize..]), Ingest::Ok { next }, "metrics stay stopped");
        let rows = s.n_rows();
        // a replay with fewer keys starts over, within the budget again
        s.clear();
        assert!(!s.truncated() && s.n_rows() == 0);
        assert!(rows > 0);
    }

    /// Review r14-04/06: array records count toward the budget before they are kept.
    #[test]
    fn array_state_counts_toward_the_budget() {
        let text: String = (0..60_000u64).map(|i| array_line(&format!("k{}", i % 50), i, &[4], &[1.0; 4])).collect();
        let mut s = RunStore::new();
        s.set_budget(1 << 20);
        s.ingest(Stream::Arrays, 0, text.as_bytes());
        assert!(s.truncated());
        assert!(s.mem_bytes() <= 1 << 20, "{}", s.mem_bytes());
        assert!(!s.array_keys().is_empty());
        // opened keys' data counts too
        let mut s = RunStore::new();
        s.want_array_keys(["k1"]);
        s.set_budget(256 << 10);
        let big: String = (0..2_000u64).map(|i| array_line("k1", i, &[1000], &[0.5; 1000])).collect();
        s.ingest(Stream::Arrays, 0, big.as_bytes());
        assert!(s.truncated() && s.mem_bytes() <= 256 << 10, "{}", s.mem_bytes());
    }

    #[test]
    fn wanted_keys_are_capped() {
        let mut s = RunStore::new();
        let keys: Vec<String> = (0..MAX_WANTED_KEYS + 40).map(|i| format!("k{i}")).collect();
        s.want_keys(keys.iter().map(String::as_str));
        assert_eq!((s.wanted_keys().len(), s.refused_keys()), (MAX_WANTED_KEYS, 40));
        assert!(s.wants("k0") && !s.wants(&format!("k{}", MAX_WANTED_KEYS)));
        assert!(s.column(&format!("k{}", MAX_WANTED_KEYS + 1)).is_none());
    }

    #[cfg(feature = "threads")]
    #[test]
    fn rayon_pieces_make_the_serial_store_too() {
        // the same comparison with the real pool (cargo test --features threads)
        let keys = ["loss", "lr", "grad/norm", "sparse", "nan"];
        let bytes = metrics_fixture(11, 6000);
        let mut one = RunStore::new();
        one.want_keys(keys.iter().copied());
        one.set_piece_bytes(0);
        feed(&mut one, &bytes, |_| 1 << 20);
        let mut many = RunStore::new();
        many.want_keys(keys.iter().copied());
        many.set_piece_bytes(2000);
        feed(&mut many, &bytes, |_| 100_000);
        assert!(rayon::current_num_threads() >= 1);
        assert_same(&one, &many, &keys, "rayon");
    }
}
