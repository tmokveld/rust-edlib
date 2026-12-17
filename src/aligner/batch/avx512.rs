//! One 64-byte profile row per ZMM. Each lane owns its entire Myers word,
//! so addition never crosses lanes. Only byte and halfword scans need BW.

use super::{ControlFlow, Masks, NARROW, Scan, WIDE, visit_hits};
use std::arch::x86_64::*;

x86_kernel!("avx512f", is_x86_feature_detected!("avx512bw"));

macro_rules! scan {
    ($name:ident, $word:ty, $n:tt, $features:tt, $isa:literal, $splat:ident,
     $add:ident, $test:ident, $inc:ident, $dec:ident, $le:ident) => {
        #[target_feature(enable = $features)]
        unsafe fn $name<const SUFFIX: bool>(
            scan: &Scan<'_>,
            masks: &[[$word; $n]],
            mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
        ) -> ControlFlow<()> {
            let batch = scan.batch;
            let (initial, score) = scan.initial();
            let high = $splat(((1 as $word) << (batch.width - 1)) as _);
            let one = $splat(1);
            // Signed comparisons are exact for infix scores in 0..=64.
            let cutoff = $splat(scan.k as _);
            for (group, table) in masks.chunks_exact(batch.rows).enumerate() {
                let (start, _, active) = scan.begin_group::<$n>(group, &mut visit)?;
                let mut p = $splat(initial as _);
                let mut m = _mm512_setzero_si512();
                let mut scores = $splat(score as _);
                macro_rules! report {
                    ($cutoff:expr, $end:expr, $penalty:expr) => {{
                        let hits = $le(active as _, scores, $cutoff) as u64;
                        if hits != 0 {
                            // SAFETY: exactly $n initialized integer lanes.
                            let values: [$word; $n] = unsafe { std::mem::transmute(scores) };
                            visit_hits(hits, active, &values, start, $end, $penalty, &mut visit)?;
                        }
                    }};
                }
                for (at, &byte) in scan.text.iter().enumerate() {
                    count!(columns: 1, words: $n);
                    let row = &table[batch.indices[byte as usize] as usize];
                    // SAFETY: pack initializes the whole 64-byte array even
                    // in the final group. Only live lanes may produce hits.
                    let eq = unsafe { _mm512_loadu_si512(row.as_ptr().cast()) };
                    let xv = _mm512_or_si512(eq, m);
                    let sum = $add(_mm512_and_si512(eq, p), p);
                    // Fold Xh = Eq | (sum ^ P) into each delta independently.
                    // Ternary logic is bitwise for every lane width:
                    // 0xd0 = a & (b | !c), 0xf1 = a | !(b | c).
                    let occupied = _mm512_or_si512(eq, p);
                    let mh = _mm512_ternarylogic_epi32::<0xd0>(p, eq, sum);
                    let ph = _mm512_ternarylogic_epi32::<0xf1>(m, occupied, sum);
                    scores = $inc(scores, $test(ph, high), scores, one);
                    scores = $dec(scores, $test(mh, high), scores, one);
                    let ph = $add(ph, ph);
                    p = _mm512_ternarylogic_epi32::<0xf1>($add(mh, mh), xv, ph);
                    m = _mm512_and_si512(xv, ph);
                    #[cfg(feature = "avx512-audit")]
                    if group == 0 && at == 0 {
                        eprintln!("rust-edlib: executed {} {} lanes={}", $isa, scan.role(), $n);
                    }
                    if !SUFFIX {
                        report!(cutoff, at + 1, 0);
                    }
                }
                if SUFFIX {
                    // Recover virtual scores from the running D(width,n)
                    // vector by undoing vertical deltas, without VPOPCNTDQ.
                    for step in scan.suffix_steps() {
                        let possible = $splat(step.ceiling as _);
                        if $le(active as _, scores, possible) == 0 {
                            break;
                        }
                        let bit = $splat(((1 as $word) << step.shift) as _);
                        scores = $inc(scores, $test(m, bit), scores, one);
                        scores = $dec(scores, $test(p, bit), scores, one);
                        let bound = $splat((scan.k - step.penalty) as _);
                        report!(bound, step.end, step.penalty);
                    }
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
    "avx512f,avx512bw",
    "avx512bw",
    _mm512_set1_epi8,
    _mm512_add_epi8,
    _mm512_test_epi8_mask,
    _mm512_mask_add_epi8,
    _mm512_mask_sub_epi8,
    _mm512_mask_cmple_epi8_mask
);
scan!(
    half,
    u16,
    32,
    "avx512f,avx512bw",
    "avx512bw",
    _mm512_set1_epi16,
    _mm512_add_epi16,
    _mm512_test_epi16_mask,
    _mm512_mask_add_epi16,
    _mm512_mask_sub_epi16,
    _mm512_mask_cmple_epi16_mask
);
scan!(
    narrow,
    u32,
    NARROW,
    "avx512f",
    "avx512f",
    _mm512_set1_epi32,
    _mm512_add_epi32,
    _mm512_test_epi32_mask,
    _mm512_mask_add_epi32,
    _mm512_mask_sub_epi32,
    _mm512_mask_cmple_epi32_mask
);
scan!(
    wide,
    u64,
    WIDE,
    "avx512f",
    "avx512f",
    _mm512_set1_epi64,
    _mm512_add_epi64,
    _mm512_test_epi64_mask,
    _mm512_mask_add_epi64,
    _mm512_mask_sub_epi64,
    _mm512_mask_cmple_epi64_mask
);
