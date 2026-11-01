//! Schema 2 neuron sketch reader (design `obs-neurons.md` §4.1) against the
//! cross-repo test vector `testdata/obsn-v2.bin`, written by modgrad's
//! `modgrad_ctm::sketch::test_vector()` and committed byte-identical there.
//! The values below are the ones that function spells out.

use modgrad_obs_format::neurons::{f16_to_f32, unpack_idx, Sketch, SketchError, EMPTY, FLAG_READERS, FLAG_REGIMES, FLAG_SAMPLED};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts this thread's allocated bytes while `TRACK` is on, so the
/// rejection test can show a lying header costs no large allocation.
struct Counting;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = TRACK.try_with(|t| if t.get() { let _ = BYTES.try_with(|b| b.set(b.get() + l.size())); });
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { System.dealloc(p, l) } }
}
#[global_allocator]
static A: Counting = Counting;

fn allocated<T>(f: impl FnOnce() -> T) -> (T, usize) {
    BYTES.with(|b| b.set(0));
    TRACK.with(|t| t.set(true));
    let out = f();
    TRACK.with(|t| t.set(false));
    (out, BYTES.with(|b| b.get()))
}

const VECTOR: &[u8] = include_bytes!("../testdata/obsn-v2.bin");

fn u32s(c: modgrad_obs_format::neurons::Col<'_>) -> Vec<u32> { (0..c.len()).map(|i| c.u32(i).unwrap()).collect() }
fn f32s(c: modgrad_obs_format::neurons::Col<'_>) -> Vec<f32> { (0..c.len()).map(|i| c.f32(i).unwrap()).collect() }
fn f16s(c: modgrad_obs_format::neurons::Col<'_>) -> Vec<f32> { (0..c.len()).map(|i| c.f16(i).unwrap()).collect() }

#[test]
fn test_vector_decodes_to_the_spelled_out_values() {
    assert_eq!(VECTOR.len(), 600);
    let s = Sketch::parse(VECTOR).unwrap();
    assert_eq!((s.step, s.n_inputs, s.k, s.bins, s.r, s.index_bits), (1234567890123, 77, 2, 3, 1, 28));
    assert_eq!(s.flags, FLAG_SAMPLED | FLAG_READERS | FLAG_REGIMES);
    let hash: Vec<u8> = (0..32u8).map(|i| i * 7 + 1).collect();
    assert_eq!(s.probe_hash.to_vec(), hash);
    assert_eq!(s.layers.len(), 2);

    let a = &s.layers[0];
    assert_eq!((a.name, a.n_units, a.total_units), ("a", 3, 10));
    assert_eq!(u32s(a.unit_idx), [1, 4, 9]);
    assert_eq!(u32s(a.pos_idx), [5 | 3 << 28, 6 | 1 << 28, 7, EMPTY, 0, 1]);
    assert_eq!(unpack_idx(a.pos_idx.u32(0).unwrap(), 28), Some((5, 3)));
    assert_eq!(unpack_idx(a.pos_idx.u32(3).unwrap(), 28), None);
    let pv = f16s(a.pos_val);
    assert_eq!(pv, [1.5, -0.25, 65504.0, 0.0, 0.0, -0.0]);
    assert!(pv[5].is_sign_negative() && !pv[4].is_sign_negative());
    assert_eq!(a.pos_val.u16(2), Some(0x7BFF));
    assert_eq!(u32s(a.neg_idx), [8, 9, EMPTY, EMPTY, 2 | 15 << 28, 3]);
    assert_eq!(f16s(a.neg_val), [-2.0, -1.0, 0.0, 0.0, -65504.0, 6.1035156e-5]);
    assert_eq!(a.neg_val.u16(5), Some(0x0400));
    assert_eq!(f32s(a.hist_lo), [-2.0, 0.0, -1e30]);
    assert_eq!(f32s(a.hist_hi), [1.5, 0.0, 1e30]);
    assert_eq!(u32s(a.hist), [1, 2, 3, 77, 0, 0, u32::MAX, 0, 1]);
    assert_eq!(f32s(a.stats), [0.1, 0.2, 0.3, 0.4, 0.0, 0.0, 0.0, 1.0, -1.0, 1e10, 0.5, 0.0]);
    assert_eq!(u32s(a.r_partner), [4, EMPTY, 0]);
    assert_eq!(f16s(a.r_weight), [0.5, 0.0, 3.0]);
    assert_eq!(u32s(a.regimes), [1, 2, 3, 4, 0, 0, 0, 77, 70, 0, 7, 0]);

    let m = &s.layers[1];
    assert_eq!((m.name, m.n_units, m.total_units), ("mlp.1", 2, 2));
    assert_eq!(u32s(m.unit_idx), [0, 1]);
    assert_eq!(u32s(m.pos_idx), [10, 11, 12, 13]);
    assert_eq!(m.pos_val.u16(0), Some(0x1419), "f16(0.001), round to nearest");
    assert_eq!(f16s(m.pos_val)[1..], [100.0, -3.0, 2.0]);
    assert_eq!(u32s(m.neg_idx), [EMPTY, EMPTY, 14, EMPTY]);
    assert_eq!(f16s(m.neg_val), [0.0, 0.0, -7.5, 0.0]);
    assert_eq!(f32s(m.hist_lo), [0.5, -3.0]);
    assert_eq!(f32s(m.hist_hi), [100.0, 2.0]);
    assert_eq!(u32s(m.hist), [0, 0, 77, 30, 30, 17]);
    assert_eq!(f32s(m.stats), [1.0, 2.0, 0.75, 0.0, -0.5, 4.0, 0.25, 0.125]);
    assert_eq!(u32s(m.r_partner), [1, 0]);
    assert_eq!(f16s(m.r_weight), [-1.0, 0.0078125]);
    assert_eq!(u32s(m.regimes), [0, 0, 0, 77, 77, 0, 0, 0]);

    // Accessors are total too: out-of-range indices are None, not a panic.
    assert_eq!((a.pos_idx.u32(usize::MAX), a.pos_val.u16(usize::MAX), a.stats.f32(12), a.r_weight.f16(3)), (None, None, None, None));
    assert_eq!(s.sinks.len(), 2);
    assert_eq!((s.sinks[0].name, s.sinks[0].coord, s.sinks[0].width, s.sinks[0].share), ("z", 3, 10, 0.375));
    assert_eq!((s.sinks[1].name, s.sinks[1].coord, s.sinks[1].width, s.sinks[1].share), ("sync_out", 0, 4096, 0.0));
    // Every u32/f32 column starts 4-aligned.
    for l in &s.layers {
        for c in [l.unit_idx, l.pos_idx, l.neg_idx, l.hist_lo, l.hist_hi, l.hist, l.stats, l.r_partner, l.regimes] {
            assert_eq!((c.bytes().as_ptr() as usize - VECTOR.as_ptr() as usize) % 4, 0);
        }
    }
}

#[test]
fn f16_decode_matches_known_bits() {
    for (bits, v) in [(0x3C00u16, 1.0f32), (0xC000, -2.0), (0x7BFF, 65504.0), (0x0400, 6.1035156e-5), (0x0001, 5.9604645e-8),
        (0x03FF, 6.097555e-5), (0x8001, -5.9604645e-8), (0x0000, 0.0), (0x3555, 0.33325195), (0x0200, 3.0517578e-5)] {
        assert_eq!(f16_to_f32(bits), v, "{bits:#06x}");
    }
    assert_eq!(f16_to_f32(0x7C00), f32::INFINITY);
    assert_eq!(f16_to_f32(0xFC00), f32::NEG_INFINITY);
    assert!(f16_to_f32(0x7E00).is_nan());
    assert!(f16_to_f32(0x8000).is_sign_negative());
    // Every finite f16 decodes to a value that is its own nearest f16:
    // monotone over the positive range.
    let mut prev = -1.0f32;
    for b in 0..0x7C00u16 { let v = f16_to_f32(b); assert!(v > prev, "{b:#x}"); prev = v; }
}

#[test]
fn rejects_bad_blobs_without_panicking_or_large_allocations() {
    let good = VECTOR.to_vec();
    let budget = 4096; // two small table Vecs at most
    for p in 0..good.len() {
        let (r, bytes) = allocated(|| Sketch::parse(&good[..p]).map(|_| ()));
        assert!(r.is_err(), "prefix {p}");
        assert!(bytes < budget, "prefix {p}: {bytes} B");
    }
    let mut long = good.clone();
    long.push(0);
    assert!(matches!(Sketch::parse(&long), Err(SketchError::Length { .. })));
    let patch = |off: usize, v: u32| { let mut b = good.clone(); b[off..off + 4].copy_from_slice(&v.to_le_bytes()); b };
    assert!(matches!(Sketch::parse(&patch(0, u32::from_le_bytes(*b"OBSM"))), Err(SketchError::Magic)));
    assert_eq!(Sketch::parse(&patch(4, 1)).err(), Some(SketchError::Schema(1)));
    assert_eq!(Sketch::parse(&patch(4, 3)).err(), Some(SketchError::Schema(3)));
    // Header counts (flags, n_layers, k, bins, r, index_bits, n_sinks,
    // reserved) and layer-table fields set to huge values: an error, with no
    // allocation proportional to the claim.
    // (total_units at 96 may be anything >= n_units in a sampled sketch; only 0 is bad.)
    assert!(Sketch::parse(&patch(96, u32::MAX)).is_ok());
    assert!(Sketch::parse(&patch(96, 0)).is_err());
    for off in [24, 28, 32, 36, 40, 44, 48, 52, 88, 92] {
        for v in [u32::MAX, 1 << 28, 1 << 20, 4096, 4097, 0] {
            let b = patch(off, v);
            if b == good { continue; }
            let (r, bytes) = allocated(|| Sketch::parse(&b).map(|_| ()));
            assert!(r.is_err(), "off {off} = {v}");
            assert!(bytes < budget, "off {off} = {v}: {bytes} B");
        }
    }
    // A header claiming 4096 layers of 2^28 units over a small blob.
    let mut big = good[..88].to_vec();
    big[28..32].copy_from_slice(&4096u32.to_le_bytes());
    for _ in 0..4096 { big.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 16, 0, 0, 0, 16, b'x', 0, 0, 0]); }
    let (r, bytes) = allocated(|| Sketch::parse(&big).map(|_| ()));
    assert!(matches!(r, Err(SketchError::Length { .. })), "{r:?}");
    assert!(bytes <= 4096 * 64, "{bytes} B: only the layer table");
    // Non-zero padding after the 1-byte name "a".
    let mut b = good.clone();
    b[101] = 1;
    assert_eq!(Sketch::parse(&b).err(), Some(SketchError::Invalid("non-zero padding")));
    // Random corruption: never a panic.
    let mut s = 0x1234_5678u64;
    for _ in 0..20000 {
        let mut b = good.clone();
        for _ in 0..3 {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let at = (s >> 33) as usize % b.len();
            b[at] = (s >> 13) as u8;
        }
        let _ = Sketch::parse(&b);
    }
}
