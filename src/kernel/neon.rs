//! Two consecutive words of one alignment. Only the pair update changes;
//! the scalar band planner still sees every word and every column.

use super::{Block, Deltas, Profile, advance_words};
use std::arch::aarch64::*;

// LD3/ST3 deinterleave two repr(C) blocks. In particular there are no
// padding bytes, and the signed score has the same width as the two masks.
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
    // Every known row must have a match in every word. The unknown row is
    // all zero except possible padding in the last word: starting with no
    // negative carry, it cannot generate one before that final word.
    // Only the immutable masks determine density. Share the first inspection
    // across widening retries and concurrent searches of a prepared profile.
    let dense = profile
        .neon_dense
        .get_or_init(|| !profile.words[profile.blocks..].contains(&0));
    if !*dense {
        return None;
    }
    #[cfg(feature = "neon-audit")]
    let mut logged = false;
    Some(
        move |blocks: &mut [Block], row: &[u64], carry: &mut Deltas| {
            if blocks.len() < 8 {
                return advance_words(blocks, row, carry);
            }
            // SAFETY: the module requires target_feature=neon at compile time.
            let score = unsafe { advance(blocks, row, carry) };
            #[cfg(feature = "neon-audit")]
            if !logged {
                logged = true;
                eprintln!(
                    "rust-edlib: executed neon {_purpose} words={} stop={stop} k={bound}",
                    blocks.len()
                );
            }
            score
        },
    )
}

#[inline]
#[target_feature(enable = "neon")]
fn advance(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
    debug_assert_eq!(blocks.len(), row.len());
    let (pairs, tail) = blocks.as_chunks_mut::<2>();
    let (masks, last) = row.as_chunks::<2>();
    let mut prev_ph = vdupq_n_u64(carry.p.wrapping_neg());
    let mut prev_gen = vdupq_n_u64(carry.m.wrapping_neg());
    let mut scores = vdupq_n_u64(0);
    for (pair, mask) in pairs.iter_mut().zip(masks) {
        let ptr = pair.as_mut_ptr().cast::<u64>();
        // SAFETY: the disjoint chunks contain two initialized blocks (six
        // consecutive u64-sized fields, asserted above) and two mask words.
        let (uint64x2x3_t(p, m, s), eq) = unsafe { (vld3q_u64(ptr), vld1q_u64(mask.as_ptr())) };
        let x = vorrq_u64(eq, m);
        // For A = P & Eq, a word generates a negative carry iff P+A wraps.
        // It propagates an incoming carry iff P+A == MAX, requiring A = !P.
        // Since A is a subset of P this requires P=MAX and Eq=0, excluded
        // by select (or no incoming carry). Thus each outgoing Mh bit is
        // known locally. EXT brings in [preceding pair's high, our low];
        // subtracting a true comparison mask adds one to the lane.
        let local = vaddq_u64(p, vandq_u64(p, eq));
        let generated = vcgtq_u64(p, local);
        let sum = vsubq_u64(local, vextq_u64::<1>(prev_gen, generated));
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
        scores = vaddq_u64(vaddq_u64(s, generated), vshrq_n_u64::<63>(ph));
        // SAFETY: same exclusive pair as the load. All bit patterns are valid.
        unsafe { vst3q_u64(ptr, uint64x2x3_t(next_p, next_m, scores)) };
        prev_gen = generated;
        prev_ph = ph;
    }
    *carry = Deltas {
        p: vgetq_lane_u64::<1>(prev_ph) >> 63,
        m: vgetq_lane_u64::<1>(prev_gen) >> 63,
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
    use crate::kernel::{Band, ColumnPass, Sequence, global_columns, trace_capacity};

    fn scalar(blocks: &mut [Block], row: &[u64], carry: &mut Deltas) -> isize {
        for (b, &eq) in blocks.iter_mut().zip(row) {
            *carry = b.advance(eq, *carry, 63);
        }
        blocks.last().unwrap().score
    }

    fn state(b: &Block) -> (u64, u64, isize) {
        (b.p, b.m, b.score)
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
            for col in 0..137 {
                let mut row: Vec<_> = (0..actual.len()).map(|i| patterns[(col + i) % 5]).collect();
                let mut input = [
                    Deltas::ANCHORED,
                    Deltas { p: 0, m: 1 },
                    Deltas { p: 0, m: 0 },
                ][col % 3];
                if col % 7 == 6 {
                    row.fill(0);
                    input = Deltas::ANCHORED;
                }
                let (mut a, mut b) = (input, input);
                // SAFETY: tests have the same compile-time NEON guarantee.
                let score = unsafe { advance(&mut actual, &row, &mut a) };
                assert_eq!(score, scalar(&mut expected, &row, &mut b));
                assert_eq!((a.p, a.m), (b.p, b.m));
                assert!(
                    actual.iter().map(state).eq(expected.iter().map(state)),
                    "{len} words, col {col}"
                );
            }
        }
    }

    #[test]
    fn moving_bands_match_recordings_and_failure_progress() {
        let query: Vec<_> = (0..4097).map(|i| (i % 4) as u8).collect();
        let mut text = query.clone();
        text.splice(919..919, [255; 77]);
        for reverse in [false, true] {
            let profile = Profile::new(
                Sequence {
                    bytes: &query,
                    reverse,
                },
                &[],
            )
            .unwrap();
            let failed = vec![255; text.len()];
            for (miss, bytes) in [(false, &text), (true, &failed)] {
                let t = Sequence { bytes, reverse };
                let k = 1024;
                for stop in [t.len() / 2, t.len()] {
                    let mut expected = Vec::new();
                    let mut progress = 0;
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
                    let reference = global_columns::<true>(
                        pass,
                        &mut blocks,
                        &mut progress,
                        1,
                        |c, band| {
                            expected.push(snapshot(band));
                            c + 1
                        },
                        scalar,
                    )
                    .map(snapshot);
                    let mut reached = 0;
                    let mut seen = 0;
                    let cap = trace_capacity(&profile, t.len(), k).words;
                    let actual = global_columns::<true>(
                        pass,
                        &mut blocks,
                        &mut reached,
                        1,
                        |c, band| {
                            assert!(band.blocks.len() <= cap);
                            assert_eq!(snapshot(band), expected[c - 1]);
                            seen += 1;
                            c + 1
                        },
                        select(&profile, k, stop, "trace").unwrap(),
                    )
                    .map(snapshot);
                    assert_eq!(seen, expected.len());
                    assert_eq!(actual, reference);
                    assert_eq!(progress, reached);
                    assert_eq!(reached != 0, miss);
                }
            }
        }
    }
}
