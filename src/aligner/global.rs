//! Global scoring, literal shortcuts and exact continuation after a diagonal probe.

use super::{AlignError, EditOperation, EqualityPair, Run, RunAlignment, check_lengths};
use crate::certified::{self, Answer};
use crate::kernel::{Fresh, Profile, Scratch, Sequence, Workspace};
use crate::path::{self, Output};
use crate::search::{Budget, ScorePlan};
use crate::word;

#[cfg(test)]
mod tests;
mod wave;

/// Reusable probe for global Levenshtein alignment with literal byte equality.
///
/// Construction trims matching ends and tries to prove that the diagonal is
/// optimal. If inconclusive, callers can try another algorithm before using
/// [`Self::distance_at_most`] or [`Self::align_runs`] to finish the search.
pub struct GlobalProbe<'a> {
    core: Core<'a>,
    diagonal: Option<Diagonal>,
}

impl<'a> GlobalProbe<'a> {
    /// Borrows both inputs and eagerly tries the diagonal proof, without allocating.
    pub fn new(query: &'a [u8], target: &'a [u8]) -> Self {
        let core = Core::new(query, target);
        Self {
            core,
            diagonal: certified_diagonal::<true>(core.query, core.target, usize::MAX),
        }
    }

    /// The proven optimal score, or `None` if the diagonal proof was inconclusive.
    /// Unequal lengths are inconclusive; `None` never means a cutoff miss.
    pub fn diagonal_score(&self) -> Option<usize> {
        self.diagonal.map(|diagonal| diagonal.score)
    }

    /// Exact global score up to the inclusive cutoff `k`, without repeating the proof.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
    /// cannot be accommodated.
    pub fn distance_at_most(&self, k: usize) -> Result<Option<usize>, AlignError> {
        if let Some(score) = self.diagonal_score() {
            return Ok((score <= k).then_some(score));
        }
        self.core.bounded::<false>(k, &mut Fresh)
    }

    /// One optimal global alignment as forward, coalesced runs, with an optional
    /// inclusive cutoff. Does not repeat the diagonal proof.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the required dimensions or buffers
    /// cannot be accommodated.
    pub fn align_runs(&self, k: Option<usize>) -> Result<Option<RunAlignment>, AlignError> {
        if let Some(diagonal) = self.diagonal {
            return self.core.finish_diagonal(diagonal, k);
        }
        self.core.align_runs::<false>(k, PathTrial::Standalone)
    }

    /// Finish a literal global score after another search hands off.
    ///
    /// The caller has already considered partitioning. This continuation
    /// skips partitioning and may certify a corridor before ordinary Myers.
    /// `cutoff` is inclusive. `hint` predicts the score, never a hard limit.
    /// With no cutoff a successful call always returns `Some`.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if exact fallback cannot fit.
    pub fn resume_distance(
        &self,
        cutoff: Option<usize>,
        hint: Option<usize>,
    ) -> Result<Option<usize>, AlignError> {
        let limit = cutoff.unwrap_or(usize::MAX);
        if let Some(d) = self.diagonal_score() {
            return Ok((d <= limit).then_some(d));
        }
        let c = self.core;
        if let Some(hit) = certified::restart(
            c.query,
            c.target,
            limit.min(c.query.len().max(c.target.len())),
            false,
        ) {
            return Ok(hit.into_score());
        }
        // A local workspace is also the non-speculating Myers route. The
        // final restart must not attempt another partition or corridor.
        let mut work = Scratch::default();
        if limit < c.query.len().max(c.target.len()) {
            c.bounded::<false>(limit, &mut work)
        } else {
            c.distance::<false>(hint, &mut work).map(Some)
        }
    }

    /// Recover an optimal global path after an external search hands off.
    /// As in [`Self::resume_distance`], skip partitioning. A failed prediction
    /// retries the inclusive `cutoff`, never the certificate. `None` as the
    /// cutoff permits every score, regardless of `hint`.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if required storage cannot fit.
    pub fn resume_runs(
        &self,
        cutoff: Option<usize>,
        hint: Option<usize>,
    ) -> Result<Option<RunAlignment>, AlignError> {
        if let Some(diagonal) = self.diagonal {
            return self.core.finish_diagonal(diagonal, cutoff);
        }
        let c = self.core;
        let limit = cutoff
            .unwrap_or(usize::MAX)
            .min(c.query.len().max(c.target.len()));
        match certified::restart(c.query, c.target, limit, true) {
            Some(Answer::Miss) => return Ok(None),
            Some(Answer::Path(hit)) => {
                if let Some(hit) = c.frame_hit(hit) {
                    return Ok(Some(hit));
                }
            }
            Some(Answer::Score(_)) => unreachable!("a path was requested"),
            None => {}
        }
        if let Some(k) = hint.filter(|&k| k <= limit / 2)
            && let Ok(Some(hit)) = c.align_runs::<false>(Some(k), PathTrial::Prediction)
        {
            return Ok(Some(hit));
        }
        c.align_runs::<false>(cutoff, PathTrial::Restart)
    }
}

