//! wasm-bindgen exports of [`crate::RunStore`]. Offsets cross as `number`
//! (exact below 2^53); columns as typed arrays (`Float64Array` steps,
//! `Float32Array` values).

use crate::{Ingest, Stream};
use wasm_bindgen::prelude::*;

// The multithreaded module: `init_thread_pool(n)` (called once, by the run worker, before any
// ingest) starts n Web Workers over the shared memory. wasm-bindgen-rayon's helper worker
// imports this module again, so the build script points it at this file's name.
#[cfg(feature = "parallel")]
pub use wasm_bindgen_rayon::init_thread_pool;

/// Threads a parse can use: the rayon pool of the multithreaded module, else 1.
#[wasm_bindgen]
pub fn threads() -> usize {
    #[cfg(feature = "threads")]
    {
        rayon::current_num_threads()
    }
    #[cfg(not(feature = "threads"))]
    {
        1
    }
}

fn stream(s: &str) -> Result<Stream, JsError> {
    Stream::parse(s).ok_or_else(|| JsError::new(&format!("unknown stream {s:?} (metrics | arrays | events)")))
}

/// Result of [`RunStore::ingest`]: `ok` with the stream's new `next` offset,
/// or not ok with the offset to refetch from.
#[wasm_bindgen]
pub struct IngestOut {
    ok: bool,
    at: f64,
}

#[wasm_bindgen]
impl IngestOut {
    #[wasm_bindgen(getter)]
    pub fn ok(&self) -> bool {
        self.ok
    }
    /// Ok: where the next range starts. Not ok: where to refetch from.
    #[wasm_bindgen(getter)]
    pub fn at(&self) -> f64 {
        self.at
    }
}

#[wasm_bindgen]
pub struct Chart {
    inner: crate::Chart,
}

#[wasm_bindgen]
impl Chart {
    pub fn steps(&self) -> Vec<f64> {
        self.inner.steps.clone()
    }
    pub fn mean(&self) -> Vec<f64> {
        self.inner.mean.clone()
    }
    pub fn min(&self) -> Vec<f64> {
        self.inner.min.clone()
    }
    pub fn max(&self) -> Vec<f64> {
        self.inner.max.clone()
    }
    /// Points of the key in the range before downsampling.
    #[wasm_bindgen(getter)]
    pub fn n(&self) -> usize {
        self.inner.n
    }
}

#[wasm_bindgen]
pub struct RunStore {
    inner: crate::RunStore,
}

impl Default for RunStore {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl RunStore {
    #[wasm_bindgen(constructor)]
    pub fn new() -> RunStore {
        RunStore { inner: crate::RunStore::new() }
    }

    pub fn ingest(&mut self, stream_name: &str, offset: f64, bytes: &[u8]) -> Result<IngestOut, JsError> {
        if !(offset >= 0.0 && offset.fract() == 0.0) {
            return Err(JsError::new("offset must be a non-negative integer"));
        }
        Ok(match self.inner.ingest(stream(stream_name)?, offset as u64, bytes) {
            Ingest::Ok { next } => IngestOut { ok: true, at: next as f64 },
            Ingest::Refetch { from } => IngestOut { ok: false, at: from as f64 },
        })
    }

    pub fn next_offset(&self, stream_name: &str) -> Result<f64, JsError> {
        Ok(self.inner.next_offset(stream(stream_name)?) as f64)
    }

