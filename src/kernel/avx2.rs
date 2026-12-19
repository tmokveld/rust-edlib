//! Four adjacent 64-row words. Global strips keep state in registers;
//! infix transposes one column so the driver can prune or report each end.

use super::{
    Block, Deltas, advance_words,
    strips::{STRIP, Strip},
};
use std::arch::x86_64::*;

/// Construction witnesses AVX2 support in both the processor and OS.
pub(super) struct Kernel(());

impl Kernel {
    pub(super) fn detect() -> Option<Self> {
        is_x86_feature_detected!("avx2").then_some(Self(()))
    }

    pub(super) fn column(
        &self,
        blocks: &mut [Block],
        row: &[u64],
        carry: &mut Deltas,
        local: bool,
    ) -> isize {
        // SAFETY: self witnesses CPU and OS support for AVX2.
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
        // SAFETY: self witnesses AVX2; Strip borrows a full row per column
        // and dense output storage when RECORD. Neither pointer escapes.
        unsafe {
            if local {
                strip::<RECORD, true>(blocks, rows, saved);
            } else {
                strip::<RECORD, false>(blocks, rows, saved);
            }
        }
    }
}

// VPERMQ (unlike byte shifts) moves lane 1 across the 128-bit boundary.
// Keeping the previous group's entire vector avoids a scalar round trip;
// only its last lane survives the blend. Result: [above[3], x[0..3]].
#[inline]
#[target_feature(enable = "avx2")]
fn incoming(x: __m256i, above: __m256i) -> __m256i {
    _mm256_permute4x64_epi64::<0x93>(_mm256_blend_epi32::<0xc0>(x, above))
}

// Pack/unpack by field, not by casting Block. The last group may have
// fewer than four live words. No layout or alignment assumption about it.
#[inline]
#[target_feature(enable = "avx2")]
fn store(dst: &mut [Block], p: __m256i, m: __m256i, scores: __m256i) {
    // SAFETY: YMM values are exactly four initialized 64-bit lanes on x86-64.
    let (p, m, scores): ([u64; 4], [u64; 4], [isize; 4]) = unsafe {
        (
            std::mem::transmute(p),
            std::mem::transmute(m),
            std::mem::transmute(scores),
        )
    };
    for (i, b) in dst.iter_mut().enumerate() {
        *b = Block {
            p: p[i],
            m: m[i],
            score: scores[i],
        };
    }
}

#[target_feature(enable = "avx2")]
unsafe fn strip<const RECORD: bool, const LOCAL: bool>(
    blocks: &mut [Block],
    rows: &[*const u64],
    saved: &mut [Block],
) {
    let mut carry = [(_mm256_set1_epi64x(1), _mm256_setzero_si256()); STRIP];
    let width = blocks.len();
    for (g, group) in blocks.chunks_mut(4).enumerate() {
        let offset = 4 * g;
        let lanes = group.len();
        let mask = _mm256_cmpgt_epi64(
            _mm256_set1_epi64x(lanes as i64),
            _mm256_setr_epi64x(0, 1, 2, 3),
        );
        let mut tail = [Block {
            p: 0,
            m: 0,
            score: 0,
        }; 4];
        let [a, b, c, d] = if let Some(full) = group.first_chunk::<4>() {
            full
        } else {
            tail[..lanes].copy_from_slice(group);
            &tail
        };
        let mut p = _mm256_setr_epi64x(a.p as i64, b.p as i64, c.p as i64, d.p as i64);
        let mut m = _mm256_setr_epi64x(a.m as i64, b.m as i64, c.m as i64, d.m as i64);
        let mut scores = _mm256_setr_epi64x(
            a.score as i64,
            b.score as i64,
            c.score as i64,
            d.score as i64,
        );
        for (j, (&row, above)) in rows.iter().zip(&mut carry).enumerate() {
            // SAFETY: each row spans width initialized words. A tail uses
            // VMASKMOV so no masked-off address is read, even on the last row.
            let eq = unsafe {
                if lanes == 4 {
                    _mm256_loadu_si256(row.add(offset).cast())
                } else {
                    _mm256_maskload_epi64(row.add(offset).cast(), mask)
                }
            };
            (p, m, scores) = step::<LOCAL>(p, m, scores, eq, above);
            if RECORD {
                let at = j * width + offset;
                store(&mut saved[at..at + lanes], p, m, scores);
            }
        }
        store(group, p, m, scores);
    }
}

// [x0, y1, z2, x3]. A Block spans three lanes. Combining three
// consecutive loads this way puts one field in each register; a final
// self-inverse permutation puts its four words in increasing row order.
#[inline]
#[target_feature(enable = "avx2")]
fn weave(x: __m256i, y: __m256i, z: __m256i) -> __m256i {
    _mm256_blend_epi32::<0x30>(_mm256_blend_epi32::<0x0c>(x, y), z)
}

