//! Line formats of a modgrad-obs run and the one streaming, selective
//! parser for them (design `docs/design/obs-client-side.md` §4.1,
//! invariant 4). `no_std` + `alloc`, so the same code reads runs natively
//! (`modgrad-obs`, the server, the CLI) and in the browser as wasm.
//!
//! * [`MetricRow`], [`ArrayRecord`], [`EventRecord`], [`Sample`]: the
//!   records of `metrics.jsonl`, `arrays.jsonl`, `events.jsonl` and
//!   `samples.jsonl`.
//! * [`LineSplitter`]: lines out of byte chunks, carrying a partial line
//!   between chunks; the result does not depend on where chunks split.
//! * [`ChunkScanner`]: the splitter plus selective typed parsing (wanted
//!   keys only; arrays as metadata or data; events), with the skipped-line
//!   accounting of the old reader.
//! * [`encode_f32`] / [`decode_f32`]: the base64 little-endian f32 payload.
//! * [`neurons`]: the schema 2 binary neuron sketch reader
//!   (`docs/design/obs-neurons.md` §4.1), bounded and allocation-light.
//!
//! The file I/O, committed-length limits and the `RunData` collectors live
//! in `modgrad-obs`'s `stream` module, a thin wrapper over this crate.

#![no_std]
extern crate alloc;

pub mod neurons;
pub mod parse;
pub mod split;

pub use parse::{ArraySel, ArrayView, ChunkScanner, EventSel, MAX_LINE_BYTES, MetricSel, sample_meta_ok, f32s, parse_array_line, parse_event_line, parse_sample_head};
pub use split::{LineSplitter, Piece};

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum number of f32 elements accepted by one array record (256 Ki
/// elements = 1 MiB raw, ~1.4 MiB as base64).
pub const MAX_ARRAY_ELEMS: usize = 256 * 1024;

/// Dimensions one array record may declare (review r13: a shape of a million
/// size-1 dimensions has one element but becomes a million-entry list in every
/// index entry and arrays answer). Readers drop a record over it; writers refuse it.
pub const MAX_SHAPE_DIMS: usize = 8;

/// Bytes of an event's text (review r13). Writers cut longer text; readers drop a stored
/// event over it, so one event cannot be multiplied by the 200-event window.
pub const MAX_EVENT_TEXT: usize = 64 << 10;

/// Bytes of a sample's `meta` once serialised, and its nesting depth (review r13).
pub const MAX_SAMPLE_META_BYTES: usize = 64 << 10;
pub const MAX_META_DEPTH: usize = 16;

/// Reserved metric keys: `step` and `t` are not metrics.
pub const RESERVED_KEYS: [&str; 2] = ["step", "t"];

/// Elements of a shape, or None when the product overflows `usize`: a
/// wrapping product let a huge declared shape pass as a small one and
/// abort the server later (review r9).
pub fn shape_len(shape: &[usize]) -> Option<usize> {
    shape.iter().try_fold(1usize, |n, &d| n.checked_mul(d))
}

pub fn encode_f32(data: &[f32]) -> String {
    let bytes: Vec<u8> = data.iter().flat_map(|x| x.to_le_bytes()).collect();
    B64.encode(bytes)
}

pub fn decode_f32(b64: &str) -> Option<Vec<f32>> {
    let bytes = B64.decode(b64).ok()?;
    if bytes.len() % 4 != 0 {
        return None;
    }
    Some(f32s(&bytes))
}

#[derive(Debug, Clone)]
pub struct MetricRow {
    pub step: u64,
    pub t: f64,
    pub values: BTreeMap<String, f64>,
}

#[derive(Debug, Clone)]
pub struct ArrayRecord {
    pub step: u64,
    pub t: f64,
    pub key: String,
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
    /// `"tensor"` or `"histogram"`.
    pub kind: String,
    /// Histogram bin edges (`len == data.len() + 1`).
    pub edges: Option<Vec<f64>>,
    /// Per-point labels for `kind == "points"`.
    pub labels: Option<Vec<f32>>,
}

#[derive(Debug, Clone)]
pub struct EventRecord {
    pub step: u64,
    pub t: f64,
    pub text: String,
}

/// One text sample: what an SFT or RL run generated for a prompt at a step.
/// `key` names the stream (`train`, `eval/gsm8k`, ...; empty is written as
/// `"default"`); compare-across-steps matches samples by `(key, prompt)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub prompt: String,
    pub completion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reward: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// Anything else (sampling settings, ids, judge output), shown verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}
