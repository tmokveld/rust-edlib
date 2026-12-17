//! Independent Myers columns. Each 64-byte mask row feeds one, two or four
//! vectors; carries never cross lanes. Only the hit path spills the scores.

use super::{Ends, Masks, Scan, ShortInfixBatch};
use std::{arch::aarch64::*, ops::ControlFlow};

// Specialize both dispatch layers so a short visitor keeps its accumulators
// across hits and the unused endpoint modes disappear from the scan.
#[inline(always)]
pub(super) fn scan(
    batch: &ShortInfixBatch,
    text: &[u8],
    k: usize,
    ends: Ends,
    visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let scan = Scan {
        batch,
        text,
        k: k.min(batch.width),
        ends,
    };
    if matches!(ends, Ends::Suffix { .. }) {
        scan.run::<true>(visit)
    } else {
        scan.run::<false>(visit)
    }
}

impl Scan<'_> {
    #[inline(always)]
    fn run<const SUFFIX: bool>(
        &self,
        mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        macro_rules! groups {
            ($tables:expr, $group:ident) => {
                for (i, table) in $tables.chunks_exact(self.batch.rows).enumerate() {
                    let capacity = table[0].len();
                    let base = i * capacity;
                    let used = (self.batch.count - base).min(capacity);
                    count!(attempts: 1);
                    if matches!(self.ends, Ends::Infix) && self.k == self.batch.width {
                        for index in base..base + used {
                            visit(index, 0, self.k)?;
                        }
                    }
                    match used.div_ceil(capacity / 4) {
                        1 => self.$group::<1, SUFFIX>(table, base, used, &mut visit)?,
                        2 => self.$group::<2, SUFFIX>(table, base, used, &mut visit)?,
                        _ => self.$group::<4, SUFFIX>(table, base, used, &mut visit)?,
                    }
                }
            };
        }
        match &self.batch.masks {
            Masks::Byte(t) => groups!(t, byte),
            Masks::Half(t) => groups!(t, half),
            Masks::Narrow(t) => groups!(t, narrow),
            Masks::Wide(t) => groups!(t, wide),
        }
        ControlFlow::Continue(())
    }
}

// No unsigned 64-bit horizontal min on NEON. Scores are in 0..=64:
// narrow pairs without loss, then use the ordinary four-lane reduction.
#[target_feature(enable = "neon")]
fn min_wide<const V: usize>(s: [uint64x2_t; V]) -> usize {
    let pair = |a, b| vcombine_u32(vmovn_u64(a), vmovn_u64(b));
    let min = match V {
        1 => pair(s[0], s[0]),
        2 => pair(s[0], s[1]),
        _ => vminq_u32(pair(s[0], s[1]), pair(s[2], s[3])),
    };
    vminvq_u32(min) as usize
}

// Staggered hits in a wide group are common: avoid a scalar branch for
// every nonmatching query. Weight each lane with its own bit, combine the
// vectors, then reduce just once. This doesn't depend on host byte order.
#[inline]
#[target_feature(enable = "neon")]
fn hits32<const V: usize>(scores: [uint32x4_t; V], bound: usize) -> u64 {
    let mut mask = vdupq_n_u32(0);
    let cutoff = vdupq_n_u32(bound as u32);
    for (j, score) in scores.into_iter().enumerate() {
        let bits = [1u32, 2, 4, 8].map(|bit| bit << (4 * j));
        // SAFETY: exactly four initialized words. V is at most four.
        let weights = unsafe { vld1q_u32(bits.as_ptr()) };
        mask = vorrq_u32(mask, vandq_u32(weights, vcleq_u32(score, cutoff)));
    }
    u64::from(vaddvq_u32(mask))
}

macro_rules! hit_mask {
    (narrow, $scores:expr, $bound:expr) => {{
        // SAFETY: this module is compiled only with NEON.
        Some(unsafe { hits32($scores, $bound) })
    }};
    ($other:ident, $scores:expr, $bound:expr) => {
        None::<u64>
    };
}

