//! Two consecutive words of one alignment. Only the pair update changes;
//! the scalar band planner still sees every word and every column.

use super::{Block, Deltas, Profile, advance_words};
use std::arch::aarch64::*;

// LD3/ST3 deinterleave two repr(C) blocks. The little-endian module gate
// keeps memory order consistent with EXT and lane-1 extraction; these
// assertions ensure there are six consecutive 64-bit fields per pair.
const _: () = {
    assert!(size_of::<Block>() == 24 && align_of::<Block>() == align_of::<u64>());
    assert!(std::mem::offset_of!(Block, p) == 0);
    assert!(std::mem::offset_of!(Block, m) == 8);
    assert!(std::mem::offset_of!(Block, score) == 16);
};

pub(super) fn select(
    profile: &Profile,
    bound: usize,
    stop: usize,
    _purpose: &'static str,
) -> Option<impl FnMut(&mut [Block], &[u64], &mut Deltas) -> isize> {
    // Reject small passes before inspecting masks. A narrow active band can
    // still win on scalar ADDS/ADC even when the requested band is wide.
    if profile.blocks < 16 || bound < 768 || stop < 64 {
        return None;
    }
    // A dense profile can skip carry propagation. Ignore the unknown row:
    // it starts with no negative carry and only padding in its last word
    // can generate one. Share the mask scan across retries and searches.
    let dense = *profile
        .dense
        .get_or_init(|| !profile.words[profile.blocks..].contains(&0));
    if !dense && (profile.blocks < 32 || bound < 1024) {
        return None;
    }
    let min_words = if dense { 8 } else { 16 };
    #[cfg(feature = "neon-audit")]
    let mut logged = false;
    Some(
        move |blocks: &mut [Block], row: &[u64], carry: &mut Deltas| {
            if blocks.len() < min_words {
                return advance_words(blocks, row, carry);
            }
            // SAFETY: the module requires target_feature=neon at compile time.
            let score = unsafe {
                if dense {
                    advance::<false>(blocks, row, carry)
                } else {
                    advance::<true>(blocks, row, carry)
                }
            };
            #[cfg(feature = "neon-audit")]
            if !logged {
                logged = true;
                eprintln!(
                    "rust-edlib: executed neon {_purpose} words={} stop={stop} k={bound}{}",
                    blocks.len(),
                    if dense { "" } else { " sparse=true" }
                );
            }
            score
        },
    )
}

