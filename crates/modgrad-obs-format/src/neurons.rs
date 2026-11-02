//! Schema 2 neuron sketch reader (design `docs/design/obs-neurons.md` §4.1,
//! the byte-exact spec). The writer is modgrad's `modgrad_ctm::sketch`; the
//! two meet at `testdata/obsn-v2.bin`, committed byte-identical in both
//! repos.
//!
//! [`Sketch::parse`] borrows the blob: it checks the header, the tables and
//! every column length against caps and the blob's length, then hands out
//! column *views*; values are decoded on access. The only allocations are
//! the layer and sink tables, bounded by the blob (each entry is at least
//! 12 bytes) and by [`MAX_LAYERS`] / [`MAX_SINKS`]. Nothing panics on any
//! input; a blob the writer would not produce (unknown flags, non-zero
//! padding or reserved bytes, trailing bytes) is an error.

use alloc::vec::Vec;
use core::fmt;

pub const MAGIC: [u8; 4] = *b"OBSN";
pub const SCHEMA: u32 = 2;
pub const HEADER_BYTES: usize = 88;
/// Empty exemplar or reader slot.
pub const EMPTY: u32 = u32::MAX;

pub const FLAG_SAMPLED: u32 = 1;
pub const FLAG_READERS: u32 = 2;
pub const FLAG_REGIMES: u32 = 4;
const FLAGS_KNOWN: u32 = FLAG_SAMPLED | FLAG_READERS | FLAG_REGIMES;

/// Caps (§4.1; the blob cap is the upload cap of §5).
pub const MAX_BLOB: usize = 256 << 20;
pub const MAX_LAYERS: u32 = 4096;
pub const MAX_SINKS: u32 = 4096;
pub const MAX_NAME: usize = 64;
pub const MAX_K: u32 = 1024;
pub const MAX_BINS: u32 = 4096;
pub const MAX_R: u32 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SketchError {
    /// The blob is shorter or longer than its header and tables say.
    Length { need: usize, have: usize },
    Magic,
    Schema(u32),
    Invalid(&'static str),
}

impl fmt::Display for SketchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { need, have } => write!(f, "sketch: length {have}, layout needs {need}"),
            Self::Magic => write!(f, "sketch: not an OBSN blob"),
            Self::Schema(s) => write!(f, "sketch: schema {s}, expected {SCHEMA}"),
            Self::Invalid(s) => write!(f, "sketch: invalid: {s}"),
        }
    }
}

/// IEEE 754 binary16 bits to f32 (exact; every f16 is an f32).
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = match exp {
        0 if man == 0 => sign,
        0 => {
            // Subnormal: man * 2^-24, renormalised.
            let shift = man.leading_zeros() - 21; // man has its top bit at 10 - (shift - 1)
            let m = (man << shift) & 0x3ff;
            sign | ((127 - 15 + 1 - shift) << 23) | (m << 13)
        }
        0x1f => sign | 0x7f80_0000 | (man << 13),
        _ => sign | ((exp + 127 - 15) << 23) | (man << 13),
    };
    f32::from_bits(bits)
}

/// `(probe index, position)` of an exemplar pointer; `None` for an empty slot.
pub fn unpack_idx(idx: u32, index_bits: u32) -> Option<(u32, u32)> {
    if idx == EMPTY { return None; }
    if index_bits >= 32 { return Some((idx, 0)); }
    Some((idx & ((1u32 << index_bits) - 1), idx >> index_bits))
}

const fn pad4(n: usize) -> usize { (n + 3) & !3 }

/// A little-endian column of fixed-width items.
#[derive(Debug, Clone, Copy)]
pub struct Col<'a> { bytes: &'a [u8], width: usize }