pub(super) fn distance(
    query: &[u8],
    target: &[u8],
    hint: Option<usize>,
) -> Result<usize, AlignError> {
    Core::new(query, target).distance::<true>(hint, &mut Fresh)
}

pub(super) fn distance_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
    work: &mut impl Workspace,
) -> Result<Option<usize>, AlignError> {
    if k == 0 {
        return Ok((query == target).then_some(0));
    }
    if Budget::global(query.len(), target.len(), Some(k)).impossible() {
        return Ok(None);
    }
    Core::new(query, target).bounded::<true>(k, work)
}

impl Scratch {
    pub(crate) fn global(
        &mut self,
        query: &[u8],
        target: &[u8],
        k: usize,
    ) -> Result<Option<usize>, AlignError> {
        distance_at_most(query, target, k, self)
    }

    pub(crate) fn distance(&mut self, query: &[u8], target: &[u8]) -> Result<usize, AlignError> {
        Core::new(query, target).distance::<true>(None, self)
    }
}

fn shorter_first<'a>(query: &'a [u8], target: &'a [u8]) -> (&'a [u8], &'a [u8]) {
    if query.len() <= target.len() {
        (query, target)
    } else {
        (target, query)
    }
}

// Nonempty, dimension-checked inputs. Only score searches can swap sides;
// traceback keeps the original orientation and tie rules.
pub(super) fn score_with_equalities(
    query: &[u8],
    target: &[u8],
    budget: Budget,
    pairs: &[EqualityPair],
) -> Result<Option<usize>, AlignError> {
    if query == target {
        return Ok(Some(0));
    }
    let (short, long) = shorter_first(query, target);
    let (profile, text) = Profile::global_pair(Sequence::new(short), Sequence::new(long), pairs)?;
    Ok(budget.score_global(
        &profile,
        text,
        ScorePlan::default(),
        &mut profile.scratch()?,
    ))
}

pub(super) fn align_runs(
    query: &[u8],
    target: &[u8],
    k: Option<usize>,
) -> Result<Option<RunAlignment>, AlignError> {
    if Budget::global(query.len(), target.len(), k).impossible() {
        return Ok(None);
    }
    Core::new(query, target).align_runs::<true>(k, PathTrial::Standalone)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathTrial {
    Standalone,
    Prediction,
    Restart,
}

#[derive(Clone, Copy)]
struct Core<'a> {
    query: &'a [u8],
    target: &'a [u8],
    prefix: usize,
    suffix: usize,
}

impl<'a> Core<'a> {
    fn new(query: &'a [u8], target: &'a [u8]) -> Self {
        // An optimal literal global path can match common end bytes for free.
        let prefix = common_end::<false>(query, target);
        let query = &query[prefix..];
        let target = &target[prefix..];
        let suffix = common_end::<true>(query, target);
        Self {
            query: &query[..query.len() - suffix],
            target: &target[..target.len() - suffix],
            prefix,
            suffix,
        }
    }

    fn distance<const AUTO_PROBE: bool>(
        self,
        hint: Option<usize>,
        work: &mut impl Workspace,
    ) -> Result<usize, AlignError> {
        let (short, long) = shorter_first(self.query, self.target);
        match short.len() {
            0 => return Ok(long.len()),
            1 => return Ok(word::short(short, long)),
            _ => {}
        }

        let budget = Budget::global(short.len(), long.len(), None);
        if let Some(d) = self.checked_diagonal::<AUTO_PROBE>(
            budget.global_start(hint),
            usize::MAX,
            work.reusable().is_none(),
        )? {
            return Ok(d);
        }
        if short.len() <= word::WIDTH {
            if AUTO_PROBE && early_embedding(short, long) {
                return Ok(long.len() - short.len());
            }
            return Ok(word::short(short, long));
        }
        Ok(long_score::<AUTO_PROBE>(short, long, budget, hint, work)?
            .expect("the maximum bound admits every alignment"))
    }

