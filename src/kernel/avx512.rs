//! Eight consecutive Myers words of one global alignment per ZMM register.
//! Work a short strip of columns before spilling the vertical deltas. Only
//! horizontal boundary deltas need to travel between successive groups.

use super::{
    Block, Deltas,
    strips::{STRIP, Strip},
};
use std::arch::x86_64::*;

// The gather/scatter strides in strip() are in eight-byte fields.
const _: () = {
    assert!(size_of::<Block>() == 24);
    assert!(std::mem::offset_of!(Block, p) == 0);
    assert!(std::mem::offset_of!(Block, m) == 8);
    assert!(std::mem::offset_of!(Block, score) == 16);
};

/// The token can only be constructed after checking both CPU and OS support.
pub(super) struct Kernel(());

impl Kernel {
    pub(super) fn detect() -> Option<Self> {
        is_x86_feature_detected!("avx512f").then_some(Self(()))
    }

    pub(super) fn advance<const RECORD: bool>(&self, tile: Strip<'_, RECORD>, local: bool) {
        let (blocks, rows, saved) = tile.into_parts();
        // SAFETY: self witnesses AVX-512F. Strip guarantees complete rows,
        // at most STRIP columns and, when recording, dense output storage.
        unsafe {
            if local {
                strip::<RECORD, true>(blocks, rows, saved);
            } else {
                strip::<RECORD, false>(blocks, rows, saved);
            }
        }
    }
}

// Block is repr(C) on this target, with three consecutive eight-byte fields.
// Masked-off lanes of gathers, loads and scatters never access memory.
#[target_feature(enable = "avx512f")]
unsafe fn strip<const RECORD: bool, const LOCAL: bool>(
    blocks: &mut [Block],
    rows: &[*const u64],
    saved: &mut [Block],
) {
    let mut carry = [Deltas::ANCHORED; STRIP];
    let stride = _mm512_setr_epi64(0, 3, 6, 9, 12, 15, 18, 21);
    let zero = _mm512_setzero_si512();
    let ones = _mm512_set1_epi64(-1);
    let width = blocks.len();
    for (g, group) in blocks.chunks_mut(8).enumerate() {
        let offset = g * 8;
        let lanes = (255u16 >> (8 - group.len())) as u8;
        let base = group.as_mut_ptr().cast::<i64>();
        // SAFETY: for lane j < group.len(), base[3*j + field] is the
        // corresponding initialized field of group[j]. See layout above.
        let (mut p, mut m, mut s) = unsafe {
            (
                _mm512_mask_i64gather_epi64::<8>(zero, lanes, stride, base),
                _mm512_mask_i64gather_epi64::<8>(zero, lanes, stride, base.add(1)),
                _mm512_mask_i64gather_epi64::<8>(zero, lanes, stride, base.add(2)),
            )
        };
        for (j, &row) in rows.iter().enumerate() {
            // SAFETY: row points to width initialized words; the mask selects only this group.
            let eq = unsafe { _mm512_maskz_loadu_epi64(lanes, row.add(offset).cast()) };
            let xv = _mm512_or_si512(eq, m);
            let matched = _mm512_and_si512(eq, p);
            let p_only = _mm512_andnot_si512(eq, p);
            let sum0 = _mm512_add_epi64(matched, p);
            let occupied = _mm512_or_si512(eq, p);
            let positive =
                |sum| _mm512_or_si512(m, _mm512_andnot_si512(_mm512_or_si512(sum, occupied), ones));

            let (sum, hm) = if LOCAL {
                // An incoming carry reaches bit 63 only if the low 63 bits of
                // P + (Eq & P) are all ones: the summands must be complements
                // there. Since Eq & P is a subset of P, one match rules that
                // out. Both high deltas are then known before the word carry.
                let local_mh =
                    _mm512_and_si512(p, _mm512_or_si512(eq, _mm512_xor_si512(sum0, ones)));
                let high = _mm512_srli_epi64::<63>(local_mh);
                let incoming = _mm512_alignr_epi64::<7>(high, _mm512_set1_epi64(carry[j].m as i64));
                (_mm512_add_epi64(sum0, incoming), high)
            } else {
                // A word generates if (Eq & P) > !P and propagates if
                // P & !Eq == MAX. Ripple the seeds through propagating words;
                // bit 8 is the carry out of the last word.
                let generate =
                    u16::from(_mm512_cmplt_epu64_mask(_mm512_xor_si512(p, ones), matched));
                let propagate = u16::from(_mm512_cmpeq_epi64_mask(p_only, ones));
                let seeds = (generate << 1) | carry[j].m as u16;
                let prefix = propagate.wrapping_add(seeds) ^ propagate;
                let sum = _mm512_mask_add_epi64(sum0, prefix as u8, sum0, _mm512_set1_epi64(1));
                (sum, _mm512_maskz_set1_epi64((prefix >> 1) as u8, 1))
            };
            let ph = positive(sum);
            let hp = _mm512_srli_epi64::<63>(if LOCAL { positive(sum0) } else { ph });
            s = _mm512_add_epi64(s, _mm512_sub_epi64(hp, hm));
            let top = _mm512_set1_epi64(carry[j].p as i64);
            let ph = _mm512_or_si512(
                _mm512_slli_epi64::<1>(ph),
                _mm512_alignr_epi64::<7>(hp, top),
            );
            // Sum XOR both operands gives the carry into each bit: Mh
            // already shifted, including the carry from the preceding word.
            let mh = _mm512_xor_si512(sum, p_only);
            p = _mm512_or_si512(mh, _mm512_andnot_si512(_mm512_or_si512(xv, ph), ones));
            m = _mm512_and_si512(xv, ph);
            // Only full groups have a successor, whose top neighbor is lane 7.
            if offset + 8 < width {
                carry[j] = Deltas {
                    p: u64::from(_mm512_cmpneq_epi64_mask(hp, zero) >> 7),
                    m: u64::from(_mm512_cmpneq_epi64_mask(hm, zero) >> 7),
                };
            }
            if RECORD {
                // SAFETY: saved has rows.len() columns of width blocks each.
                let dst = saved[j * width + offset..].as_mut_ptr().cast::<i64>();
                unsafe { store(dst, stride, lanes, p, m, s) };
            }
        }
        // SAFETY: same group and mask as the gathers above.
        unsafe { store(base, stride, lanes, p, m, s) };
    }
}