#[inline]
#[target_feature(enable = "neon")]
fn advance<const SPARSE: bool>(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
    debug_assert_eq!(blocks.len(), row.len());
    let (pairs, tail) = blocks.as_chunks_mut::<2>();
    let (masks, last) = row.as_chunks::<2>();
    let mut prev_ph = vdupq_n_u64(carry.p.wrapping_neg());
    let mut prev_mh = vdupq_n_u64(carry.m.wrapping_neg());
    let mut scores = vdupq_n_u64(0);
    for (pair, mask) in pairs.iter_mut().zip(masks) {
        let ptr = pair.as_mut_ptr().cast::<u64>();
        // SAFETY: the disjoint chunks contain two initialized blocks (six
        // consecutive u64-sized fields, asserted above) and two mask words.
        let (uint64x2x3_t(p, m, s), eq) = unsafe { (vld3q_u64(ptr), vld1q_u64(mask.as_ptr())) };
        let x = vorrq_u64(eq, m);
        // For A = P & Eq, a word generates a negative carry iff P+A wraps.
        // It propagates iff P+A == MAX: A = !P and A is a subset of P,
        // so this requires P=MAX and Eq=0.
        let local = vaddq_u64(p, vandq_u64(p, eq));
        let generated = vcgtq_u64(p, local);
        let (incoming, mh_high) = if SPARSE {
            // Lane zero receives the preceding pair's high carry. Once its
            // output is known, EXT gives both exact inputs. A propagator
            // cannot also generate, so a select suffices at each boundary.
            let q = vceqq_u64(local, vdupq_n_u64(u64::MAX));
            let first = vbslq_u64(q, vdupq_laneq_u64::<1>(prev_mh), generated);
            let incoming = vextq_u64::<1>(prev_mh, first);
            (incoming, vbslq_u64(q, incoming, generated))
        } else {
            (vextq_u64::<1>(prev_mh, generated), generated)
        };
        // Subtracting a true carry mask adds one, even if the word wraps.
        let sum = vsubq_u64(local, incoming);
        // Ph needs the corrected sum, even with a bit-63-only mask. Insert
        // the preceding positive delta separately, including at the band top.
        let ph = vornq_u64(m, vorrq_u64(sum, vorrq_u64(p, eq)));
        let prior = vextq_u64::<1>(prev_ph, ph);
        let shifted = vsriq_n_u64::<63>(vshlq_n_u64::<1>(ph), prior);
        // Sum XOR both addends is the carry into each bit: shifted Mh
        // including the incoming negative bit. P XOR A equals P & !Eq.
        let negative = veorq_u64(sum, vbicq_u64(p, eq));
        let next_p = vornq_u64(negative, vorrq_u64(x, shifted));
        let next_m = vandq_u64(x, shifted);
        scores = vaddq_u64(vaddq_u64(s, mh_high), vshrq_n_u64::<63>(ph));
        // SAFETY: same exclusive pair as the load. All bit patterns are valid.
        unsafe { vst3q_u64(ptr, uint64x2x3_t(next_p, next_m, scores)) };
        prev_mh = mh_high;
        prev_ph = ph;
    }
    *carry = Deltas {
        p: vgetq_lane_u64::<1>(prev_ph) >> 63,
        m: vgetq_lane_u64::<1>(prev_mh) >> 63,
    };
    if let ([block], [eq]) = (tail, last) {
        *carry = block.advance(*eq, *carry, 63);
        block.score
    } else {
        vgetq_lane_u64::<1>(scores) as isize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::{Band, ColumnPass, Sequence, Trace, global_columns, trace_capacity};

    fn scalar(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
        for (b, &eq) in blocks.iter_mut().zip(row) {
            *carry = b.advance(eq, *carry, 63);
        }
        blocks.last().unwrap().score
    }

    fn state(b: &Block) -> (u64, u64, isize) {
        (b.p, b.m, b.score)
    }

    fn check_column<const SPARSE: bool>(
        actual: &mut [Block],
        expected: &mut [Block],
        row: &[u64],
        input: Deltas,
    ) {
        let (mut a, mut b) = (input, input);
        // SAFETY: tests have the same compile-time NEON guarantee.
        let score = unsafe { advance::<SPARSE>(actual, row, &mut a) };
        assert_eq!(score, scalar(expected, row, &mut b));
        assert_eq!((a.p, a.m), (b.p, b.m));
        for (i, (got, want)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(state(got), state(want), "word {i}, masks {row:x?}");
        }
    }

    #[test]
    fn pairs_and_tail_match_each_scalar_column() {
        let patterns = [
            1,
            1 << 63,
            0x5555_5555_5555_5555,
            0xaaaa_aaaa_aaaa_aaaa,
            u64::MAX,
        ];
        for len in 1..=35 {
            let mut actual: Vec<_> = (1..=len).map(|i| Block::new(i * 64)).collect();
            let mut expected = actual.clone();
            let mut row = vec![0; actual.len()];
            for col in 0..137 {
                let mut input = [
                    Deltas::ANCHORED,
                    Deltas { p: 0, m: 1 },
                    Deltas { p: 0, m: 0 },
                ][col % 3];
                if col % 7 == 6 {
                    row.fill(0);
                    input = Deltas::ANCHORED;
                } else {
                    for (i, mask) in row.iter_mut().enumerate() {
                        *mask = patterns[(col + i) % patterns.len()];
                    }
                }
                check_column::<false>(&mut actual, &mut expected, &row, input);
            }
        }
    }

    #[test]
    fn sparse_carries_cross_pairs_and_stop_in_either_lane_or_run_into_the_tail() {
        for source in [None, Some(0), Some(1)] {
            let mut row = [0; 33];
            let input = if let Some(i) = source {
                row[i] = 1 << 63;
                Deltas::ANCHORED
            } else {
                // Even an entirely empty row can relay a carry from above.
                Deltas { p: 0, m: 1 }
            };
            for len in [32, 33] {
                for stop in [4, 5, len] {
                    let mut actual: [Block; 33] =
                        std::array::from_fn(|i| Block::new((i as isize + 1) * 64));
                    if stop < len {
                        // A zero Eq word with a hole in P absorbs the carry.
                        actual[stop].p >>= 1;
                    }
                    let mut expected = actual;
                    check_column::<true>(
                        &mut actual[..len],
                        &mut expected[..len],
                        &row[..len],
                        input,
                    );
                }
            }
        }
    }

    #[test]
    fn moving_bands_match_recordings_and_failure_progress() {
        for (alphabet, k) in [(4, 1024), (193, 2048)] {
            let query: Vec<_> = (0..4097).map(|i| (i % alphabet) as u8).collect();
            check_moving_bands(&query, k);
        }
    }

    fn check_moving_bands(query: &[u8], k: usize) {
        let mut text = query.to_vec();
        text.splice(919..919, [255; 77]);
        for reverse in [false, true] {
            let profile = Profile::new(
                Sequence {
                    bytes: query,
                    reverse,
                },
                &[],
            )
            .unwrap();
            let failed = vec![255; text.len()];
            for (miss, bytes) in [(false, &text), (true, &failed)] {
                let t = Sequence { bytes, reverse };
                for stop in [t.len() / 2, t.len()] {
                    let cap = trace_capacity(&profile, t.len(), k).words;
                    let mut expected = Trace::new(cap, stop).unwrap();
                    let mut trace = Trace::new(cap, stop).unwrap();
                    let mut blocks = Vec::new();
                    let snapshot = |band: Band<'_>| {
                        (
                            band.first,
                            band.blocks.iter().map(state).collect::<Vec<_>>(),
                        )
                    };
                    let pass = ColumnPass {
                        profile: &profile,
                        target: t,
                        bound: k,
                        stop,
                    };
                    let reference =
                        global_columns(pass, &mut blocks, &mut expected, scalar).map(snapshot);
                    let actual = global_columns(
                        pass,
                        &mut blocks,
                        &mut trace,
                        select(&profile, k, stop, "trace").unwrap(),
                    )
                    .map(snapshot);
                    assert_eq!(actual, reference);
                    assert_eq!(actual.is_err(), miss);
                    assert_eq!(trace.columns, expected.columns);
                    assert!(trace.columns.iter().all(|(_, range)| range.len() <= cap));
                    assert!(
                        trace
                            .blocks
                            .iter()
                            .map(state)
                            .eq(expected.blocks.iter().map(state))
                    );
                    // An empty column ends the pass before it is recorded.
                    assert_eq!(trace.columns.len(), actual.err().map_or(stop, |c| c - 1));
                }
            }
        }
    }
}