    fn bounded<const AUTO_PROBE: bool>(
        self,
        k: usize,
        work: &mut impl Workspace,
    ) -> Result<Option<usize>, AlignError> {
        let (short, long) = shorter_first(self.query, self.target);
        let budget = Budget::global(short.len(), long.len(), Some(k));
        // Trimming may have made a formerly restrictive cutoff vacuous.
        // Keep the probe's proof state: never repeat a failed diagonal scan.
        if budget.cutoff.is_none() {
            return self.distance::<AUTO_PROBE>(None, work).map(Some);
        }
        let gap = budget.lower;
        if budget.impossible() {
            return Ok(None);
        }
        // An empty core has equal lower and upper bounds, so it was either
        // unrestricted or rejected above.
        if short.len() == 1 {
            let score = word::short(short, long);
            return Ok((score <= k).then_some(score));
        }
        if k == gap {
            // Attaining the gap allows only indels in one direction. The
            // nonempty equal-length core starts at a mismatch, so gap=0 misses.
            return Ok(
                (gap != 0 && subsequence_blocks(short, long, |_, _| {}).is_some()).then_some(gap),
            );
        }
        if let Some(d) = self.checked_diagonal::<AUTO_PROBE>(k, k, work.reusable().is_none())? {
            return Ok((d <= k).then_some(d));
        }
        if short.len() <= word::WIDTH {
            return Ok(word::short_at_most(short, long, k));
        }
        long_score::<AUTO_PROBE>(short, long, budget, None, work)
    }

    // Preserve the old dimension check: only a complete certificate at the
    // original threshold may bypass an otherwise unrepresentable band.
    fn checked_diagonal<const AUTO_PROBE: bool>(
        self,
        first: usize,
        cutoff: usize,
        standalone: bool,
    ) -> Result<Option<usize>, AlignError> {
        let checked = check_lengths(self.query.len(), self.target.len());
        let (short, long) = shorter_first(self.query, self.target);
        let gap = long.len() - short.len();
        // Many small verifications can share one partition. Don't repeat a
        // speculative tail classification in every local problem.
        if AUTO_PROBE && short.len() >= 256 && (gap == 0 || standalone && gap < short.len()) {
            return score_diagonal(short, long, first, cutoff, checked);
        }
        checked.map(|()| None)
    }

    fn align_runs<const AUTO_PROBE: bool>(
        self,
        limit: Option<usize>,
        trial: PathTrial,
    ) -> Result<Option<RunAlignment>, AlignError> {
        let (m, n) = (self.query.len(), self.target.len());
        let mut budget = Budget::global(m, n, limit);
        let limit = budget.cutoff;
        let gap = budget.lower;
        if budget.impossible() {
            return Ok(None);
        }
        if m == 0 || n == 0 {
            let op = if m == 0 {
                EditOperation::Delete
            } else {
                EditOperation::Insert
            };
            return self
                .framed_runs(gap, usize::from(gap != 0), |runs| {
                    if gap != 0 {
                        runs.push(Run { op, len: gap });
                    }
                })
                .map(Some);
        }
        if limit == Some(0) {
            return Ok(None); // The trimmed core starts at a mismatch.
        }
        if m.min(n) == 1 {
            let single = path::OneByte::literal(self.query, self.target);
            let score = single.score();
            if limit.is_some_and(|k| score > k) {
                return Ok(None);
            }
            return self
                .framed_runs(score, single.run_count(), |runs| runs.extend(single.runs()))
                .map(Some);
        }
        if limit == Some(gap) || (gap > 32 && gap >= m.min(n).div_ceil(2)) {
            if let Some(hit) = self.subsequence_runs(gap)? {
                return Ok(Some(hit));
            }
            if limit == Some(gap) {
                return Ok(None);
            }
            // A failed embedding only rules out the gap, not a higher cutoff.
        }
        if AUTO_PROBE
            && m >= 256
            && budget.ceiling() >= 32
            && let Some(diagonal) = certified_diagonal::<true>(self.query, self.target, usize::MAX)
        {
            return self.finish_diagonal(diagonal, limit);
        }
        check_lengths(m, n)?;
        if trial == PathTrial::Standalone && m.min(n) >= 2048 && budget.ceiling() >= 1024 {
            let (short, long) = shorter_first(self.query, self.target);
            let script = sparse_bound(short, long, limit);
            if let Some(cost) = script {
                if cost == gap {
                    return self.subsequence_runs(gap);
                }
                if limit.is_some() {
                    budget.cutoff = Some(cost);
                } else if cost > budget.global_start(None) {
                    budget.upper = cost;
                }
            }
            if let Some(answer) =
                certified::attempt(self.query, self.target, budget.ceiling(), script, true)
            {
                match answer {
                    Answer::Miss => return Ok(None),
                    Answer::Path(hit) => {
                        if let Some(hit) = self.frame_hit(hit) {
                            return Ok(Some(hit));
                        }
                    }
                    Answer::Score(_) => unreachable!("a path was requested"),
                }
            }
        }
        let Some((score, mut runs)) = path::find_global::<Vec<Run>>(
            self.query,
            self.target,
            &[],
            budget,
            self.prefix,
            trial == PathTrial::Prediction,
        )?
        else {
            return Ok(None);
        };
        runs.append_run(0, EditOperation::Match, self.suffix)?;
        Ok(Some(self.result(score, runs)))
    }