impl<'a> Col<'a> {
    pub fn len(&self) -> usize { self.bytes.len() / self.width }
    pub fn is_empty(&self) -> bool { self.bytes.is_empty() }
    /// The raw little-endian bytes (for a zero-copy typed array).
    pub fn bytes(&self) -> &'a [u8] { self.bytes }
    pub fn u32(&self, i: usize) -> Option<u32> {
        let at = i.checked_mul(4)?;
        let b = self.bytes.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn f32(&self, i: usize) -> Option<f32> { self.u32(i).map(f32::from_bits) }
    pub fn u16(&self, i: usize) -> Option<u16> {
        let at = i.checked_mul(2)?;
        let b = self.bytes.get(at..at.checked_add(2)?)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }
    pub fn f16(&self, i: usize) -> Option<f32> { self.u16(i).map(f16_to_f32) }
}

/// One layer's columns (rows are units; see §4.1). Absent optional
/// columns are empty.
#[derive(Debug, Clone)]
pub struct Layer<'a> {
    pub name: &'a str,
    pub n_units: u32,
    pub total_units: u32,
    /// Byte offset of the layer's first column in the blob.
    pub offset: usize,
    pub unit_idx: Col<'a>,
    pub pos_idx: Col<'a>,
    pub pos_val: Col<'a>,
    pub neg_idx: Col<'a>,
    pub neg_val: Col<'a>,
    pub hist_lo: Col<'a>,
    pub hist_hi: Col<'a>,
    pub hist: Col<'a>,
    pub stats: Col<'a>,
    pub r_partner: Col<'a>,
    pub r_weight: Col<'a>,
    pub regimes: Col<'a>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sink<'a> {
    pub name: &'a str,
    pub coord: u32,
    pub width: u32,
    pub share: f32,
}

#[derive(Debug, Clone)]
pub struct Sketch<'a> {
    pub step: u64,
    pub n_inputs: u64,
    pub flags: u32,
    pub k: u32,
    pub bins: u32,
    pub r: u32,
    pub index_bits: u32,
    pub probe_hash: [u8; 32],
    pub layers: Vec<Layer<'a>>,
    pub sinks: Vec<Sink<'a>>,
}

struct Cur<'a> { b: &'a [u8], at: usize }

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], SketchError> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len())
            .ok_or(SketchError::Length { need: self.at.saturating_add(n), have: self.b.len() })?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, SketchError> { let b = self.take(4)?; Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]])) }
    fn u64(&mut self) -> Result<u64, SketchError> { Ok(self.u32()? as u64 | (self.u32()? as u64) << 32) }
    fn pad(&mut self) -> Result<(), SketchError> {
        let p = pad4(self.at) - self.at;
        if self.take(p)?.iter().any(|&x| x != 0) { return Err(SketchError::Invalid("non-zero padding")); }
        Ok(())
    }
    fn name(&mut self, n: u32) -> Result<&'a str, SketchError> {
        let n = n as usize;
        if n == 0 || n > MAX_NAME { return Err(SketchError::Invalid("name length")); }
        let s = core::str::from_utf8(self.take(n)?).map_err(|_| SketchError::Invalid("name is not UTF-8"))?;
        self.pad()?;
        Ok(s)
    }
    /// A column of `n` items of `width` bytes, padded to 4.
    fn col(&mut self, n: usize, width: usize) -> Result<Col<'a>, SketchError> {
        let len = n.checked_mul(width).ok_or(SketchError::Invalid("size overflows"))?;
        let bytes = self.take(len)?;
        self.pad()?;
        Ok(Col { bytes, width })
    }
}

/// Byte length of one layer's columns, or None on overflow.
fn layer_bytes(n: usize, k: usize, bins: usize, r: usize, sampled: bool, regimes: bool) -> Option<usize> {
    let nk = n.checked_mul(k)?;
    let nr = n.checked_mul(r)?;
    let parts = [
        if sampled { n.checked_mul(4)? } else { 0 },
        nk.checked_mul(4)?.checked_mul(2)?,
        pad4(nk.checked_mul(2)?).checked_mul(2)?,
        n.checked_mul(8)?,
        n.checked_mul(bins)?.checked_mul(4)?,
        n.checked_mul(16)?,
        nr.checked_mul(4)?,
        pad4(nr.checked_mul(2)?),
        if regimes { n.checked_mul(16)? } else { 0 },
    ];
    parts.iter().try_fold(0usize, |a, &x| a.checked_add(x))
}

impl<'a> Sketch<'a> {
    pub fn sampled(&self) -> bool { self.flags & FLAG_SAMPLED != 0 }
    pub fn has_readers(&self) -> bool { self.flags & FLAG_READERS != 0 }
    pub fn has_regimes(&self) -> bool { self.flags & FLAG_REGIMES != 0 }