macro_rules! group {
    ($name:ident, $word:ty, $vector:ty, $lanes:literal,
     $load:ident, $store:ident, $dup:ident, $add:ident, $sub:ident,
     $and:ident, $or:ident, $orn:ident, $test:ident, $min:expr, $pop:expr) => {
        impl Scan<'_> {
            // Inline into run so a dense visitor can retain accumulators across
            // hits. Rust 1.89 can't combine inline(always) and target_feature;
            // the module itself requires the compile-time NEON guarantee.
            #[inline(always)]
            fn $name<const V: usize, const SUFFIX: bool>(
                &self,
                table: &[[$word; 4 * $lanes]],
                base: usize,
                used: usize,
                visit: &mut impl FnMut(usize, usize, usize) -> ControlFlow<()>,
            ) -> ControlFlow<()> {
                let width = self.batch.width;
                let (initial, score) = self.initial();
                // SAFETY: the module requires NEON. Width is in 1..=word bits.
                let (mut pv, mut mv, mut scores, high, min) = unsafe {
                    ([$dup(initial as $word); V], [$dup(0); V], [$dup(score as $word); V],
                     $dup(1 << (width - 1)), $min)
                };
                let mut report = |scores: [$vector; V], end, penalty| {
                    let values = scores.map(|v| {
                        let mut a = [0; $lanes];
                        // SAFETY: a is exactly one writable vector of this word type.
                        unsafe { $store(a.as_mut_ptr(), v) };
                        a
                    });
                    if V > 1 && let Some(mask) = hit_mask!($name, scores, self.k - penalty) {
                        let active = u64::MAX >> (64 - used);
                        return super::visit_hits(
                            mask & active, active, values.as_flattened(),
                            base, end, penalty, visit,
                        );
                    }
                    for (j, &d) in values.as_flattened()[..used].iter().enumerate() {
                        let cost = d as usize + penalty;
                        if cost <= self.k {
                            visit(base + j, end, cost)?;
                        }
                    }
                    ControlFlow::Continue(())
                };
                for (at, &byte) in self.text.iter().enumerate() {
                    count!(columns: 1, words: V * $lanes);
                    let row = &table[self.batch.indices[byte as usize] as usize];
                    let (vectors, _) = row.as_chunks::<$lanes>();
                    for j in 0..V {
                        // SAFETY: NEON is guaranteed. Each chunk contains exactly
                        // one vector. pack() zeroes unused lanes too; no vector
                        // alignment is required.
                        unsafe {
                            let eq = $load(vectors[j].as_ptr());
                            let (p, m) = (pv[j], mv[j]);
                            let x = $or(eq, m);
                            // Same identities as kernel::horizontal. Arithmetic is
                            // modular per lane: high padding cannot flow back into
                            // real rows, and the top (infix) delta is zero.
                            let sum = $add($and(eq, p), p);
                            let ph = $orn(m, $or($or(eq, p), sum));
                            let mh = $and(p, $orn(eq, sum));
                            let shifted = $add(ph, ph);
                            pv[j] = $orn($add(mh, mh), $or(x, shifted));
                            mv[j] = $and(x, shifted);
                            if !SUFFIX {
                                // CMTST produces -1 or 0. Scores stay in
                                // 0..=width, including for byte lanes.
                                scores[j] = $add($sub(scores[j], $test(ph, high)), $test(mh, high));
                            }
                        }
                    }
                    #[cfg(feature = "neon-audit")]
                    if at == 0 && base == 0 {
                        let role = self.role();
                        eprintln!("rust-edlib: executed neon {role}-{} m={width} vectors={V}", stringify!($word));
                    }
                    if !SUFFIX && min(scores) <= self.k {
                        report(scores, at + 1, 0)?;
                    }
                }
                if SUFFIX {
                    // D(0,n)=0. Reconstruct D(width,n) only once, then walk
                    // upward one row per virtual end. The penalty bits were
                    // rounded in f32 independently of the initial column.
                    // SAFETY: register-only NEON operations, guaranteed above.
                    unsafe {
                        let mask = $dup(<$word>::MAX >> (<$word>::BITS as usize - width));
                        let pop = $pop;
                        for j in 0..V {
                            scores[j] = $sub(pop($and(pv[j], mask)), pop($and(mv[j], mask)));
                        }
                    }
                    let mut best = min(scores);
                    for step in self.suffix_steps() {
                        if best > step.ceiling {
                            break;
                        }
                        // SAFETY: NEON is guaranteed and step.shift < width.
                        unsafe {
                            let bit = $dup(1 << step.shift);
                            for j in 0..V {
                                scores[j] = $add($sub(scores[j], $test(mv[j], bit)), $test(pv[j], bit));
                            }
                        }
                        best = min(scores);
                        if best + step.penalty <= self.k {
                            report(scores, step.end, step.penalty)?;
                        }
                    }
                }
                ControlFlow::Continue(())
            }
        }
    };
}

// Reduce corresponding lanes first so that just one horizontal minimum and
// one vector-to-scalar transfer are needed per column, even for a full row.
macro_rules! minimum {
    ($v:ty, $min:ident, $reduce:ident) => {
        |s: [$v; V]| $reduce(s.into_iter().reduce(|a, b| $min(a, b)).unwrap()) as usize
    };
}

group!(
    byte,
    u8,
    uint8x16_t,
    16,
    vld1q_u8,
    vst1q_u8,
    vdupq_n_u8,
    vaddq_u8,
    vsubq_u8,
    vandq_u8,
    vorrq_u8,
    vornq_u8,
    vtstq_u8,
    minimum!(uint8x16_t, vminq_u8, vminvq_u8),
    |x| vcntq_u8(x)
);
group!(
    half,
    u16,
    uint16x8_t,
    8,
    vld1q_u16,
    vst1q_u16,
    vdupq_n_u16,
    vaddq_u16,
    vsubq_u16,
    vandq_u16,
    vorrq_u16,
    vornq_u16,
    vtstq_u16,
    minimum!(uint16x8_t, vminq_u16, vminvq_u16),
    |x| vpaddlq_u8(vcntq_u8(vreinterpretq_u8_u16(x)))
);
group!(
    narrow,
    u32,
    uint32x4_t,
    4,
    vld1q_u32,
    vst1q_u32,
    vdupq_n_u32,
    vaddq_u32,
    vsubq_u32,
    vandq_u32,
    vorrq_u32,
    vornq_u32,
    vtstq_u32,
    minimum!(uint32x4_t, vminq_u32, vminvq_u32),
    |x| vpaddlq_u16(vpaddlq_u8(vcntq_u8(vreinterpretq_u8_u32(x))))
);
group!(
    wide,
    u64,
    uint64x2_t,
    2,
    vld1q_u64,
    vst1q_u64,
    vdupq_n_u64,
    vaddq_u64,
    vsubq_u64,
    vandq_u64,
    vorrq_u64,
    vornq_u64,
    vtstq_u64,
    |s| min_wide(s),
    |x| vpaddlq_u32(vpaddlq_u16(vpaddlq_u8(vcntq_u8(vreinterpretq_u8_u64(x)))))
);