    fn frame_hit(self, mut hit: RunAlignment) -> Option<RunAlignment> {
        // Trimmed ends border mismatches. Refuse a speculative result if
        // even the final outer framing cannot reserve the required slots.
        let extra = usize::from(self.prefix != 0) + usize::from(self.suffix != 0);
        hit.runs.try_reserve_exact(extra).ok()?;
        if self.prefix != 0 {
            hit.runs.insert(
                0,
                Run {
                    op: EditOperation::Match,
                    len: self.prefix,
                },
            );
        }
        hit.runs
            .append_run(0, EditOperation::Match, self.suffix)
            .ok()?;
        Some(self.result(hit.score, hit.runs))
    }

    fn finish_diagonal(
        self,
        diagonal: Diagonal,
        limit: Option<usize>,
    ) -> Result<Option<RunAlignment>, AlignError> {
        if limit.is_some_and(|k| diagonal.score > k) {
            return Ok(None);
        }
        // A nonempty trimmed core begins and ends with mismatches.
        let core_runs = (2 * diagonal.groups).saturating_sub(1);
        self.framed_runs(diagonal.score, core_runs, |runs| {
            let mut i = 0;
            while i < self.query.len() {
                // Trimming (or the preceding match block) already found this mismatch.
                let changed = 1 + self.query[i + 1..]
                    .iter()
                    .zip(&self.target[i + 1..])
                    .take_while(|(x, y)| x != y)
                    .count();
                runs.push(Run {
                    op: EditOperation::Mismatch,
                    len: changed,
                });
                i += changed;
                let matched = common_end::<false>(&self.query[i..], &self.target[i..]);
                if matched != 0 {
                    runs.push(Run {
                        op: EditOperation::Match,
                        len: matched,
                    });
                    i += matched;
                }
            }
        })
        .map(Some)
    }

    fn subsequence_runs(self, gap: usize) -> Result<Option<RunAlignment>, AlignError> {
        let (short, long) = shorter_first(self.query, self.target);
        let op = if self.query.len() < self.target.len() {
            EditOperation::Delete
        } else {
            EditOperation::Insert
        };
        // Confirm the embedding and count exact runs before allocating anything.
        let mut blocks = 0;
        let Some(trailing) = subsequence_blocks(short, long, |_, _| blocks += 1) else {
            return Ok(None);
        };
        debug_assert!(trailing > 0);
        self.framed_runs(gap, 2 * blocks + 1, |runs| {
            let end = subsequence_blocks(short, long, |skip, matched| {
                debug_assert!(skip > 0);
                runs.push(Run { op, len: skip });
                runs.push(Run {
                    op: EditOperation::Match,
                    len: matched,
                });
            });
            debug_assert_eq!(end, Some(trailing));
            runs.push(Run { op, len: trailing });
        })
        .map(Some)
    }

    fn framed_runs(
        self,
        score: usize,
        core_runs: usize,
        emit: impl FnOnce(&mut Vec<Run>),
    ) -> Result<RunAlignment, AlignError> {
        // Every proven run consumes at least one byte of the original longer input.
        let count = usize::from(self.prefix != 0) + core_runs + usize::from(self.suffix != 0);
        let mut runs = Vec::new();
        runs.try_reserve_exact(count)
            .map_err(|_| AlignError::InputTooLong)?;
        if self.prefix != 0 {
            runs.push(Run {
                op: EditOperation::Match,
                len: self.prefix,
            });
        }
        emit(&mut runs);
        if self.suffix != 0 {
            runs.push(Run {
                op: EditOperation::Match,
                len: self.suffix,
            });
        }
        debug_assert_eq!(runs.len(), count);
        Ok(self.result(score, runs))
    }

