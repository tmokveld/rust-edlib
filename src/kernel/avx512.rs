//! Eight consecutive Myers words per ZMM register. Strips amortize
//! gathers over many columns; infix transposes contiguous full groups.

use super::{
    Block, Deltas, advance_words,
    strips::{STRIP, Strip},
};
use std::arch::x86_64::*;

/// The token can only be constructed after checking both CPU and OS support.
pub(super) struct Kernel(());

impl Kernel {
    pub(super) fn detect() -> Option<Self> {
        is_x86_feature_detected!("avx512f").then_some(Self(()))
    }

    pub(super) fn column(
        &self,
        blocks: &mut [Block],
        row: &[u64],
        carry: &mut Deltas,
        local: bool,
    ) -> isize {
        // SAFETY: self witnesses CPU and OS support for AVX-512F.
        unsafe {
            if local {
                column::<true>(blocks, row, carry)
            } else {
                column::<false>(blocks, row, carry)
            }
        }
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
    let width = blocks.len();
    for (g, group) in blocks.chunks_mut(8).enumerate() {
        let offset = g * 8;
        let lanes = (255u16 >> (8 - group.len())) as u8;
        let base = group.as_mut_ptr().cast::<i64>();
        // SAFETY: for lane j < group.len(), base[3*j + field] is the
        // corresponding initialized field of group[j]. See strips.rs.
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
            let (hp, hm);
            (p, m, s, hp, hm) = step::<LOCAL>(p, m, s, eq, carry[j]);
            // Only full groups have a successor, whose top neighbor is lane 7.
            if offset + 8 < width {
                carry[j] = high(hp, hm);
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

#[inline]
#[target_feature(enable = "avx512f")]
fn high(hp: __m512i, hm: __m512i) -> Deltas {
    let zero = _mm512_setzero_si512();
    Deltas {
        p: u64::from(_mm512_cmpneq_epi64_mask(hp, zero) >> 7),
        m: u64::from(_mm512_cmpneq_epi64_mask(hm, zero) >> 7),
    }
}

// Indices 0..24 address the concatenation of three vectors. The mask
// marks indices >=16; VPERMQ uses only their low three bits.
#[inline]
#[target_feature(enable = "avx512f")]
fn permute(a: __m512i, b: __m512i, c: __m512i, indices: __m512i, third: u8) -> __m512i {
    _mm512_mask_permutexvar_epi64(_mm512_permutex2var_epi64(a, indices, b), third, indices, c)
}

#[target_feature(enable = "avx512f")]
fn column<const LOCAL: bool>(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
    debug_assert_eq!(blocks.len(), row.len());
    let (groups, tail) = blocks.as_chunks_mut::<8>();
    let (rows, rest) = row.as_chunks::<8>();
    for (group, masks) in groups.iter_mut().zip(rows) {
        let ptr = group.as_mut_ptr().cast::<__m512i>();
        // SAFETY: eight repr(C) blocks span 192 initialized bytes (see
        // strips.rs); masks holds exactly eight words. Unaligned throughout.
        let (a, b, c, eq) = unsafe {
            (
                _mm512_loadu_si512(ptr),
                _mm512_loadu_si512(ptr.add(1)),
                _mm512_loadu_si512(ptr.add(2)),
                _mm512_loadu_si512(masks.as_ptr().cast()),
            )
        };
        let p = permute(a, b, c, _mm512_setr_epi64(0, 3, 6, 9, 12, 15, 18, 21), 0xc0);
        let m = permute(
            a,
            b,
            c,
            _mm512_setr_epi64(1, 4, 7, 10, 13, 16, 19, 22),
            0xe0,
        );
        let s = permute(
            a,
            b,
            c,
            _mm512_setr_epi64(2, 5, 8, 11, 14, 17, 20, 23),
            0xe0,
        );
        let (p, m, s, hp, hm) = step::<LOCAL>(p, m, s, eq, *carry);
        *carry = high(hp, hm);
        let a = permute(p, m, s, _mm512_setr_epi64(0, 8, 16, 1, 9, 17, 2, 10), 0x24);
        let b = permute(
            p,
            m,
            s,
            _mm512_setr_epi64(18, 3, 11, 19, 4, 12, 20, 5),
            0x49,
        );
        let c = permute(
            p,
            m,
            s,
            _mm512_setr_epi64(13, 21, 6, 14, 22, 7, 15, 23),
            0x92,
        );
        // SAFETY: same exclusive group as the loads, all bit patterns valid.
        unsafe {
            _mm512_storeu_si512(ptr, a);
            _mm512_storeu_si512(ptr.add(1), b);
            _mm512_storeu_si512(ptr.add(2), c);
        }
    }
    if tail.is_empty() {
        groups.last().unwrap()[7].score
    } else {
        advance_words(tail, rest, carry)
    }
}

#[inline]
#[target_feature(enable = "avx512f")]
fn step<const LOCAL: bool>(
    p: __m512i,
    m: __m512i,
    s: __m512i,
    eq: __m512i,
    carry: Deltas,
) -> (__m512i, __m512i, __m512i, __m512i, __m512i) {
    let ones = _mm512_set1_epi64(-1);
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
        let local_mh = _mm512_and_si512(p, _mm512_or_si512(eq, _mm512_xor_si512(sum0, ones)));
        let high = _mm512_srli_epi64::<63>(local_mh);
        let incoming = _mm512_alignr_epi64::<7>(high, _mm512_set1_epi64(carry.m as i64));
        (_mm512_add_epi64(sum0, incoming), high)
    } else {
        // A word generates if (Eq & P) > !P and propagates if
        // P & !Eq == MAX. Ripple the seeds through propagating words;
        // bit 8 is the carry out of the last word.
        let generate = u16::from(_mm512_cmplt_epu64_mask(_mm512_xor_si512(p, ones), matched));
        let propagate = u16::from(_mm512_cmpeq_epi64_mask(p_only, ones));
        let seeds = (generate << 1) | carry.m as u16;
        let prefix = propagate.wrapping_add(seeds) ^ propagate;
        let sum = _mm512_mask_add_epi64(sum0, prefix as u8, sum0, _mm512_set1_epi64(1));
        (sum, _mm512_maskz_set1_epi64((prefix >> 1) as u8, 1))
    };
    let ph = positive(sum);
    let hp = _mm512_srli_epi64::<63>(if LOCAL { positive(sum0) } else { ph });
    let s = _mm512_add_epi64(s, _mm512_sub_epi64(hp, hm));
    let top = _mm512_set1_epi64(carry.p as i64);
    let ph = _mm512_or_si512(
        _mm512_slli_epi64::<1>(ph),
        _mm512_alignr_epi64::<7>(hp, top),
    );
    // Sum XOR both operands gives the carry into each bit: Mh
    // already shifted, including the carry from the preceding word.
    let mh = _mm512_xor_si512(sum, p_only);
    let p = _mm512_or_si512(mh, _mm512_andnot_si512(_mm512_or_si512(xv, ph), ones));
    let m = _mm512_and_si512(xv, ph);
    (p, m, s, hp, hm)
}

#[target_feature(enable = "avx512f")]
unsafe fn store(base: *mut i64, stride: __m512i, lanes: u8, p: __m512i, m: __m512i, s: __m512i) {
    unsafe {
        _mm512_mask_i64scatter_epi64::<8>(base, lanes, stride, p);
        _mm512_mask_i64scatter_epi64::<8>(base.add(1), lanes, stride, m);
        _mm512_mask_i64scatter_epi64::<8>(base.add(2), lanes, stride, s);
    }
}

#[inline]
#[target_feature(enable = "avx512f")]
pub(crate) fn signs<const LOCAL: bool>(
    p: &mut [u128; 4],
    m: &mut [u128; 4],
    eq: &[u128; 4],
    top: (u8, u8),
) -> (u8, u8) {
    let carry = Deltas {
        p: u64::from(top.0),
        m: u64::from(top.1),
    };
    // SAFETY: four consecutive u128s are eight initialized little-endian
    // u64 lanes. No padding, overread or vector alignment requirement.
    let bottom = unsafe {
        let (pos, neg, _, hp, hm) = step::<LOCAL>(
            std::mem::transmute(*p),
            std::mem::transmute(*m),
            _mm512_setzero_si512(),
            std::mem::transmute(*eq),
            carry,
        );
        *p = std::mem::transmute(pos);
        *m = std::mem::transmute(neg);
        high(hp, hm)
    };
    (bottom.p as u8, bottom.m as u8)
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
