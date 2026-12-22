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

pub(super) struct Kernel {
    /// Most queries in one group.
    pub lanes: usize,
    /// Assumed cost of a scalar word relative to one in the column. Err on
    /// the high side: staying in the column costs no more than a dense group.
    pub speedup: usize,
    /// The same for a word in the packed loop, which interleaves four.
    pub repack: usize,
    pub advance: Advance,
}

// Cache the choice in the immutable profile. Even the portable loop uses
// independent lanes: LLVM can issue baseline vector instructions for them.
pub(super) fn select(_count: usize) -> Kernel {
    #[cfg(all(
        target_arch = "x86_64",
        target_pointer_width = "64",
        any(feature = "avx2", feature = "avx512")
    ))]
    if let Some(kernel) = x86::detect(_count) {
        return kernel;
    }
    Kernel {
        lanes: 8,
        speedup: 4,
        repack: 2,
        advance: column::<0>,
    }
}

#[cfg(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    any(feature = "avx2", feature = "avx512")
))]
#[allow(unsafe_code)]
mod x86 {
    use super::*;

    pub(super) fn detect(count: usize) -> Option<Kernel> {
        #[cfg(feature = "avx512")]
        if count >= 8 && is_x86_feature_detected!("avx512f") {
            #[target_feature(enable = "avx512f")]
            fn wide(profile: &IncrementalGlobal, data: &mut [usize], row: &[usize]) {
                column::<8>(profile, data, row);
            }
            // SAFETY: this closure is only constructed after checking CPU
            // and OS support for AVX-512F. All memory accesses are safe Rust.
            return Some(Kernel {
                lanes: 16,
                speedup: 16,
                repack: 4,
                advance: |p, d, r| unsafe { wide(p, d, r) },
            });
        }
        #[cfg(feature = "avx2")]
        if count >= 4 && is_x86_feature_detected!("avx2") {
            #[target_feature(enable = "avx2")]
            fn narrow(profile: &IncrementalGlobal, data: &mut [usize], row: &[usize]) {
                column::<4>(profile, data, row);
            }
            // SAFETY: as above, with the corresponding AVX2 check.
            return Some(Kernel {
                lanes: 16,
                speedup: 8,
                repack: 4,
                advance: |p, d, r| unsafe { narrow(p, d, r) },
            });
        }
        None
    }
}

// Record a completed carry chain, not entry into a target-feature wrapper.
// Scope suppression to this prepared group: fuzz replay runs many seeds in
// one process, and each seed must supply its own evidence.
#[cfg(any(
    feature = "avx2-audit",
    feature = "avx512-audit",
    feature = "neon-audit"
))]
fn audit(group: &super::Group, vector_lanes: usize) {
    if group.words < 2 || group.lanes < vector_lanes {
        return;
    }
    let isa = match vector_lanes {
        2 if cfg!(feature = "neon-audit") => "neon",
        4 if cfg!(feature = "avx2-audit") => "avx2",
        8 if cfg!(feature = "avx512-audit") => "avx512f",
        _ => return,
    };
    group.logged.call_once(|| {
        eprintln!(
            "rust-edlib: executed {isa} incremental lanes={} words={}",
            group.lanes, group.words
        );
    });
}

// X86_LANES is zero outside the runtime-selected x86 target-feature functions.
#[inline(always)]
fn column<const X86_LANES: usize>(profile: &IncrementalGlobal, data: &mut [usize], row: &[usize]) {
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
            #[cfg(feature = "neon-audit")]
            audit(group, 2);
            continue;
        }
        match group.lanes {
            16 if X86_LANES != 0 => advance::<16>(current, active, eq, scores),
            8 => advance::<8>(current, active, eq, scores),
            4 => advance::<4>(current, active, eq, scores),
            2 => advance::<2>(current, active, eq, scores),
            1 => advance::<1>(current, active, eq, scores),
            _ => unreachable!(),
        }
        #[cfg(any(
            feature = "avx2-audit",
            feature = "avx512-audit",
            feature = "neon-audit"
        ))]
        audit(group, X86_LANES);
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
            (plus[lane], minus[lane]) = word::<N>(
                &mut p[lane],
                &mut m[lane],
                eq[lane],
                plus[lane],
                minus[lane],
            );
        }
    }
    for lane in 0..N {
        let score = &mut scores[group[lane].index];
        *score += plus[lane];
        *score -= minus[lane];
    }
}

#[inline(always)]
fn word<const N: usize>(
    p: &mut usize,
    m: &mut usize,
    e: usize,
    plus: usize,
    minus: usize,
) -> (usize, usize) {
    let v = *p;
    let x = e | *m;
    // Carry out of P + (P & Eq) is Mh's high bit. The sum XOR both
    // addends gives the incoming carries, including the previous word's.
    let (local, generated) = v.overflowing_add(v & e);
    let (sum, propagated) = local.overflowing_add(minus);
    let ph = *m | !(sum | v | e);
    let shifted = (ph << 1) | plus;
    *p = (sum ^ (v & !e)) | !(x | shifted);
    *m = x & shifted;
    let carry = if N == 1 {
        usize::from(generated | propagated)
    } else if N == 2 && cfg!(target_arch = "aarch64") {
        usize::from(generated) | (usize::from(local == usize::MAX) & minus)
    } else {
        (v & (e | !sum)) >> (BITS - 1)
    };
    (ph >> (BITS - 1), carry)
}

// A partially retired group need not have a vector-sized live subset.
// Follow each remaining carry chain in its original strided storage.
pub(super) fn remaining(
    profile: &IncrementalGlobal,
    data: &mut [usize],
    start: usize,
    bytes: &[u8],
) -> usize {
    let (scores, vectors) = data.split_at_mut(profile.queries.len());
    let mut queries = &profile.queries[..];
    let mut offset = 0;
    let mut active = 0;
    for group in &profile.groups {
        let (current, rest) = queries.split_at(group.lanes);
        queries = rest;
        for (lane, q) in current.iter().enumerate() {
            let score = &mut scores[q.index];
            let mut n = start;
            for chunk in bytes.chunks(super::CHECKPOINT) {
                if n.checked_sub(q.len) == Some(*score) {
                    break;
                }
                for &byte in chunk {
                    let row = profile.indices[byte as usize] as usize * profile.width;
                    let mut plus = 1;
                    let mut minus = 0;
                    for i in 0..group.words {
                        let k = offset + i * group.lanes;
                        let pos = 2 * k + lane;
                        let (p, m) = vectors[pos..].split_at_mut(group.lanes);
                        (plus, minus) = word::<1>(
                            &mut p[0],
                            &mut m[0],
                            profile.masks[row + k + lane],
                            plus,
                            minus,
                        );
                    }
                    *score += plus;
                    *score -= minus;
                }
                n += chunk.len();
            }
            // A tight score can grow only by one per byte: append a gap
            // for the upper bound, and use the new length difference below.
            if n.checked_sub(q.len) != Some(*score) {
                active += q.words();
            }
            *score += start + bytes.len() - n;
        }
        offset += group.lanes * group.words;
    }
    active
}