    fn result(self, score: usize, runs: Vec<Run>) -> RunAlignment {
        RunAlignment {
            score,
            target: 0..self.prefix + self.target.len() + self.suffix,
            runs,
        }
    }
}

#[derive(Clone, Copy)]
struct Diagonal {
    score: usize,
    groups: usize,
}

// The original full proof is available on equal lengths even when
// padded band arithmetic cannot fit. This exception must not admit a
// prefix miss, an unmatched tail or a proof ignoring the first tag.
fn score_diagonal(
    q: &[u8],
    t: &[u8],
    first: usize,
    cutoff: usize,
    checked: Result<(), AlignError>,
) -> Result<Option<usize>, AlignError> {
    match checked {
        Ok(()) => Ok(certified_diagonal::<false>(q, t, cutoff).map(|hit| hit.score)),
        Err(error) if first >= 32 && q.len() == t.len() => {
            certified_diagonal::<true>(q, t, usize::MAX)
                .map(|hit| Some(hit.score))
                .ok_or(error)
        }
        Err(error) => Err(error),
    }
}

// One high bit per nonzero byte of an XOR. Adding 127 to a byte's low
// seven bits cannot carry into its neighbor. The high bit of the sum
// detects any nonzero low bit, and the OR preserves the original high bit.
#[inline]
pub(crate) fn changed_lanes(x: u64) -> u64 {
    let low = 0x7f7f_7f7f_7f7f_7f7f;
    (((x & low) + low) | x) & !low
}

// Certify an exact diagonal script or return cutoff+1 on a proven prefix
// miss. A target-prefix crossing suffices even for unequal lengths.
// Probes and traces request the full proof.
fn certified_diagonal<const COUNT_RUNS: bool>(
    query: &[u8],
    target: &[u8],
    cutoff: usize,
) -> Option<Diagonal> {
    // Unequal lengths are score-only. GlobalProbe's public diagonal and
    // the direct trace continue to require two equally long inputs.
    if COUNT_RUNS && query.len() != target.len() {
        return None;
    }
    debug_assert!(query.len() <= target.len());
    let gap = target.len() - query.len();
    count!(tail_attempts: gap != 0);
    // Matched positions cancel from the byte counts. With disjoint mismatch
    // alphabets, each changed source byte is surplus; one edit removes at most
    // one surplus byte, and the diagonal changes exactly that many bytes.
    const SOURCE: u8 = 1;
    const TARGET: u8 = 2;
    let mut tags = [0; 256];
    // On equal-length prefixes a mismatching first pair forces one
    // edit. If it consumes query[0], only the remaining query can
    // supply the target class of later mismatches. If it inserts
    // target[0], query[0] supplies at most one more such byte, offset
    // by a required deletion. Thus later tags need not include the
    // first pair. Distance is nondecreasing along the main diagonal.
    let skip = !COUNT_RUNS && gap == 0 && query.first() != target.first();
    let (mut score, mut groups, mut previous_end) = (usize::from(skip), 0, 0);
    let mut i = score;
    if score > cutoff {
        return Some(Diagonal { score, groups });
    }
    let paired = &target[..query.len()];
    while i < query.len() {
        let (step, mut bits) = if i + 8 <= query.len() {
            let a = u64::from_le_bytes(*query[i..].first_chunk().unwrap());
            let b = u64::from_le_bytes(*paired[i..].first_chunk().unwrap());
            let diff = a ^ b;
            if diff == 0 {
                i += 8;
                // After a mixed word, three equal words complete a 32-byte
                // chunk. Only then switch to bulk equality.
                if i + 16 <= query.len() && query[i..i + 16] == paired[i..i + 16] {
                    i += 16;
                    i += matching_words(&query[i..], &paired[i..]);
                }
                continue;
            }
            (8, changed_lanes(diff))
        } else if query[i] != paired[i] {
            (1, 0x80)
        } else {
            i += 1;
            continue;
        };
        // Visit mismatches in byte order, preserving cutoff and run boundaries.
        while bits != 0 {
            let at = i + (bits.trailing_zeros() / 8) as usize;
            bits &= bits - 1;
            let (x, y) = (query[at], paired[at]);
            if tags[x as usize] == TARGET || tags[y as usize] == SOURCE {
                return None;
            }
            tags[x as usize] = SOURCE;
            tags[y as usize] = TARGET;
            if COUNT_RUNS {
                groups += usize::from(score == 0 || at != previous_end);
                previous_end = at + 1;
            }
            score += 1;
            // Stop a competing path after this target byte. If its query
            // prefix is no longer, the target-class excess forces at least
            // score edits. Consuming r extra can supply at most r more such
            // bytes, but then the remaining target is longer by gap+r.
            if score > cutoff {
                count!(tail_hits: gap != 0);
                return Some(Diagonal { score, groups });
            }
        }
        i += step;
    }
    // A target-only tail needs one edit per byte on our script. Charge
    // those bytes to the same potential only if no source tag conflicts.
    for &b in &target[query.len()..] {
        if tags[b as usize] == SOURCE {
            return None;
        }
    }
    count!(tail_hits: gap != 0);
    Some(Diagonal {
        score: score + gap,
        groups,
    })
}

