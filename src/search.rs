//! Score bounds and exact-pass scheduling. Kernels see only one inclusive bound.

use crate::kernel::{
    Block, Profile, Sequence, center_projection, distance_trial, retry_projection,
};

/// Observations from a literal score search. The hint affects scheduling
/// only. A complete trial can prove a minimum, and a script an upper bound.
#[derive(Default)]
pub(crate) struct ScorePlan<'a> {
    pub hint: Option<usize>,
    pub minimum: usize,
    pub script: Option<usize>,
    pub after_pilot: Option<(&'a [u8], &'a [u8])>,
}

#[derive(Clone, Copy)]
pub(crate) struct Budget {
    /// Mandatory cost from the length difference, before any heuristics.
    pub lower: usize,
    /// Cost of a feasible alignment, independent of the caller's cutoff.
    pub upper: usize,
    /// Only a restrictive inclusive cutoff constrains the search schedule.
    pub cutoff: Option<usize>,
}

impl Budget {
    pub fn global(m: usize, n: usize, cutoff: Option<usize>) -> Self {
        Self::new(m.abs_diff(n), m.max(n), cutoff)
    }

    pub fn semiglobal(m: usize, n: usize, cutoff: Option<usize>) -> Self {
        // No span is longer than n, and the empty span always costs m.
        Self::new(m.saturating_sub(n), m, cutoff)
    }

    fn new(lower: usize, upper: usize, cutoff: Option<usize>) -> Self {
        Self {
            lower,
            upper,
            cutoff: cutoff.filter(|&k| k < upper),
        }
    }

    pub fn ceiling(self) -> usize {
        self.cutoff.unwrap_or(self.upper)
    }

    pub fn impossible(self) -> bool {
        self.ceiling() < self.lower
    }

    /// For semiglobal alignment a positive gap-only cutoff forces the
    /// entire target: even a one-byte shorter span would cost too much.
    pub fn gap_only(self) -> bool {
        self.lower != 0 && self.cutoff == Some(self.lower)
    }

    /// Semiglobal searches and small traces double the absolute bound.
    /// Never start below the mandatory gap. An incumbent may make even
    /// the feasible upper bound uninteresting to a score-only caller.
    pub fn doubling<T>(self, last: usize, pass: impl FnMut(usize) -> Option<T>) -> Option<T> {
        self.double_to::<false, _>(last, 64, pass)
    }

    /// A leaf can fit the full rectangle. Avoid recording it twice when
    /// the remaining widening is less than one word.
    pub fn trace_leaf<T>(self, slack: usize, pass: impl FnMut(usize) -> Option<T>) -> Option<T> {
        self.double_to::<true, _>(self.upper, slack, pass)
    }

    fn double_to<const TRACE: bool, T>(
        self,
        last: usize,
        slack: usize,
        mut pass: impl FnMut(usize) -> Option<T>,
    ) -> Option<T> {
        let last = last.min(self.ceiling());
        debug_assert!(self.lower <= last);
        let mut k = self.cutoff.unwrap_or(self.lower + slack).min(last);
        loop {
            if TRACE && last - k < 64 {
                k = last;
            }
            let hit = attempt!(k, pass(k));
            if hit.is_some() || k == last {
                return hit;
            }
            k = k.saturating_mul(2).min(last);
        }
    }

    /// An estimate includes the mandatory gap. It can seed the search,
    /// never restrict acceptance or establish a lower bound by itself.
    pub fn global_start(self, hint: Option<usize>) -> usize {
        if let Some(k) = self.cutoff {
            return k;
        }
        let overlap = self.upper - self.lower;
        match hint {
            Some(d) => d.clamp(self.lower, self.upper),
            None => self.lower + initial_slack(self.lower, overlap).min(overlap),
        }
    }

    // Recording capacity and the first scheduled attempt must refer to
    // the same bound when a feasible script avoids a near-complete miss.
    pub(crate) fn first_pass(self, longer: usize, hint: Option<usize>) -> usize {
        if let Some(k) = self.cutoff {
            return k;
        }
        let slack = (self.global_start(hint) - self.lower).max(1);
        if self.upper < longer && self.upper - self.lower <= slack.saturating_mul(2) {
            self.upper
        } else {
            self.lower + slack
        }
    }

