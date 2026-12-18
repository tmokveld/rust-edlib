//! Each group packs independent queries. Several vectors in flight hide the
//! latency of the addition from one word to the next. Carries stay in-lane.

use super::{BITS, IncrementalGlobal, Query};

#[cfg(all(
    feature = "neon",
    target_arch = "aarch64",
    target_pointer_width = "64",
    target_feature = "neon"
))]
#[allow(unsafe_code)]
mod neon;

pub(super) type Advance = fn(&IncrementalGlobal, &mut [usize], &[usize]);

// Cache the choice in the immutable profile. Even the portable loop uses
// independent lanes: LLVM can issue baseline vector instructions for them.
pub(super) fn select(_count: usize) -> (usize, Advance) {
    #[cfg(all(
        target_arch = "x86_64",
        target_pointer_width = "64",
        any(feature = "avx2", feature = "avx512")
    ))]
    if let Some(kernel) = x86::detect(_count) {
        return (16, kernel);
    }
    (8, column::<false>)
}

#[cfg(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    any(feature = "avx2", feature = "avx512")
))]
#[allow(unsafe_code)]
mod x86 {
    use super::*;

    pub(super) fn detect(count: usize) -> Option<Advance> {
        #[cfg(feature = "avx512")]
        if count >= 8 && is_x86_feature_detected!("avx512f") {
            #[target_feature(enable = "avx512f")]
            fn wide(profile: &IncrementalGlobal, data: &mut [usize], row: &[usize]) {
                column::<true>(profile, data, row);
                #[cfg(feature = "avx512-audit")]
                {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| eprintln!("rust-edlib: executed avx512f incremental"));
                }
            }
            // SAFETY: this closure is only constructed after checking CPU
            // and OS support for AVX-512F. All memory accesses are safe Rust.
            return Some(|p, d, r| unsafe { wide(p, d, r) });
        }
        #[cfg(feature = "avx2")]
        if count >= 4 && is_x86_feature_detected!("avx2") {
            #[target_feature(enable = "avx2")]
            fn narrow(profile: &IncrementalGlobal, data: &mut [usize], row: &[usize]) {
                column::<true>(profile, data, row);
                #[cfg(feature = "avx2-audit")]
                {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| eprintln!("rust-edlib: executed avx2 incremental"));
                }
            }
            // SAFETY: as above, with the corresponding AVX2 check.
            return Some(|p, d, r| unsafe { narrow(p, d, r) });
        }
        None
    }
}

#[inline(always)]
fn column<const WIDE: bool>(profile: &IncrementalGlobal, data: &mut [usize], row: &[usize]) {
    let (scores, mut vectors) = data.split_at_mut(profile.queries.len());
    if profile.short {
        let (positive, negative) = vectors.split_at_mut(scores.len());
        for (((score, p), m), &eq) in scores.iter_mut().zip(positive).zip(negative).zip(row) {
            let x = eq | *m;
            let (ph, mh) = crate::kernel::horizontal(eq as u64, *p as u64, *m as u64);
            let (ph, mh) = (ph as usize, mh as usize);
            *score += ph >> (BITS - 1);
            *score -= mh >> (BITS - 1);
            let shifted = (ph << 1) | 1;
            *p = (mh << 1) | !(x | shifted);
            *m = x & shifted;
        }
        return;
    }
    let mut masks = row;
    let mut queries = &profile.queries[..];
    for group in &profile.groups {
        let width = group.words * group.lanes;
        let (active, rest) = vectors.split_at_mut(2 * width);
        vectors = rest;
        let (eq, rest) = masks.split_at(width);
        masks = rest;
        let (current, rest) = queries.split_at(group.lanes);
        queries = rest;
        #[cfg(all(
            feature = "neon",
            target_arch = "aarch64",
            target_pointer_width = "64",
            target_feature = "neon"
        ))]
        if group.lanes > 1 {
            neon::advance(current, active, eq, scores);
            continue;
        }
        match group.lanes {
            16 if WIDE => advance::<16>(current, active, eq, scores),
            8 => advance::<8>(current, active, eq, scores),
            4 => advance::<4>(current, active, eq, scores),
            2 => advance::<2>(current, active, eq, scores),
            1 => advance::<1>(current, active, eq, scores),
            _ => unreachable!(),
        }
    }
}

#[inline(always)]
fn advance<const N: usize>(
    group: &[Query],
    vectors: &mut [usize],
    row: &[usize],
    scores: &mut [usize],
) {
    let (planes, _) = vectors.as_chunks_mut::<N>();
    let (blocks, _) = planes.as_chunks_mut::<2>();
    let (masks, _) = row.as_chunks::<N>();
    let mut plus = [1usize; N]; // D(0,j) - D(0,j-1) = +1
    let mut minus = [0usize; N];
    for ([p, m], eq) in blocks.iter_mut().zip(masks) {
        for lane in 0..N {
            let (v, w, e) = (p[lane], m[lane], eq[lane]);
            let x = e | w;
            // Carry out of P + (P & Eq) is Mh's high bit. The sum XOR
            // both addends gives the carry *into* every bit: shifted Mh,
            // including the previous word's outgoing negative delta.
            let (local, generated) = v.overflowing_add(v & e);
            let (sum, propagated) = local.overflowing_add(minus[lane]);
            let ph = w | !(sum | v | e);
            let shifted = (ph << 1) | plus[lane];
            p[lane] = (sum ^ (v & !e)) | !(x | shifted);
            m[lane] = x & shifted;
            plus[lane] = ph >> (BITS - 1);
            // Scalar machines expose the carry flag directly. Wider groups
            // use the same bit identity as kernel::horizontal instead.
            minus[lane] = if N == 1 {
                usize::from(generated | propagated)
            } else if N == 2 && cfg!(target_arch = "aarch64") {
                usize::from(generated) | (usize::from(local == usize::MAX) & minus[lane])
            } else {
                (v & (e | !sum)) >> (BITS - 1)
            };
        }
    }
    for lane in 0..N {
        let score = &mut scores[group[lane].index];
        *score += plus[lane];
        *score -= minus[lane];
    }
}