// As in common_end, skip whole matching chunks. Leave the first
// mixed chunk to the classifier so its equal prefix does not need
// a separate byte-at-a-time scan.
#[inline]
fn matching_words(mut q: &[u8], mut t: &[u8]) -> usize {
    let len = q.len();
    #[cfg(target_arch = "x86_64")]
    skip_equal::<false, 512>(&mut q, &mut t);
    skip_equal::<false, 32>(&mut q, &mut t);
    len - q.len()
}

// Only standalone literal scores should try a wavefront. A GlobalProbe
// caller can already have tried one, but can still use a fresh partition.
// Scratch identifies nested verifications and committed restarts.
fn long_score<const AUTO_PROBE: bool>(
    short: &[u8],
    long: &[u8],
    budget: Budget,
    mut hint: Option<usize>,
    work: &mut impl Workspace,
) -> Result<Option<usize>, AlignError> {
    // A large mandatory gap makes even a narrow-slack Myers pass wide.
    // Keep the greedy embedding first. Only then can an extra cost be exact.
    if budget.lower >= short.len() {
        if subsequence_blocks(short, long, |_, _| {}).is_some() {
            return Ok(Some(budget.lower));
        }
        if work.reusable().is_none() {
            count!(extra_attempts: 1);
            let slack = budget.ceiling() - budget.lower;
            debug_assert!(slack > 0);
            let extra = if slack == 1 {
                small_excess::<false>(short, long)
            } else {
                small_excess::<true>(short, long)
            };
            if extra.is_some() || slack <= 2 {
                count!(extra_hits: 1);
                return Ok(extra.map(|d| budget.lower + d));
            }
        }
    }
    if hint.is_some_and(|h| h.max(budget.lower) <= word::BAND) {
        if let Some(d) = attempt!(word::BAND, word::sliding(short, long, word::BAND)) {
            return Ok(Some(d));
        }
        hint = None;
    }
    let mut script = if budget.ceiling() <= word::SCORE_BAND {
        None
    } else {
        sparse_bound(short, long, budget.cutoff)
    };
    if script == Some(budget.lower) {
        return Ok(script);
    }
    let mut minimum = budget.lower;
    let cap = script.unwrap_or(budget.ceiling());
    if AUTO_PROBE
        && work.reusable().is_none()
        && let Some(bounds) = wave::search(short, long, cap)
    {
        if bounds.lower > cap {
            count!(wave_misses: 1);
            return Ok(None);
        }
        if bounds.lower == bounds.upper {
            count!(wave_hits: 1);
            return Ok(Some(bounds.lower));
        }
        count!(wave_restarts: 1);
        minimum = bounds.lower;
        // A loose witness can suppress the anchored pilot and buy a
        // much wider corridor than the length gap warrants. For a new
        // displaced script, stay within twice the first Myers slack.
        let seed = crate::search::initial_slack(budget.lower, short.len());
        if bounds.upper < cap
            && bounds.upper <= long.len() / 2
            && (budget.lower == 0 || script.is_some() || bounds.upper - budget.lower <= 2 * seed)
        {
            // Reducing the ceiling would also shrink the first retry.
            // Try a newly certified narrow displacement in one pass.
            if budget.lower != 0 && script.is_none() && budget.cutoff.is_none() && hint.is_none() {
                hint = Some(bounds.upper);
            }
            script = Some(bounds.upper);
        }
    }
    let limit = script.unwrap_or(budget.ceiling());
    if limit <= word::SCORE_BAND {
        return Ok(attempt!(limit, word::sliding(short, long, limit)));
    }
    // With no pilot, keep the ordinary profile and scratch out of the
    // certificate's lifetime. Bounded and hinted calls first get their
    // original pilot opportunity in the shared score scheduler.
    let mut after_pilot = None;
    // Nested calls share every shortcut, cap and pilot but can never
    // dispatch another certificate, even if the admission geometry changes.
    if work.reusable().is_none() && short.len() >= certified::MIN_LEN {
        if hint.is_some() || budget.cutoff.is_some() {
            after_pilot = Some((short, long));
        } else if let Some(answer) = certified::attempt(short, long, budget.upper, script, false) {
            return Ok(answer.into_score());
        }
    }
    let profile = work.profile::<true>(Sequence::new(short), &[])?;
    work.run(profile, |profile, blocks| {
        budget.score_global(
            profile,
            Sequence::new(long),
            ScorePlan {
                hint,
                minimum,
                script,
                after_pilot,
            },
            blocks,
        )
    })
}

