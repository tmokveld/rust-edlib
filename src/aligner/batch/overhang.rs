use super::{AlignError, Masks, NARROW, ShortInfixBatch, WIDE, check_lengths};
use std::ops::ControlFlow;

/// Prepared overhang penalties for any [`ShortInfixBatch`] of the same query width.
///
/// Overhanging `r` query bytes costs `floor(r as f32 * cost)` edits. Each end
/// is rounded separately, even when a short target touches both ends.
#[derive(Clone, Copy, Debug)]
pub struct ShortOverhang {
    width: usize,
    limit: usize,
    positive: u64,
    score: usize,
}

impl ShortOverhang {
    /// Allow up to `max` overhanging bytes at each end, never more than
    /// `width - 1`. `None` allows that full range; `Some(0)` disables clipping.
    ///
    /// Returns `None` unless `width` is in `1..=64` and `cost` is finite and
    /// in `0.0..=1.0`.
    pub fn new(width: usize, cost: f32, max: Option<usize>) -> Option<Self> {
        if !(1..=64).contains(&width) || !(0.0..=1.0).contains(&cost) {
            return None;
        }
        let limit = max.unwrap_or(width).min(width - 1);
        // D(i, 0) = i - c + floor(c * cost), c = min(i, limit). Its vertical
        // differences are zero or one, and all differences past the cap are one.
        let mut positive = u64::MAX;
        let mut penalty = 0;
        for i in 1..=limit {
            let next = (i as f32 * cost) as usize;
            if next == penalty {
                positive &= !(1 << (i - 1));
            }
            penalty = next;
        }
        Some(Self {
            width,
            limit,
            positive,
            score: width - limit + penalty,
        })
    }

    // Largest affordable r, and largest D(m,n) that can still qualify. Dropping
    // r rows can save at most r - penalty(r), which is nondecreasing in r.
    fn suffix_bounds(&self, k: usize) -> (usize, usize) {
        let saving = self.width - self.score;
        if self.limit - saving <= k {
            return (self.limit, k + saving);
        }
        // The (k+1)th positive bit is the first unaffordable increment.
        let mut increments = self.positive;
        for _ in 0..k {
            increments &= increments - 1;
        }
        let last = increments.trailing_zeros() as usize;
        (last, last) // penalty(last) == k
    }
}

impl ShortInfixBatch {
    /// Visit `(index, end, score)` for real ends `1..=min(target.len(), m+k)`
    /// scoring at most `k`, where `m` is the query width. Supply the whole target.
    /// Query bytes before target offset zero can overhang at the rate in `edge`;
    /// all other edits have unit cost and the leading target flank is free.
    ///
    /// Ends increase within each query. `ControlFlow::Break(())` stops the
    /// entire batch. An empty target produces no visits.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions cannot be accommodated.
    ///
    /// # Panics
    /// Panics if `edge` was prepared for a different query width.
    pub fn overhang_prefix_at_most(
        &self,
        target: &[u8],
        k: usize,
        edge: &ShortOverhang,
        visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        self.overhang::<false>(target, k, edge, visit)
    }

    /// Visit `(index, n + r, score)` for virtual ends only, with `n` the length
    /// of the whole target and `r` from one through the overhang limit. The score
    /// is the infix score ending at `n` for the first `m - r` query bytes, plus
    /// the penalty for `r` overhanging bytes. A left overhang is also allowed at
    /// target offset zero, as in [`Self::overhang_prefix_at_most`].
    ///
    /// Only scores at most `k` are reported. Ends increase within each query.
    /// `ControlFlow::Break(())` stops the entire batch. An empty target produces
    /// no visits.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions cannot be accommodated.
    ///
    /// # Panics
    /// Panics if `edge` was prepared for a different query width.
    pub fn overhang_suffix_at_most(
        &self,
        target: &[u8],
        k: usize,
        edge: &ShortOverhang,
        visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        self.overhang::<true>(target, k, edge, visit)
    }