    pub fn parse(b: &'a [u8]) -> Result<Sketch<'a>, SketchError> {
        if b.len() > MAX_BLOB { return Err(SketchError::Invalid("blob over 256 MiB")); }
        if b.len() < HEADER_BYTES { return Err(SketchError::Length { need: HEADER_BYTES, have: b.len() }); }
        let mut c = Cur { b, at: 0 };
        if c.take(4)? != MAGIC { return Err(SketchError::Magic); }
        let schema = c.u32()?;
        if schema != SCHEMA { return Err(SketchError::Schema(schema)); }
        let (step, n_inputs) = (c.u64()?, c.u64()?);
        let (flags, n_layers, k, bins, r, index_bits, n_sinks, reserved) = (c.u32()?, c.u32()?, c.u32()?, c.u32()?, c.u32()?, c.u32()?, c.u32()?, c.u32()?);
        let mut probe_hash = [0u8; 32];
        probe_hash.copy_from_slice(c.take(32)?);
        if flags & !FLAGS_KNOWN != 0 { return Err(SketchError::Invalid("unknown flag bits")); }
        if reserved != 0 { return Err(SketchError::Invalid("reserved header field")); }
        if n_layers > MAX_LAYERS || n_sinks > MAX_SINKS || k > MAX_K || bins > MAX_BINS || r > MAX_R { return Err(SketchError::Invalid("count over cap")); }
        if !(1..=32).contains(&index_bits) { return Err(SketchError::Invalid("index_bits")); }
        if (flags & FLAG_READERS != 0) != (r > 0) { return Err(SketchError::Invalid("has_readers disagrees with r")); }
        let (sampled, regimes) = (flags & FLAG_SAMPLED != 0, flags & FLAG_REGIMES != 0);
        // The tables' minimum size is checked before their Vecs exist.
        let min_tables = n_layers as usize * 12 + n_sinks as usize * 16;
        if b.len() - c.at < min_tables { return Err(SketchError::Length { need: c.at + min_tables, have: b.len() }); }
        let mut heads = Vec::with_capacity(n_layers as usize);
        for _ in 0..n_layers {
            let (nl, n, total) = (c.u32()?, c.u32()?, c.u32()?);
            let name = c.name(nl)?;
            if total < n || (!sampled && total != n) { return Err(SketchError::Invalid("total_units")); }
            heads.push((name, n, total));
        }
        let mut sinks = Vec::with_capacity(n_sinks as usize);
        for _ in 0..n_sinks {
            let (nl, coord, width, share) = (c.u32()?, c.u32()?, c.u32()?, f32::from_bits(c.u32()?));
            sinks.push(Sink { name: c.name(nl)?, coord, width, share });
        }
        let (ku, bu, ru) = (k as usize, bins as usize, r as usize);
        let mut need = c.at;
        for &(_, n, _) in &heads {
            need = layer_bytes(n as usize, ku, bu, ru, sampled, regimes).and_then(|x| need.checked_add(x)).ok_or(SketchError::Invalid("size overflows"))?;
        }
        if need != b.len() { return Err(SketchError::Length { need, have: b.len() }); }
        let mut layers = Vec::with_capacity(heads.len());
        for (name, n, total_units) in heads {
            let nu = n as usize;
            let offset = c.at;
            let unit_idx = c.col(if sampled { nu } else { 0 }, 4)?;
            let l = Layer {
                name, n_units: n, total_units, offset, unit_idx,
                pos_idx: c.col(nu * ku, 4)?, pos_val: c.col(nu * ku, 2)?,
                neg_idx: c.col(nu * ku, 4)?, neg_val: c.col(nu * ku, 2)?,
                hist_lo: c.col(nu, 4)?, hist_hi: c.col(nu, 4)?,
                hist: c.col(nu * bu, 4)?, stats: c.col(nu * 4, 4)?,
                r_partner: c.col(nu * ru, 4)?, r_weight: c.col(nu * ru, 2)?,
                regimes: c.col(if regimes { nu * 4 } else { 0 }, 4)?,
            };
            let mut prev: Option<u32> = None;
            for i in 0..l.unit_idx.len() {
                let u = l.unit_idx.u32(i).ok_or(SketchError::Invalid("unit_idx"))?;
                if u >= total_units || prev.is_some_and(|p| p >= u) { return Err(SketchError::Invalid("unit_idx")); }
                prev = Some(u);
            }
            layers.push(l);
        }
        if c.at != b.len() { return Err(SketchError::Length { need: c.at, have: b.len() }); }
        Ok(Sketch { step, n_inputs, flags, k, bins, r, index_bits, probe_hash, layers, sinks })
    }
}
