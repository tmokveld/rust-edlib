//! Two 64-bit columns per vector. Keep the previous Ph in place for SRI and
//! represent the negative carry by a mask: subtracting true adds one.

use super::Query;
use std::arch::aarch64::*;

#[inline]
pub(super) fn advance(group: &[Query], vectors: &mut [usize], row: &[usize], scores: &mut [usize]) {
    // SAFETY: the module requires target_feature=neon at compile time.
    unsafe {
        match group.len() {
            2 => column::<1>(group, vectors, row, scores),
            4 => column::<2>(group, vectors, row, scores),
            8 => column::<4>(group, vectors, row, scores),
            _ => unreachable!(),
        }
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn column<const V: usize>(
    group: &[Query],
    vectors: &mut [usize],
    row: &[usize],
    scores: &mut [usize],
) {
    let (pairs, _) = vectors.as_chunks_mut::<2>();
    let (planes, _) = pairs.as_chunks_mut::<V>();
    let (blocks, _) = planes.as_chunks_mut::<2>();
    let (masks, _) = row.as_chunks::<2>().0.as_chunks::<V>();
    let mut plus = [vdupq_n_u64(u64::MAX); V];
    let mut minus = [vdupq_n_u64(0); V];
    for ([p, m], eq) in blocks.iter_mut().zip(masks) {
        for j in 0..V {
            // SAFETY: the module gate guarantees 64-bit usize. Each load
            // reads exactly one initialized pair. Stores below use the same
            // exclusive pairs; the intrinsic does not require SIMD alignment.
            let (v, w, e) = unsafe {
                (
                    vld1q_u64(p[j].as_ptr().cast()),
                    vld1q_u64(m[j].as_ptr().cast()),
                    vld1q_u64(eq[j].as_ptr().cast()),
                )
            };
            let x = vorrq_u64(e, w);
            let base = vaddq_u64(v, vandq_u64(v, e));
            let sum = vsubq_u64(base, minus[j]);
            let ph = vornq_u64(w, vorrq_u64(sum, vorrq_u64(v, e)));
            let shifted = vsriq_n_u64::<63>(vshlq_n_u64::<1>(ph), plus[j]);
            let negative = veorq_u64(sum, vbicq_u64(v, e));
            // SAFETY: as for the loads above.
            unsafe {
                vst1q_u64(
                    p[j].as_mut_ptr().cast(),
                    vornq_u64(negative, vorrq_u64(x, shifted)),
                );
                vst1q_u64(m[j].as_mut_ptr().cast(), vandq_u64(x, shifted));
            }
            plus[j] = ph;
            minus[j] = if V <= 2 {
                // A local overflow generates a carry. Only an all-ones
                // sum propagates a carry from the previous word. This
                // leaves just one select on the loop-carried path.
                vbslq_u64(
                    vceqq_u64(base, vdupq_n_u64(u64::MAX)),
                    minus[j],
                    vcgtq_u64(v, base),
                )
            } else {
                // With four independent vectors the cheaper sign extraction
                // wins despite its longer dependency on the previous sum.
                let mh = vandq_u64(v, vornq_u64(e, sum));
                vreinterpretq_u64_s64(vshrq_n_s64::<63>(vreinterpretq_s64_u64(mh)))
            };
        }
    }
    for j in 0..V {
        let delta = vaddq_u64(minus[j], vshrq_n_u64::<63>(plus[j]));
        let mut pair = [0u64; 2];
        // SAFETY: two u64 lanes exactly fill the local array.
        unsafe { vst1q_u64(pair.as_mut_ptr(), delta) };
        for (i, d) in pair.into_iter().enumerate() {
            let score = &mut scores[group[2 * j + i].index];
            *score = score.wrapping_add(d as usize);
        }
    }
    #[cfg(feature = "neon-audit")]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| eprintln!("rust-edlib: executed neon incremental"));
    }
}
