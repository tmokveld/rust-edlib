//! Eight consecutive Myers words of one global alignment per ZMM register.
//! Work a short strip of columns before spilling the vertical deltas. Only
//! horizontal boundary deltas need to travel between successive groups.

use super::{Band, Block, Deltas, Profile, Sequence};
use std::{arch::x86_64::*, ops::Range};

const STRIP: usize = 32;

// Either edge can round out to a whole word. A strip covers at most k
// diagonals of slack plus its column span and a predecessor row.
fn max_band_words(profile: &Profile, k: usize) -> usize {
    profile.blocks.min(band_extent(k).div_ceil(64))
}

fn band_extent(k: usize) -> usize {
    k + STRIP + 65
}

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
    fn detect() -> Option<Self> {
        is_x86_feature_detected!("avx512f").then_some(Self(()))
    }

    // Plan and execute with the same eligibility test. A split processes
    // only `stop` columns even though its target retains the full dimension.
    pub(super) fn select(profile: &Profile, stop: usize) -> Option<Self> {
        if profile.blocks > 1 && stop >= 16 {
            Self::detect()
        } else {
            None
        }
    }

    pub(super) fn trace_capacity(&self, profile: &Profile, k: usize) -> (usize, usize) {
        (
            max_band_words(profile, k),
            band_extent(k).wrapping_neg() % 64,
        )
    }

    /// Return the active word range or, on a miss, the number of target
    /// columns processed so the next score pass can estimate its band.
    pub(super) fn run<const RECORD: bool>(
        &self,
        profile: &Profile,
        target: Sequence<'_>,
        bound: usize,
        stop: usize,
        blocks: &mut Vec<Block>,
        purpose: &'static str,
        mut next: usize,
        mut record: impl FnMut(usize, Band<'_>) -> usize,
    ) -> Result<Range<usize>, usize> {
        let (m, n) = (profile.len, target.len());
        // Diagonals are query rows minus target columns. At the origin an
        // alignment through z needs at least |z| + |finish - z| edits.
        let finish = m as isize - n as isize;
        let k = bound.min(m.max(n));
        let left = finish - k as isize;
        let right = finish + k as isize;
        let mut low = left / 2; // left <= 0: round the lower edge up
        let mut high = right / 2;
        blocks.resize(profile.blocks, Block::new(0));
        let mut previous_end = 0;
        let mut saved = Vec::new();
        let mut active = 0..0;
        // A saved leaf needs all columns; checkpoints consume the live band.
        // Bound a saved tile's temporary space to 1 MiB or one band.
        let max_words = max_band_words(profile, k);
        let step = if RECORD {
            STRIP.min(((1 << 20) / size_of::<Block>() / max_words).max(1))
        } else {
            STRIP
        };
        if RECORD && saved.try_reserve_exact(step.min(stop) * max_words).is_err() {
            // The trace requests each successive column. End each strip
            // there and report its live band instead of saving a whole tile.
            return self.run::<false>(profile, target, bound, stop, blocks, purpose, next, record);
        }
        // Row zero (unknown symbols) cannot generate a minus carry except
        // in the final padded word, which has no successor. All other rows
        // qualify if each word has a match below bit 63. Check once per pass.
        let local_carries = profile.words[profile.blocks..]
            .iter()
            .all(|&eq| eq << 1 != 0);
        let mut start = 0;
        while start < stop {
            let mut width = step.min(stop - start);
            if !RECORD {
                width = width.min(next - start);
            }
            // Include the predecessor of the first possible row. Bound the
            // whole strip, not just its first or last column.
            let first = (start as isize + low - 1).max(0) as usize / 64;
            let end =
                (((start + width) as isize + high).clamp(0, m as isize) as usize).div_ceil(64);
            if first >= end {
                return Err(start);
            }
            active = first..end;
            // If the bottom grows again after a cut, its old slots are stale.
            // Seed them by extending a feasible path down the previous column.
            if previous_end < end {
                let mut bottom = if previous_end == 0 {
                    0
                } else {
                    blocks[previous_end - 1].score
                };
                for block in &mut blocks[previous_end..end] {
                    bottom += 64;
                    *block = Block::new(bottom);
                }
            }
            previous_end = end;
            let band = &mut blocks[active.clone()];
            count!(columns: width, words: width * band.len());
            if RECORD {
                saved.resize(width * band.len(), Block::new(0));
            }
            let mut rows = [std::ptr::null(); STRIP];
            for (j, row) in rows[..width].iter_mut().enumerate() {
                *row = profile.row(target.at(start + j))[active.clone()].as_ptr();
            }
            let rows = &rows[..width];
            // SAFETY: self witnesses AVX-512F, all rows span the band, and
            // saved has width dense columns when recording.
            unsafe {
                if local_carries {
                    strip::<RECORD, true>(band, rows, &mut saved);
                } else {
                    strip::<RECORD, false>(band, rows, &mut saved);
                }
            }
            #[cfg(feature = "avx512-audit")]
            if start == 0 {
                eprintln!(
                    "rust-edlib: executed avx512f {purpose} m={m} n={n} stop={stop} k={k} local={local_carries}"
                );
            }
            #[cfg(not(feature = "avx512-audit"))]
            let _ = purpose;
            if RECORD {
                for (j, column) in saved.chunks_exact(band.len()).enumerate() {
                    record(
                        start + j + 1,
                        Band {
                            first,
                            blocks: column,
                        },
                    );
                }
            } else if start + width == next {
                next = record(
                    next,
                    Band {
                        first,
                        blocks: band,
                    },
                );
            }
            start += width;
            // Every real cell in a word is within 63 of its bottom score.
            // Row zero can still be viable through column k.
            if start > k && band.iter().all(|b| b.score > k as isize + 63) {
                return Err(start);
            }
            if start < stop {
                // A path crossing this cut on diagonal x at cost s, then
                // visiting z, pays at least s + |z-x| + |finish-z|. Thus
                // left + (x+s) <= 2z <= right + (x-s). Across a column
                // scores change by at most one per row: both x+s and x-s
                // are nondecreasing. Only the two boundary scores are needed.
                let head = band[0];
                let top = head.score - head.p.count_ones() as isize + head.m.count_ones() as isize;
                let x_top = (first * 64) as isize - start as isize;
                let x_bottom = (end * 64) as isize - start as isize;
                // The padded bottom of a partial word only loosens the bound.
                low = low.max((left + (x_top + top) + 1) >> 1);
                high = high.min((right + (x_bottom - band[band.len() - 1].score)) >> 1);
                if finish < low || high < finish {
                    return Err(start);
                }
            }
        }
        Ok(active)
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

    fn assert_states(actual: &[Block], expected: &[Block]) {
        assert_eq!(actual.len(), expected.len());
        for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
            assert_eq!((a.p, a.m, a.score), (b.p, b.m, b.score), "block {i}");
        }
    }

    fn compare<const LOCAL: bool>(initial: &[Block], masks: &[Vec<u64>]) {
        let mut scalar = initial.to_vec();
        let mut expected = Vec::new();
        for row in masks {
            let mut carry = Deltas::ANCHORED;
            for (block, &eq) in scalar.iter_mut().zip(row) {
                carry = block.advance(eq, carry, 63);
            }
            expected.extend_from_slice(&scalar);
        }

        let rows: Vec<_> = masks.iter().map(|row| row.as_ptr()).collect();
        let mut blocks = initial.to_vec();
        let mut recorded = vec![Block::new(0); expected.len()];
        // Both calls are gated on AVX-512F; each row covers every block.
        unsafe { strip::<true, LOCAL>(&mut blocks, &rows, &mut recorded) };
        assert_states(&recorded, &expected);
        assert_states(&blocks, &scalar);
        blocks.copy_from_slice(initial);
        unsafe { strip::<false, LOCAL>(&mut blocks, &rows, &mut []) };
        assert_states(&blocks, &scalar);
    }

    #[test]
    fn strip_carries_match_scalar_columns() {
        if Kernel::detect().is_none() {
            return;
        }
        for words in [1, 7, 8, 9, 15, 16, 17] {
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
            for cols in [1, 7, 8, 31, STRIP] {
                compare::<false>(&initial, &masks[..cols]);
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
            compare::<true>(&initial, &masks);
        }
    }
}