#[target_feature(enable = "avx512f")]
unsafe fn store(base: *mut i64, stride: __m512i, lanes: u8, p: __m512i, m: __m512i, s: __m512i) {
    unsafe {
        _mm512_mask_i64scatter_epi64::<8>(base, lanes, stride, p);
        _mm512_mask_i64scatter_epi64::<8>(base.add(1), lanes, stride, m);
        _mm512_mask_i64scatter_epi64::<8>(base.add(2), lanes, stride, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::kernel::strips;

    #[test]
    fn strip_carries_match_scalar_columns() {
        let Some(cpu) = Kernel::detect() else { return };
        let engine = strips::Kernel::Avx512(cpu);
        for words in [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65,
        ] {
            let initial: Vec<_> = (1..=words).map(|w| Block::new((64 * w) as isize)).collect();
            let mut masks = vec![vec![0; words]; STRIP];
            for (j, row) in masks.iter_mut().enumerate() {
                for (i, eq) in row.iter_mut().enumerate() {
                    *eq = match j % 5 {
                        0 => u64::from(i == 0), // generate in word 0, propagate through the rest
                        1 => 0,
                        2 => 1 << 63,
                        3 => u64::MAX,
                        _ => 1u64 << ((i * 13 + j) % 64),
                    };
                }
            }
            for cols in [1, 7, 8, STRIP - 1, STRIP] {
                engine.compare(&initial, &masks[..cols], false);
            }
            for (j, row) in masks.iter_mut().enumerate() {
                if j % 3 == 1 {
                    row.fill(0); // unknown symbol: only the final word may have padding
                    row[words - 1] = u64::MAX << 59;
                } else {
                    for (i, eq) in row.iter_mut().enumerate() {
                        *eq |= 1u64 << ((i * 11 + j) % 63);
                    }
                }
            }
            engine.compare(&initial, &masks, true);
        }
    }
}