    fn overhang<const SUFFIX: bool>(
        &self,
        target: &[u8],
        k: usize,
        edge: &ShortOverhang,
        mut visit: impl FnMut(usize, usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        assert_eq!(self.width, edge.width, "overhang width differs from batch");
        let n = target.len();
        check_lengths(self.width, n)?;
        if n == 0 {
            return Ok(ControlFlow::Continue(()));
        }
        // Infix scores are at most m, but the caller's original k determines
        // how many real prefix ends to report even when it is larger than m.
        let bound = k.min(self.width);
        let (text, limit, ceiling) = if SUFFIX {
            let (limit, ceiling) = edge.suffix_bounds(bound);
            if limit == 0 {
                return Ok(ControlFlow::Continue(()));
            }
            // At r >= 1 at most m-1 query bytes remain and at least penalty(1)
            // edits are already spent. Earlier target bytes cannot participate.
            let take = self.width - 1 + bound - (edge.positive & 1) as usize;
            (&target[n.saturating_sub(take)..], limit, ceiling)
        } else {
            if edge.score.saturating_sub(n) > bound {
                return Ok(ControlFlow::Continue(()));
            }
            let end = n.min(self.width.saturating_add(k));
            (&target[..end], 0, 0)
        };
        let bounds = super::Suffix { n, limit, ceiling };
        #[cfg(any(
            all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
            all(
                any(feature = "avx2", feature = "avx512"),
                target_arch = "x86_64",
                target_pointer_width = "64"
            )
        ))]
        if self.count > 1 {
            use super::Ends;
            let positive = edge.positive;
            let score = edge.score;
            let ends = if SUFFIX {
                Ends::Suffix {
                    positive,
                    score,
                    bounds,
                }
            } else {
                Ends::Prefix { positive, score }
            };
            #[cfg(all(feature = "neon", target_arch = "aarch64", target_feature = "neon"))]
            return Ok(super::neon::scan(self, text, bound, ends, visit));
            #[cfg(all(
                any(feature = "avx2", feature = "avx512"),
                target_arch = "x86_64",
                target_pointer_width = "64"
            ))]
            if let Some(kernel) = &self.x86 {
                return Ok(kernel.scan::<SUFFIX>(self, text, bound, ends, visit));
            }
        }
        let scan = Scan::<SUFFIX> {
            batch: self,
            edge,
            text,
            k: bound,
            bounds,
        };
        // Keep the table stride, but use fewer registers in a partial group.
        // A single query (including a one-lane remainder) is a scalar word loop.
        macro_rules! groups {
            ($tables:expr, $scan:ident, $lanes:ident, $small:literal, $half:literal) => {
                for (group, table) in $tables.chunks_exact(self.rows).enumerate() {
                    let base = group * $lanes;
                    let flow = match self.count - base {
                        1 => scan.$scan::<1>(table, base, &mut visit),
                        2..=$small => scan.$scan::<$small>(table, base, &mut visit),
                        left if left <= $half => scan.$scan::<$half>(table, base, &mut visit),
                        _ => scan.$scan::<$lanes>(table, base, &mut visit),
                    };
                    if flow.is_break() {
                        return Ok(flow);
                    }
                }
            };
        }
        match &self.masks {
            Masks::Narrow(masks) => groups!(masks, narrow, NARROW, 4, 8),
            Masks::Wide(masks) => groups!(masks, wide, WIDE, 2, 4),
            #[cfg(any(
                all(feature = "neon", target_arch = "aarch64", target_feature = "neon"),
                all(
                    any(feature = "avx2", feature = "avx512"),
                    target_arch = "x86_64",
                    target_pointer_width = "64"
                )
            ))]
            _ => unreachable!("compact masks always use a vector kernel"),
        }
        Ok(ControlFlow::Continue(()))
    }
}

struct Scan<'a, const SUFFIX: bool> {
    batch: &'a ShortInfixBatch,
    edge: &'a ShortOverhang,
    text: &'a [u8],
    k: usize,
    bounds: super::Suffix,
}

macro_rules! scan {
    ($name:ident, $word:ty, $stride:ident) => {
        impl<const SUFFIX: bool> Scan<'_, SUFFIX> {
            fn $name<const L: usize>(
                &self,
                table: &[[$word; $stride]],
                base: usize,
                visit: &mut impl FnMut(usize, usize, usize) -> ControlFlow<()>,
            ) -> ControlFlow<()> {
                count!(attempts: 1);
                let used = (self.batch.count - base).min(L);
                let k = self.k as $word;
                let width = self.edge.width as u32;
                let shift = width - 1;
                let initial = if SUFFIX && self.text.len() < self.bounds.n {
                    <$word>::MAX // An interior restart must not discount the left edge.
                } else {
                    self.edge.positive as $word
                };
                let mut pv = [initial; L];
                let mut mv = [0 as $word; L];
                let mut scores = [self.edge.score as $word; L];
                for (at, &byte) in self.text.iter().enumerate() {
                    count!(columns: 1, words: L);
                    let eq = &table[self.batch.indices[byte as usize] as usize];
                    let mut min = <$word>::MAX;
                    for j in 0..L {
                        let (ph, mh) = advance_lane!(pv[j], mv[j], eq[j]);
                        if !SUFFIX {
                            scores[j] = scores[j] + ((ph >> shift) & 1) - ((mh >> shift) & 1);
                            min = min.min(scores[j]);
                        }
                    }
                    if !SUFFIX && min <= k {
                        for (j, &score) in scores[..used].iter().enumerate() {
                            if score <= k {
                                visit(base + j, at + 1, score as usize)?;
                            }
                        }
                    }
                }
                if SUFFIX {
                    // D(0,n) = 0: reduce the final column once instead of tracking
                    // a running score on every input byte. Ignore padding rows.
                    let mask = <$word>::MAX >> (<$word>::BITS - width);
                    let mut min = <$word>::MAX;
                    for j in 0..L {
                        scores[j] = ((pv[j] & mask).count_ones() - (mv[j] & mask).count_ones()) as $word;
                        min = min.min(scores[j]);
                    }
                    for step in self.bounds.steps(self.edge.width, self.edge.positive) {
                        if min as usize > step.ceiling {
                            break;
                        }
                        let penalty = step.penalty as $word;
                        let shift = step.shift;
                        min = <$word>::MAX;
                        for j in 0..L {
                            scores[j] = scores[j] + ((mv[j] >> shift) & 1) - ((pv[j] >> shift) & 1);
                            min = min.min(scores[j]);
                        }
                        if min + penalty <= k {
                            for (j, &score) in scores[..used].iter().enumerate() {
                                if score + penalty <= k {
                                    visit(base + j, step.end, (score + penalty) as usize)?;
                                }
                            }
                        }
                    }
                }
                ControlFlow::Continue(())
            }
        }
    };
}

scan!(narrow, u32, NARROW);
scan!(wide, u64, WIDE);