// Among scripts inserting the length gap at one position, track the
// minimum number of substitutions. At each prefix either put the gap
// at the new end, or extend the best previous placement by one pair.
// Both costs are nondecreasing. Only a completed scan gives an upper
// bound, and an even cheaper script can use several gaps.
fn single_gap_bound(q: &[u8], t: &[u8], limit: usize) -> Option<usize> {
    count!(single_gap_attempts: 1);
    let gap = t.len() - q.len();
    let (mut prefix, mut best) = (0, 0);
    for (i, &b) in q.iter().enumerate() {
        prefix += usize::from(b != t[i]);
        best = prefix.min(best + usize::from(b != t[gap + i]));
        if best > limit {
            return None;
        }
    }
    count!(single_gap_bounds: 1);
    Some(gap + best)
}

// Build a feasible script across the *whole* trimmed core instead of
// extrapolating a burst or a quiet stretch. Skip equal runs and reconnect
// across short edits. False anchors can make the script dearer, never cheaper
// than the optimum. Dense or unrecognizable inputs keep the normal schedule.
fn sparse_bound(mut a: &[u8], mut b: &[u8], cutoff: Option<usize>) -> Option<usize> {
    const ANCHOR: usize = 4;
    // For bounded searches, aim to save at least half the band or avoid
    // the profile altogether. Stop paying for anchors once neither is likely.
    let ceiling = cutoff.map_or(usize::MAX, |k| (k / 2).max(word::BAND));
    let n = a.len();
    let limit = (n / 16).min(ceiling);
    if b.len() - n > limit {
        return None;
    }

    // Visit anchors in increasing order of the longer skip, diagonal first.
    fn reconnect(a: &[u8], b: &[u8], lookahead: usize) -> Option<(usize, usize)> {
        for i in 1..=lookahead {
            let x = a.get(i..)?.first_chunk::<ANCHOR>()?;
            let y = b.get(i..)?.first_chunk::<ANCHOR>()?;
            if x == y {
                return Some((i, i));
            }
            for j in (0..i).rev() {
                if b[j..].first_chunk() == Some(x) {
                    return Some((i, j));
                }
                if a[j..].first_chunk() == Some(y) {
                    return Some((j, i));
                }
            }
        }
        None
    }

    // Reconnecting costs quadratic work in the lookahead. Only a long
    // unbounded search justifies the full window and riding out a dense
    // prefix. Otherwise allow one window of headroom over the rate needed
    // to fit the script. limit >= 4 here, and cost * stride <= n in the loop.
    let cheap = n < 4096 || cutoff.is_some();
    let lookahead = if cheap { 8 } else { 16 };
    let stride = n / limit;
    let mut cost = 0;
    while cost <= limit && (!cheap || cost.saturating_sub(lookahead) * stride <= n - a.len()) {
        let Some((mut i, mut j)) = reconnect(a, b, lookahead) else {
            let tail = a.len().max(b.len());
            return (tail <= lookahead + ANCHOR && cost + tail <= ceiling).then_some(cost + tail);
        };
        // Pair the skipped bytes on the diagonal and insert/delete the
        // remainder. Don't charge an entire cluster for two nearby edits.
        let changed = a[..i].iter().zip(&b[..j]).filter(|(x, y)| x != y).count();
        cost += changed + i.abs_diff(j);
        let mut matched = ANCHOR + common_end::<false>(&a[i + ANCHOR..], &b[j + ANCHOR..]);
        if i == j && changed == i {
            // A run of substitutions ties a single gap of the same length.
            // Since a[0] != b[0] and a[i] == b[i], at most one shift can
            // start a match. Only switch if it consumes at least as much
            // on both sides, so both scans amortize over the chosen run.
            let (x, y) = if a[0] == b[i] { (0, i) } else { (i, 0) };
            let shifted = common_end::<false>(&a[x..], &b[y..]);
            if shifted >= matched + i {
                (i, j, matched) = (x, y, shifted);
            }
        }
        a = &a[i + matched..];
        b = &b[j + matched..];
    }
    None
}