#[target_feature(enable = "avx2")]
fn column<const LOCAL: bool>(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
    debug_assert_eq!(blocks.len(), row.len());
    let mut above = (
        _mm256_set1_epi64x(carry.p as i64),
        _mm256_set1_epi64x(carry.m as i64),
    );
    let (groups, tail) = blocks.as_chunks_mut::<4>();
    let (rows, rest) = row.as_chunks::<4>();
    for (group, masks) in groups.iter_mut().zip(rows) {
        let ptr = group.as_mut_ptr().cast::<__m256i>();
        // SAFETY: four repr(C) blocks span 96 initialized bytes (see
        // strips.rs); masks holds exactly four words. Unaligned throughout.
        let (a, b, c, eq) = unsafe {
            (
                _mm256_loadu_si256(ptr),
                _mm256_loadu_si256(ptr.add(1)),
                _mm256_loadu_si256(ptr.add(2)),
                _mm256_loadu_si256(masks.as_ptr().cast()),
            )
        };
        let p = _mm256_permute4x64_epi64::<0x6c>(weave(a, c, b));
        let m = _mm256_permute4x64_epi64::<0xb1>(weave(b, a, c));
        let s = _mm256_permute4x64_epi64::<0xc6>(weave(c, b, a));
        let (p, m, s) = step::<LOCAL>(p, m, s, eq, &mut above);
        let p = _mm256_permute4x64_epi64::<0x6c>(p);
        let m = _mm256_permute4x64_epi64::<0xb1>(m);
        let s = _mm256_permute4x64_epi64::<0xc6>(s);
        // SAFETY: same exclusive group as the loads, all bit patterns valid.
        unsafe {
            _mm256_storeu_si256(ptr, weave(p, m, s));
            _mm256_storeu_si256(ptr.add(1), weave(m, s, p));
            _mm256_storeu_si256(ptr.add(2), weave(s, p, m));
        }
    }
    *carry = Deltas {
        p: _mm256_extract_epi64::<3>(above.0) as u64,
        m: _mm256_extract_epi64::<3>(above.1) as u64,
    };
    if tail.is_empty() {
        groups.last().unwrap()[3].score
    } else {
        advance_words(tail, rest, carry)
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn step<const LOCAL: bool>(
    p: __m256i,
    m: __m256i,
    scores: __m256i,
    eq: __m256i,
    above: &mut (__m256i, __m256i),
) -> (__m256i, __m256i, __m256i) {
    let ones = _mm256_set1_epi64x(-1);
    let xv = _mm256_or_si256(eq, m);
    let matched = _mm256_and_si256(eq, p);
    let p_only = _mm256_andnot_si256(eq, p);
    let sum0 = _mm256_add_epi64(p, matched);
    // A bit generates a carry if both inputs are one. If only P is
    // set, it carries out iff the sum bit is zero. Thus the high bit
    // of P & (Eq | !sum0) is the lane generate, no unsigned compare.
    let generated = _mm256_srli_epi64::<63>(_mm256_or_si256(matched, _mm256_andnot_si256(sum0, p)));
    let (above_p, above_m) = *above;
    let seeds = incoming(generated, above_m);
    let occupied = _mm256_or_si256(eq, p);
    let positive = |sum| _mm256_or_si256(m, _mm256_xor_si256(_mm256_or_si256(occupied, sum), ones));
    // An incoming minus can affect either high delta only when
    // all 63 lower bits of P are set and none matches. Dense rows
    // exclude that up front; an unknown row has no generator before
    // the padding. Other profiles can still prove it for this group.
    let (sum, hm, hp) = if LOCAL
        || _mm256_movemask_pd(_mm256_castsi256_pd(_mm256_cmpeq_epi64(
            _mm256_slli_epi64::<1>(p_only),
            _mm256_set1_epi64x(-2),
        ))) == 0
    {
        // Compute both boundary deltas in parallel, not one after
        // the cross-lane permutation of the other.
        (
            _mm256_add_epi64(sum0, seeds),
            generated,
            _mm256_srli_epi64::<63>(positive(sum0)),
        )
    } else {
        // A lane propagates iff P + (P & Eq) == MAX. Since the
        // second operand is a subset of P, this means P & !Eq == MAX.
        // Prefix doubling: propagate seeds by one word, then by two
        // across adjacent propagators. Replicating lane 0 into itself
        // in the first OR adds no new seed. The half shift zero-fills.
        let prop = _mm256_cmpeq_epi64(p_only, ones);
        let outgoing = _mm256_and_si256(seeds, prop);
        let one = _mm256_or_si256(seeds, _mm256_permute4x64_epi64::<0x90>(outgoing));
        // A carry *entering* i reaches i+2 iff i and i+1
        // propagate, not i-1 and i. Only lanes 0 and 1 survive.
        let both = _mm256_and_si256(prop, _mm256_permute4x64_epi64::<0xf9>(prop));
        let two = _mm256_and_si256(one, both);
        let cin = _mm256_or_si256(one, _mm256_permute2x128_si256::<0x08>(two, two));
        let sum = _mm256_add_epi64(sum0, cin);
        #[cfg(feature = "avx2-audit")]
        {
            // A sparse profile alone is not evidence of propagation:
            // require a real incoming carry in a propagating lane.
            static SEEN: std::sync::Once = std::sync::Once::new();
            if _mm256_testz_si256(prop, cin) == 0 {
                SEEN.call_once(|| eprintln!("rust-edlib: propagated avx2 carry"));
            }
        }
        (
            sum,
            _mm256_or_si256(generated, _mm256_and_si256(prop, cin)),
            _mm256_srli_epi64::<63>(positive(sum)),
        )
    };
    let ph = positive(sum);
    let scores = _mm256_add_epi64(scores, _mm256_sub_epi64(hp, hm));
    let ph = _mm256_or_si256(_mm256_slli_epi64::<1>(ph), incoming(hp, above_p));
    // XOR the sum with both operands to recover every carry *in*,
    // i.e. shifted Mh including bit zero from the preceding word.
    let mh = _mm256_xor_si256(sum, p_only);
    let p = _mm256_or_si256(mh, _mm256_andnot_si256(_mm256_or_si256(xv, ph), ones));
    let m = _mm256_and_si256(xv, ph);
    *above = (hp, hm);
    (p, m, scores)
}

// Certified rectangles need signs and the bottom carry, not intermediate
// scores. Array bitcasts preserve the two consecutive halves of each word.
#[inline]
#[target_feature(enable = "avx2")]
pub(crate) fn signs<const LOCAL: bool>(
    p: &mut [u128; 2],
    m: &mut [u128; 2],
    eq: &[u128; 2],
    above: &mut (__m256i, __m256i),
) {
    // SAFETY: all three arrays are exactly 256 initialized bits. x86 is
    // little endian and every register bit pattern is a valid array.
    unsafe {
        let (pos, neg, _) = step::<LOCAL>(
            std::mem::transmute(*p),
            std::mem::transmute(*m),
            _mm256_setzero_si256(),
            std::mem::transmute(*eq),
            above,
        );
        *p = std::mem::transmute(pos);
        *m = std::mem::transmute(neg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EqualityPair;
    use crate::kernel::strips::{self, assert_states};
    use crate::kernel::{Deltas, Profile, Sequence, Trace, distance_trial};

    #[test]
    fn strip_carries_match_every_scalar_column() {
        let Some(cpu) = Kernel::detect() else { return };
        let engine = strips::Kernel::Avx2(cpu);
        for words in [
            1, 2, 3, 4, 5, 7, 8, 9, 11, 12, 13, 15, 16, 17, 31, 32, 33, 63, 64, 65,
        ] {
            let mut initial: Vec<_> = (1..=words).map(|i| Block::new(64 * i as isize)).collect();
            let mut masks = vec![vec![0; words]; STRIP];
            for (j, row) in masks.iter_mut().enumerate() {
                for (i, eq) in row.iter_mut().enumerate() {
                    *eq = match j % 13 {
                        0 => u64::from(i == 0), // generate, then propagate to the final word
                        1..=6 => 0,
                        7 => 1 << 63,
                        8 => 1,
                        9 => u64::MAX,
                        10 => 0xaaaa_aaaa_aaaa_aaaa,
                        11 => 0x5555_5555_5555_5555,
                        _ => 1 << ((i * 13 + j) % 64),
                    };
                }
            }
            for cols in [1, 3, 4, 5, STRIP - 1, STRIP] {
                engine.compare(&initial, &masks[..cols], false);
            }
            // A carry reaching bit 63 need not carry out: it can instead
            // cancel the positive delta. Exercise every possible ending lane.
            for last in 1..words.min(10) {
                initial[last].p >>= 1;
                engine.compare(&initial, &masks[..2], false);
                initial[last].p = u64::MAX;
            }
            // Exhaust all stop/propagate/generate patterns in a YMM,
            // including a seed from the previous group.
            if words == 8 {
                let mut eq = vec![0; words];
                for pattern in 0..3usize.pow(4) {
                    for (i, b) in initial[4..].iter_mut().enumerate() {
                        let action = pattern / 3usize.pow(i as u32) % 3;
                        b.p = if action == 0 { 0 } else { u64::MAX };
                        eq[4 + i] = u64::from(action == 2);
                    }
                    for seed in [0, 1] {
                        eq[3] = seed;
                        engine.compare(&initial, std::slice::from_ref(&eq), false);
                    }
                }
            }
            for (j, row) in masks.iter_mut().enumerate() {
                if j % 5 == 0 {
                    row.fill(0);
                    row[words - 1] = u64::MAX << 59; // unknown with padding
                } else {
                    for (i, eq) in row.iter_mut().enumerate() {
                        *eq |= 1 << ((i * 7 + j) % 63);
                    }
                }
            }
            engine.compare(&initial, &masks, true);
        }
    }

    #[test]
    fn checkpoint_shrinks_then_reseeds_the_exclusive_bottom() {
        let Some(cpu) = Kernel::detect() else { return };
        let engine = strips::Kernel::Avx2(cpu);
        let query = [b'A'; 128];
        let mut text = query;
        text[..32].fill(b'B');
        let profile = Profile::new(Sequence::new(&query), &[]).unwrap();
        let mut scratch = profile.scratch().unwrap();
        // Cutting one column past the strip boundary drops word 1;
        // when it returns, its stale score of 128 must not be reused.
        let expected = [(32, 2, 128), (33, 1, 63), (65, 2, 95)];
        let mut seen = 0;
        let checkpoints = crate::kernel::Checkpoints {
            next: 32,
            record: |j, band: crate::kernel::Band<'_>| {
                let end = band.first + band.blocks.len();
                assert_eq!((j, end, band.blocks.last().unwrap().score), expected[seen]);
                seen += 1;
                expected.get(seen).map_or(usize::MAX, |record| record.0)
            },
        };
        let range = engine
            .run(
                &profile,
                Sequence::new(&text),
                66,
                128,
                &mut scratch,
                checkpoints,
            )
            .unwrap();
        assert_eq!(seen, expected.len());
        assert_eq!(scratch[range].last().unwrap().score, 32);
    }

    #[test]
    fn moving_band_matches_scalar_columns_and_reports_progress() {
        let Some(cpu) = Kernel::detect() else { return };
        let engine = strips::Kernel::Avx2(cpu);
        let query: Vec<_> = (0..4097).map(|i| (i % 97) as u8).collect();
        let mut text = query.clone();
        for byte in text.iter_mut().step_by(13) {
            *byte = 255;
        }
        let pairs = [EqualityPair::new(0, 254), EqualityPair::new(254, 255)];
        let mut regrew = false;
        for seq in [Sequence::new, Sequence::reversed] {
            let profile = Profile::new(seq(&query), &pairs).unwrap();
            let mut scratch = profile.scratch().unwrap();
            for (target, k, hit) in [(&text[..], 477, true), (&[255; 4097][..], 256, false)] {
                let target = seq(target);
                let capacity = engine.trace_capacity(&profile, k);
                let mut trace = Trace::new(capacity.words, target.len()).unwrap();
                let result =
                    engine.run(&profile, target, k, target.len(), &mut scratch, &mut trace);
                let mut scalar = vec![Block::new(0); profile.blocks];
                let mut previous = 0..0;
                let mut shrank = false;
                for (j, (first, range)) in trace.columns.iter().enumerate() {
                    assert!(range.len() <= capacity.words);
                    let active = *first..*first + range.len();
                    if active.end > previous.end {
                        let mut score = if previous.end == 0 {
                            0
                        } else {
                            scalar[previous.end - 1].score
                        };
                        for block in &mut scalar[previous.end..active.end] {
                            score += 64;
                            *block = Block::new(score);
                        }
                    }
                    let row = profile.row(target.at(j));
                    let mut carry = Deltas::ANCHORED;
                    for i in active.clone() {
                        carry = scalar[i].advance(row[i], carry, 63);
                    }
                    assert_states(&trace.blocks[range.clone()], &scalar[active.clone()]);
                    shrank |= active.len() < previous.len();
                    regrew |= shrank && active.len() > previous.len();
                    previous = active;
                }
                if hit {
                    assert_eq!(result.unwrap(), previous);
                    assert_states(&scratch[previous.clone()], &scalar[previous]);
                    assert_eq!(trace.columns.len(), target.len());
                } else {
                    let reached = result.unwrap_err();
                    assert!((1..target.len()).contains(&reached));
                    assert_eq!(trace.columns.len(), reached);
                    let mut progress = 0;
                    assert_eq!(
                        distance_trial(&profile, target, k, &mut scratch, &mut progress),
                        None
                    );
                    // Combined builds may have selected the eight-word driver.
                    if matches!(
                        strips::Kernel::select(&profile, target.len(), k, false),
                        Some(strips::Kernel::Avx2(..))
                    ) {
                        assert_eq!(progress, reached);
                    } else {
                        assert!((1..target.len()).contains(&progress));
                    }
                }
            }
        }
        assert!(regrew);
    }
}
