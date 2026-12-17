//! Each existing 64-byte mask row holds two independent YMM vectors.
//! No cross-word carries or repacking. Skip a completely unused half-row.

use super::{ControlFlow, Masks, NARROW, Scan, WIDE, visit_hits};
use std::arch::x86_64::*;

x86_kernel!("avx2", true);

// Comparisons fill a lane with ones or zeros. Compress each halfword to a
// signed byte before extracting the bits; no BMI2 requirement. Zero-extend
// the byte movemask even if its last lane (the sign bit of i32) is set.
macro_rules! hit_mask {
    (byte, $flags:expr) => {
        _mm256_movemask_epi8($flags) as u32 as u64
    };
    (half, $flags:expr) => {{
        let flags = $flags;
        _mm_movemask_epi8(_mm_packs_epi16(
            _mm256_castsi256_si128(flags),
            _mm256_extracti128_si256::<1>(flags),
        )) as u64
    }};
    (narrow, $flags:expr) => {
        _mm256_movemask_ps(_mm256_castsi256_ps($flags)) as u64
    };
    (wide, $flags:expr) => {
        _mm256_movemask_pd(_mm256_castsi256_pd($flags)) as u64
    };
}

macro_rules! scan {
    ($name:ident, $word:ty, $n:tt, $splat:ident, $add:ident, $sub:ident,
     $equal:ident, $gt:ident) => {
        #[target_feature(enable = "avx2")]
        unsafe fn $name<const SUFFIX: bool>(
            scan: &Scan<'_>,
            masks: &[[$word; $n]],
            mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
        ) -> ControlFlow<()> {
            const LANES: usize = $n / 2;
            let batch = scan.batch;
            let (initial, score) = scan.initial();
            let ones = _mm256_set1_epi32(-1);
            let high = $splat(((1 as $word) << (batch.width - 1)) as _);
            // Scores are in 0..=width, so a signed greater-than suffices.
            let threshold = $splat((scan.k + 1) as _);
            for (group, table) in masks.chunks_exact(batch.rows).enumerate() {
                let (start, used, active) = scan.begin_group::<$n>(group, &mut visit)?;
                // Advance both occupied halves at the same end. A visitor
                // stopping on a hit in the second half must not have to wait
                // for a scan of the entire target by the first half.
                macro_rules! run {
                    ($halves:literal) => {{
                        let mut p = [$splat(initial as _); $halves];
                        let mut m = [_mm256_setzero_si256(); $halves];
                        let mut scores = [$splat(score as _); $halves];

                        macro_rules! hits {
                            ($threshold:expr) => {{
                                let mut mask = 0u64;
                                for j in 0..$halves {
                                    let flags = $gt($threshold, scores[j]);
                                    mask |= hit_mask!($name, flags) << (j * LANES);
                                }
                                mask & active
                            }};
                        }
                        macro_rules! report {
                            ($threshold:expr, $end:expr, $penalty:expr) => {{
                                let hits = hits!($threshold);
                                if hits != 0 {
                                    // SAFETY: each YMM holds exactly LANES initialized
                                    // integers. Half zero maps to the low hit bits.
                                    let values: [[$word; LANES]; $halves] =
                                        unsafe { std::mem::transmute(scores) };
                                    visit_hits(hits, active, values.as_flattened(), start,
                                               $end, $penalty, &mut visit)?;
                                }
                            }};
                        }
                        for (at, &byte) in scan.text.iter().enumerate() {
                            count!(columns: 1, words: LANES * $halves);
                            let row = &table[batch.indices[byte as usize] as usize];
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
                            }
                            #[cfg(feature = "avx2-audit")]
                            if group == 0 && at == 0 {
                                eprintln!("rust-edlib: executed avx2 {} lanes={LANES}", scan.role());
                            }
                            if !SUFFIX {
                                report!(threshold, at + 1, 0);
                            }
                        }
                        if SUFFIX {
                            // The running vectors already hold D(width,n). Walk
                            // up the final column, undoing one vertical delta per
                            // virtual end. No scalar popcounts or score spills.
                            for step in scan.suffix_steps() {
                                let possible = $splat((step.ceiling + 1) as _);
                                if hits!(possible) == 0 {
                                    break;
                                }
                                let bit = $splat(((1 as $word) << step.shift) as _);
                                for j in 0..$halves {
                                    let plus = $equal(_mm256_and_si256(m[j], bit), bit);
                                    let minus = $equal(_mm256_and_si256(p[j], bit), bit);
                                    scores[j] = $add(scores[j], $sub(minus, plus));
                                }
                                let cutoff = $splat((scan.k - step.penalty + 1) as _);
                                report!(cutoff, step.end, step.penalty);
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
    byte,
    u8,
    64,
    _mm256_set1_epi8,
    _mm256_add_epi8,
    _mm256_sub_epi8,
    _mm256_cmpeq_epi8,
    _mm256_cmpgt_epi8
);
scan!(
    half,
    u16,
    32,
    _mm256_set1_epi16,
    _mm256_add_epi16,
    _mm256_sub_epi16,
    _mm256_cmpeq_epi16,
    _mm256_cmpgt_epi16
);
scan!(
    narrow,
    u32,
    NARROW,
    _mm256_set1_epi32,
    _mm256_add_epi32,
    _mm256_sub_epi32,
    _mm256_cmpeq_epi32,
    _mm256_cmpgt_epi32
);
scan!(
    wide,
    u64,
    WIDE,
    _mm256_set1_epi64x,
    _mm256_add_epi64,
    _mm256_sub_epi64,
    _mm256_cmpeq_epi64,
    _mm256_cmpgt_epi64
);
