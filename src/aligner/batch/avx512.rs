//! One 64-byte profile row per ZMM: sixteen short or eight long queries.
//! Each lane owns its entire Myers word, so addition never crosses lanes.

use super::{ControlFlow, Masks, NARROW, ShortInfixBatch, WIDE, visit_hits};
use std::arch::x86_64::*;

x86_kernel!("avx512f");

macro_rules! scan {
    ($name:ident, $word:ty, $n:ident, $splat:ident, $add:ident, $test:ident,
     $inc:ident, $dec:ident, $le:ident) => {
        #[target_feature(enable = "avx512f")]
        unsafe fn $name(
            batch: &ShortInfixBatch,
            masks: &[[$word; $n]],
            target: &[u8],
            k: usize,
            mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
        ) -> ControlFlow<()> {
            let high = $splat(((1 as $word) << (batch.width - 1)) as _);
            let initial = $splat(batch.width as _);
            let one = $splat(1);
            // Signed comparisons are exact for infix scores in 0..=64.
            let limit = $splat(k.min(batch.width) as _);
            for (group, table) in masks.chunks_exact(batch.rows).enumerate() {
                let (start, used) = batch.begin_group::<$n>(group, k, &mut visit)?;
                let active = (1u32 << used) - 1;
                let mut p = _mm512_set1_epi32(-1);
                let mut m = _mm512_setzero_si512();
                let mut scores = initial;
                for (at, &byte) in target.iter().enumerate() {
                    count!(columns: 1, words: $n);
                    let row = &table[batch.indices[byte as usize] as usize];
                    // SAFETY: pack initializes the whole 64-byte array even
                    // in the final group. Only live lanes may produce hits.
                    let eq = unsafe { _mm512_loadu_si512(row.as_ptr().cast()) };
                    let xv = _mm512_or_si512(eq, m);
                    let sum = $add(_mm512_and_si512(eq, p), p);
                    // Fold Xh = Eq | (sum ^ P) into each delta independently.
                    // Ternary logic is bitwise for either lane width:
                    // 0xd0 = a & (b | !c), 0xf1 = a | !(b | c).
                    let occupied = _mm512_or_si512(eq, p);
                    let mh = _mm512_ternarylogic_epi32::<0xd0>(p, eq, sum);
                    let ph = _mm512_ternarylogic_epi32::<0xf1>(m, occupied, sum);
                    scores = $inc(scores, $test(ph, high), scores, one);
                    scores = $dec(scores, $test(mh, high), scores, one);
                    let ph = $add(ph, ph);
                    p = _mm512_ternarylogic_epi32::<0xf1>($add(mh, mh), xv, ph);
                    m = _mm512_and_si512(xv, ph);
                    let hits = $le(active as _, scores, limit) as u32;
                    #[cfg(feature = "avx512-audit")]
                    if group == 0 && at == 0 {
                        eprintln!("rust-edlib: executed avx512f batch lanes={}", $n);
                    }
                    if hits != 0 {
                        // SAFETY: exactly $n initialized integer lanes.
                        let values: [$word; $n] = unsafe { std::mem::transmute(scores) };
                        visit_hits(hits, active, &values, start, at + 1, &mut visit)?;
                    }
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
    _mm512_set1_epi64,
    _mm512_add_epi64,
    _mm512_test_epi64_mask,
    _mm512_mask_add_epi64,
    _mm512_mask_sub_epi64,
    _mm512_mask_cmple_epi64_mask
);
