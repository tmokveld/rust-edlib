//! Each existing 64-byte mask row holds two independent YMM vectors.
//! No cross-word carries or repacking. Skip a completely unused half-row.

use super::{ControlFlow, Masks, NARROW, ShortInfixBatch, WIDE, visit_hits};
use std::arch::x86_64::*;

x86_kernel!("avx2");

macro_rules! scan {
    ($name:ident, $word:ty, $n:ident, $splat:ident, $add:ident, $sub:ident,
     $equal:ident, $gt:ident, $bits:ident, $cast:ident) => {
        #[target_feature(enable = "avx2")]
        unsafe fn $name(
            batch: &ShortInfixBatch,
            masks: &[[$word; $n]],
            target: &[u8],
            k: usize,
            mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
        ) -> ControlFlow<()> {
            const LANES: usize = $n / 2;
            let ones = _mm256_set1_epi32(-1);
            let high = $splat((1 as $word).wrapping_shl(batch.width as u32 - 1) as _);
            // Scores lie in 0..=64, so a signed greater-than suffices.
            let threshold = $splat((k.min(batch.width) + 1) as _);
            for (group, table) in masks.chunks_exact(batch.rows).enumerate() {
                let (start, used) = batch.begin_group::<$n>(group, k, &mut visit)?;
                let active = (1u32 << used) - 1;
                // Advance both occupied halves at the same end. A visitor
                // stopping on a hit in the second half must not have to wait
                // for a scan of the entire target by the first half.
                macro_rules! run {
                    ($halves:literal) => {{
                        let mut p = [ones; $halves];
                        let mut m = [_mm256_setzero_si256(); $halves];
                        let mut scores = [$splat(batch.width as _); $halves];
                        for (at, &byte) in target.iter().enumerate() {
                            count!(columns: 1, words: LANES * $halves);
                            let row = &table[batch.indices[byte as usize] as usize];
                            let mut hits = 0;
                            for j in 0..$halves {
                                // SAFETY: the complete 2*LANES mask row is initialized.
                                // j is 0 or 1, and an unaligned load is sufficient.
                                let eq = unsafe {
                                    _mm256_loadu_si256(row.as_ptr().add(j * LANES).cast())
                                };
                                let xv = _mm256_or_si256(eq, m[j]);
                                let matched = _mm256_and_si256(eq, p[j]);
                                let sum = $add(matched, p[j]);
                                let occupied = _mm256_or_si256(eq, p[j]);
                                let mh = _mm256_or_si256(matched, _mm256_andnot_si256(sum, p[j]));
                                let ph = _mm256_or_si256(
                                    m[j],
                                    _mm256_xor_si256(_mm256_or_si256(occupied, sum), ones),
                                );
                                // True comparisons are -1: add the negative
                                // mask and subtract the positive one.
                                let plus = $equal(_mm256_and_si256(ph, high), high);
                                let minus = $equal(_mm256_and_si256(mh, high), high);
                                scores[j] = $add(scores[j], $sub(minus, plus));
                                let ph = $add(ph, ph);
                                // XOR the sum with its operands to recover the
                                // carries into each bit (Mh << 1). Infix lanes
                                // have no incoming carry at bit zero.
                                let shifted = _mm256_xor_si256(sum, _mm256_andnot_si256(eq, p[j]));
                                p[j] = _mm256_or_si256(
                                    shifted,
                                    _mm256_xor_si256(_mm256_or_si256(xv, ph), ones),
                                );
                                m[j] = _mm256_and_si256(xv, ph);
                                let mask = $bits($cast($gt(threshold, scores[j]))) as u32;
                                hits |= mask << (j * LANES);
                            }
                            #[cfg(feature = "avx2-audit")]
                            if group == 0 && at == 0 {
                                eprintln!("rust-edlib: executed avx2 batch lanes={LANES}");
                            }
                            hits &= active;
                            if hits != 0 {
                                // SAFETY: each YMM holds exactly LANES initialized
                                // integers. Half zero maps to the low hit bits.
                                let values: [[$word; LANES]; $halves] =
                                    unsafe { std::mem::transmute(scores) };
                                visit_hits(
                                    hits, active, values.as_flattened(), start, at + 1, &mut visit,
                                )?;
                            }
                        }
                    }};
                }
                if used <= LANES {
                    run!(1);
                } else {
                    run!(2);
                }
            }
            ControlFlow::Continue(())
        }
    };
}

scan!(
    narrow,
    u32,
    NARROW,
    _mm256_set1_epi32,
    _mm256_add_epi32,
    _mm256_sub_epi32,
    _mm256_cmpeq_epi32,
    _mm256_cmpgt_epi32,
    _mm256_movemask_ps,
    _mm256_castsi256_ps
);
scan!(
    wide,
    u64,
    WIDE,
    _mm256_set1_epi64x,
    _mm256_add_epi64,
    _mm256_sub_epi64,
    _mm256_cmpeq_epi64,
    _mm256_cmpgt_epi64,
    _mm256_movemask_pd,
    _mm256_castsi256_pd
);