// At (i,j), subtract j-i from the price. Skipping a long byte is now
// free, substituting costs one and skipping a short byte costs two.
// Track the longest short prefix affordable at each excess for column j.
// Matching from a smaller prefix cannot beat skipping the current long
// byte at that frontier. A substitution uses the previous
// column's cheaper frontier. Skipping a short byte uses the current
// column's free frontier, including the initial skip at column zero.
fn small_excess<const TWO: bool>(short: &[u8], long: &[u8]) -> Option<usize> {
    let (mut free, mut one, mut two) = (0, 0, 1);
    for &byte in long {
        debug_assert!(free <= one && one < short.len());
        let old_one = one;
        one = (one + usize::from(short[one] == byte)).max(free + 1);
        if one == short.len() {
            return Some(1);
        }
        free += usize::from(short[free] == byte);
        // Reaching the end at two does not rule out reaching it later at one.
        if TWO && two < short.len() {
            two = (two + usize::from(short[two] == byte)).max(old_one.max(free) + 1);
        }
        debug_assert!(!TWO || one <= two && two <= short.len());
    }
    (TWO && two == short.len()).then_some(2)
}

// A complete embedding in any prefix attains the length bound for the
// entire core. On failure, leave the original single-word pass untouched.
fn early_embedding(short: &[u8], long: &[u8]) -> bool {
    let m = short.len();
    let n = long.len();
    debug_assert!((2..=word::WIDTH).contains(&m));
    if n < 256 || n < 8 * m {
        return false;
    }
    // Estimate whether the prefix is worth scanning. Collisions can
    // admit extra trials, but the embedding itself compares literal bytes.
    let mask = |s: &[u8]| {
        s.iter()
            .fold(0u64, |bits, &b| bits | 1u64.rotate_left(b.into()))
    };
    let sample = mask(&long[..32]);
    if (n < 32 * m && sample.count_ones() > 8) || mask(short) & !sample != 0 {
        return false;
    }
    let limit = (n / 4).max(6 * m);
    subsequence_blocks(short, &long[..limit], |_, _| {}).is_some()
}

// Earliest matches leave the most room for all remaining bytes. The trailing
// skip is positive for a full nonempty trimmed core but can be zero when
// probing just a prefix of the longer input.
fn subsequence_blocks(
    mut short: &[u8],
    mut long: &[u8],
    mut block: impl FnMut(usize, usize),
) -> Option<usize> {
    while let Some((&first, rest)) = short.split_first() {
        let spare = long.len() - short.len();
        let skip = long[..=spare].iter().position(|&b| b == first)?;
        let tail = &long[skip + 1..];
        let extra = common_end::<false>(rest, tail);
        block(skip, 1 + extra);
        short = &rest[extra..];
        long = &tail[extra..];
    }
    Some(long.len())
}

#[inline]
fn chunk<const REVERSE: bool, const N: usize>(bytes: &[u8]) -> Option<(&[u8; N], &[u8])> {
    if REVERSE {
        bytes.split_last_chunk().map(|(rest, last)| (last, rest))
    } else {
        bytes.split_first_chunk()
    }
}

#[inline]
fn skip_equal<const REVERSE: bool, const N: usize>(a: &mut &[u8], b: &mut &[u8]) {
    while let (Some((x, tail_a)), Some((y, tail_b))) =
        (chunk::<REVERSE, N>(a), chunk::<REVERSE, N>(b))
    {
        if x != y {
            break;
        }
        (*a, *b) = (tail_a, tail_b);
    }
}

pub(crate) fn common_end<const REVERSE: bool>(mut a: &[u8], mut b: &[u8]) -> usize {
    let len = a.len();
    // Bulk equality amortizes the loop on long x86 flanks. Keep the chunk
    // small enough to limit the rescan after a mismatch inside a chunk.
    // On Apple Silicon the 32-byte loop was faster, especially in reverse.
    #[cfg(target_arch = "x86_64")]
    skip_equal::<REVERSE, 512>(&mut a, &mut b);
    skip_equal::<REVERSE, 32>(&mut a, &mut b);
    len - a.len()
        + if REVERSE {
            a.iter()
                .rev()
                .zip(b.iter().rev())
                .take_while(|(x, y)| x == y)
                .count()
        } else {
            a.iter().zip(b).take_while(|(x, y)| x == y).count()
        }
}