    pub fn reset_stream(&mut self, stream_name: &str) -> Result<(), JsError> {
        self.inner.reset_stream(stream(stream_name)?);
        Ok(())
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// Materialise these metric keys. Returns the metrics offset to refetch
    /// from (0), or -1 when nothing needs refetching.
    pub fn want_keys(&mut self, keys: Vec<String>) -> f64 {
        self.inner.want_keys(keys.iter().map(String::as_str)).map_or(-1.0, |o| o as f64)
    }

    /// Open array keys; as `want_keys` for the arrays stream.
    pub fn want_array_keys(&mut self, keys: Vec<String>) -> f64 {
        self.inner.want_array_keys(keys.iter().map(String::as_str)).map_or(-1.0, |o| o as f64)
    }

    pub fn rows(&self) -> usize {
        self.inner.n_rows()
    }

    /// The most bytes this store may hold; `ingest` stops at it (review r14).
    pub fn set_budget(&mut self, bytes: f64) {
        self.inner.set_budget(if bytes.is_finite() && bytes >= 0.0 { bytes as usize } else { usize::MAX });
    }

    /// The budget ran out: the store keeps what it had and every stream has stopped.
    pub fn truncated(&self) -> bool {
        self.inner.truncated()
    }

    /// Whether `key` is a column of this store (wanted and not refused past the per-store cap).
    pub fn wants(&self, key: &str) -> bool {
        self.inner.wants(key)
    }

    /// Columns this store materialises.
    pub fn wanted_count(&self) -> usize {
        self.inner.wanted_keys().len()
    }

    /// Wanted keys refused past the per-store cap.
    pub fn refused_keys(&self) -> usize {
        self.inner.refused_keys()
    }

    /// Cut metrics ranges of at least twice this many bytes into pieces of about this size and
    /// parse the pieces in parallel (0: never). The default is 256 KiB with threads, else never.
    pub fn set_piece_bytes(&mut self, bytes: usize) {
        self.inner.set_piece_bytes(bytes);
    }

    /// Rows, newest step and time of the metrics stream, counted by the pass that fills the
    /// columns: JSON `{"n_rows","last_step","last_t","disordered"}` (null when none).
    pub fn row_stats_json(&self) -> String {
        row_stats_value(&self.inner.row_stats()).to_string()
    }

    /// Points of a wanted key (a logged null counts), or undefined.
    pub fn key_count(&self, key: &str) -> Option<usize> {
        self.inner.key_count(key)
    }

    pub fn steps(&self) -> Vec<f64> {
        self.inner.steps().iter().map(|&s| s as f64).collect()
    }

    pub fn times(&self) -> Vec<f64> {
        self.inner.times().to_vec()
    }

    /// One wanted key's column (NaN for gaps), or undefined.
    pub fn column(&self, key: &str) -> Option<Vec<f32>> {
        self.inner.column(key).map(<[f32]>::to_vec)
    }

    /// Steps `from..=to` (NaN = open), at most `max_points`, by the analysis kernel.
    pub fn chart(&self, key: &str, from: f64, to: f64, max_points: usize) -> Option<Chart> {
        self.inner.chart(key, from, to, max_points).map(|inner| Chart { inner })
    }

    /// The newest `n` events as JSON `[{"step","t","text"}]` (`t` null when not finite).
    pub fn events_json(&self, n: usize) -> String {
        let v: Vec<serde_json::Value> = self.inner.events_last(n).into_iter().map(|e| serde_json::json!({"step": e.step, "t": if e.t.is_finite() { serde_json::json!(e.t) } else { serde_json::Value::Null }, "text": e.text})).collect();
        serde_json::Value::Array(v).to_string()
    }

    pub fn events_total(&self) -> f64 {
        self.inner.events_total() as f64
    }

    /// Array metadata as JSON `[{"key","kind","n_steps","shape","open"}]`.
    pub fn array_keys_json(&self) -> String {
        let v: Vec<serde_json::Value> = self.inner.array_keys().into_iter().map(|k| serde_json::json!({"key": k.key, "kind": k.kind, "n_steps": k.n_steps, "shape": k.shape, "open": k.open})).collect();
        serde_json::Value::Array(v).to_string()
    }

    /// An opened key as the server's `arrays/<key>` JSON (`kind`, `step`,
    /// `shape`, `b64`, and `labels_b64` / `edges` when present), at most
    /// `max_steps` records. Undefined when the key is not open.
    pub fn array_file_json(&self, key: &str, max_steps: usize) -> Option<String> {
        let recs = self.inner.array_records(key)?;
        let kind = self.inner.array_keys().into_iter().find(|k| k.key == key).map(|k| k.kind).unwrap_or_default();
        let pick = crate::RunStore::array_pick(recs.len(), max_steps);
        let r: Vec<&crate::ArrayRec> = pick.iter().map(|&i| &recs[i]).collect();
        let mut v = serde_json::json!({
            "key": key, "kind": kind,
            "step": r.iter().map(|a| a.step).collect::<Vec<_>>(),
            "shape": r.iter().map(|a| a.shape.clone()).collect::<Vec<_>>(),
            "b64": r.iter().map(|a| modgrad_obs_format::encode_f32(&a.data)).collect::<Vec<_>>(),
        });
        if kind == "histogram" {
            v["edges"] = serde_json::json!(r.iter().map(|a| a.edges.clone()).collect::<Vec<_>>());
        }
        if r.iter().any(|a| a.labels.is_some()) {
            v["labels_b64"] = serde_json::json!(r.iter().map(|a| a.labels.as_ref().map(|l| modgrad_obs_format::encode_f32(l))).collect::<Vec<_>>());
        }
        Some(v.to_string())
    }

    /// Bytes held, for the tab's budget.
    pub fn mem_bytes(&self) -> f64 {
        self.inner.mem_bytes() as f64
    }

    pub fn skipped_lines(&self) -> f64 {
        self.inner.skipped_lines() as f64
    }
}

fn row_stats_value(r: &crate::RowStats) -> serde_json::Value {
    serde_json::json!({ "n_rows": r.n_rows, "last_step": r.last_step, "last_t": r.last_t, "disordered": r.disordered })
}

/// The full count of a run (every key's points, array records, events), one streaming pass.
#[wasm_bindgen]
pub struct Census {
    inner: crate::Census,
}

impl Default for Census {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl Census {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Census {
        Census { inner: crate::Census::new() }
    }