    /// Score-only searches can try a narrower pass without reserving trace
    /// storage. Reuse the same profile and block buffer on a miss. In
    /// particular, a failed pilot never rejects the caller's hard cutoff.
    pub fn score_global(
        mut self,
        profile: &Profile,
        target: Sequence<'_>,
        plan: ScorePlan<'_>,
        blocks: &mut Vec<Block>,
    ) -> Option<usize> {
        let ScorePlan {
            hint,
            minimum,
            script,
            after_pilot,
        } = plan;
        // A feasible script can shrink the final bounded pass without
        // disabling a cheaper pilot selected for the original request.
        // Unbounded searches still widen towards the proven upper bound.
        let requested = self.cutoff.or(hint);
        if let Some(cost) = script {
            if self.cutoff.is_some() {
                self.cutoff = Some(cost);
            } else {
                self.upper = cost;
            }
        }
        let mut pass = |k, reached: &mut usize| distance_trial(profile, target, k, blocks, reached);
        if let Some(requested) = requested
            && let Some(k) = self.pilot(profile, target, requested.min(self.upper))
            && k >= minimum
            && k < self.ceiling()
            && let Some(score) = attempt!(k, pass(k, &mut 0))
        {
            return Some(score);
        }
        // A cheap pilot retains priority even when a script capped a wide
        // request. Never repeat the pilot or script scan on proof refusal.
        if let Some((q, t)) = after_pilot
            && let Some(result) = crate::certified::attempt(q, t, self.ceiling(), script, false)
        {
            return result.into_score();
        }
        // Don't replay a bound already excluded by a complete wavefront.
        let start = if self.global_start(hint) < minimum {
            Some(minimum)
        } else {
            hint
        };
        self.search_global(profile, target, start, pass)
    }

    /// A very wide request can be expensive even on nearly equal inputs.
    /// Check a single interior word, independent of any estimate from the
    /// ends. Only speculate when the proposed band is much narrower.
    fn pilot(self, profile: &Profile, target: Sequence<'_>, requested: usize) -> Option<usize> {
        let overlap = self.upper - self.lower;
        if requested < 512 || overlap < 1024 || self.lower >= requested / 4 {
            return None;
        }
        let k = self.lower + center_projection::<1>(profile, target).max(128);
        (k <= requested / 4).then_some(k)
    }

    /// Widen slack above the gap. Only an actual script can reduce the
    /// ceiling; samples and progress affect the next attempt, not acceptance.
    pub fn search_global<T>(
        self,
        profile: &Profile,
        target: Sequence<'_>,
        hint: Option<usize>,
        mut pass: impl FnMut(usize, &mut usize) -> Option<T>,
    ) -> Option<T> {
        if let Some(k) = self.cutoff {
            return attempt!(k, pass(k, &mut 0));
        }
        let gap = self.lower;
        let limit = self.upper - gap;
        let scripted = self.upper < profile.len.max(target.len());
        // On nonempty inputs, allow one substitution even for a hint at
        // or below the gap. The literal skew probe already tried a pure
        // embedding; a one-edit miss needn't restart at the full seed.
        debug_assert!(limit > 0);
        let seed = initial_slack(gap, limit);
        let mut slack = self.first_pass(profile.len.max(target.len()), hint) - gap;
        let mut previous = None;
        loop {
            let mut reached = 0;
            let hit = attempt!(gap + slack, pass(gap + slack, &mut reached));
            if hit.is_some() || slack == limit {
                return hit;
            }
            let next = if scripted {
                // Space intermediate passes backwards from the script so a
                // cap never lands just short of it. Each jump at least doubles
                // slack and costs at most 16x the previous slack or seed.
                let cap = slack.max(seed).saturating_mul(16);
                let mut next = limit;
                while next > cap {
                    next = next.div_ceil(8);
                }
                next
            } else if slack >= 256
                && previous.is_none_or(|c| c < target.len() / 2)
                && reached >= target.len() - target.len() / 4
            {
                // A large, nearly complete pass is expensive to replay at
                // twice its width. Don't slow growth on repeated late misses:
                // they can indicate an entire burst of edits near the end.
                slack + slack / 3
            } else if previous.is_none() {
                let doubled = slack.saturating_mul(2).max(seed).min(limit);
                let projection = retry_projection(profile, target, slack.max(seed), doubled);
                if reached >= 4096 && slack >= seed && gap <= slack {
                    let rate = slack + slack / 5;
                    (rate.saturating_mul(target.len()) / reached)
                        .min(projection.saturating_mul(2))
                        .min(slack.saturating_mul(64))
                        .max(doubled)
                } else {
                    projection.max(doubled)
                }
            } else {
                slack.saturating_mul(2)
            };
            previous = Some(reached);
            slack = next.min(limit);
        }
    }
}

pub(crate) fn initial_slack(gap: usize, overlap: usize) -> usize {
    (gap.min(overlap) / 4).max(64)
}

/// A longer anchored span exceeds k on length difference alone. Also used
/// before dimensions have been checked, so do not assume m + k fits.
pub(crate) fn anchored_extent(m: usize, n: usize, k: usize) -> usize {
    m.saturating_add(k).min(n)
}