    pub fn ingest(&mut self, stream_name: &str, offset: f64, bytes: &[u8]) -> Result<IngestOut, JsError> {
        if !(offset >= 0.0 && offset.fract() == 0.0) {
            return Err(JsError::new("offset must be a non-negative integer"));
        }
        Ok(match self.inner.ingest(stream(stream_name)?, offset as u64, bytes) {
            Ingest::Ok { next } => IngestOut { ok: true, at: next as f64 },
            Ingest::Refetch { from } => IngestOut { ok: false, at: from as f64 },
        })
    }

    pub fn next_offset(&self, stream_name: &str) -> Result<f64, JsError> {
        Ok(self.inner.next_offset(stream(stream_name)?) as f64)
    }

    /// `{"n_rows","last_step","last_t","n_events","skipped_lines","disordered","metrics":{key:n},
    /// "arrays":{key:{"kind","shape","n_steps"}}}`; `last_step` covers array records too.
    pub fn json(&self) -> String {
        let mut v = row_stats_value(&self.inner.row_stats());
        v["last_step"] = serde_json::json!(self.inner.last_step());
        v["n_events"] = serde_json::json!(self.inner.n_events());
        v["skipped_lines"] = serde_json::json!(self.inner.skipped_lines());
        let metrics: serde_json::Map<String, serde_json::Value> = self.inner.metric_counts().into_iter().map(|(k, n)| (k.to_string(), serde_json::json!(n))).collect();
        v["metrics"] = serde_json::Value::Object(metrics);
        let arrays: serde_json::Map<String, serde_json::Value> = self.inner.array_infos().into_iter().map(|k| (k.key, serde_json::json!({ "kind": k.kind, "shape": k.shape, "n_steps": k.n_steps }))).collect();
        v["arrays"] = serde_json::Value::Object(arrays);
        v.to_string()
    }
}
