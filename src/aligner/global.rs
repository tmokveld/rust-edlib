//! Global scoring, literal shortcuts and exact continuation after a diagonal probe.

use super::{AlignError, EditOperation, EqualityPair, Run, RunAlignment, check_lengths};
use crate::kernel::{Profile, Sequence};
use crate::path::{self, Output};
use crate::search::Budget;
use crate::word;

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
            diagonal: certified_diagonal::<true>(core.query, core.target),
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
        self.core.bounded::<false>(k)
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
        self.core.align_runs::<false>(k)
    }
}

pub(super) fn distance(
    query: &[u8],
    target: &[u8],
    hint: Option<usize>,
) -> Result<usize, AlignError> {
    Core::new(query, target).distance::<true>(hint)
}

pub(super) fn distance_at_most(
    query: &[u8],
    target: &[u8],
    k: usize,
) -> Result<Option<usize>, AlignError> {
    if k == 0 {
        return Ok((query == target).then_some(0));
    }
    if Budget::global(query.len(), target.len(), Some(k)).impossible() {
        return Ok(None);
    }
    Core::new(query, target).bounded::<true>(k)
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
    budget.score_global(&profile, text, None)
}

pub(super) fn align_runs(
    query: &[u8],
    target: &[u8],
    k: Option<usize>,
) -> Result<Option<RunAlignment>, AlignError> {
    if Budget::global(query.len(), target.len(), k).impossible() {
        return Ok(None);
    }
    Core::new(query, target).align_runs::<true>(k)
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
        mut hint: Option<usize>,
    ) -> Result<usize, AlignError> {
        let (short, long) = shorter_first(self.query, self.target);
        match short.len() {
            0 => return Ok(long.len()),
            1 => return Ok(word::short(short, long)),
            _ => {}
        }

        let mut budget = Budget::global(short.len(), long.len(), None);
        let first = budget.global_start(hint);
        if AUTO_PROBE {
            if let Some(diagonal) = self.maybe_diagonal::<false>(first) {
                return Ok(diagonal.score);
            }
        }
        check_lengths(short.len(), long.len())?;
        if short.len() <= word::WIDTH {
            return Ok(word::short(short, long));
        }
        if embedded(short, long) {
            return Ok(budget.lower);
        }
        // Reserve speculative sliding for small estimates. An ordinary
        // search just outside this band would otherwise scan twice.
        if first <= word::BAND {
            if let Some(d) = attempt!(word::BAND, word::sliding(short, long, word::BAND)) {
                return Ok(d);
            }
            // The sliding pass ruled out the entire small band. Resume at
            // the ordinary seed, with the same retry policy as an unhinted call.
            hint = None;
        }
        if let Some(cost) = sparse_bound(short, long) {
            if cost == budget.lower {
                return Ok(cost);
            }
            budget.upper = cost;
        }
        let profile = Profile::new(Sequence::new(short), &[])?;
        Ok(budget
            .score_global(&profile, Sequence::new(long), hint)?
            .expect("the maximum bound admits every global alignment"))
    }

    fn bounded<const AUTO_PROBE: bool>(self, k: usize) -> Result<Option<usize>, AlignError> {
        let (short, long) = shorter_first(self.query, self.target);
        let budget = Budget::global(short.len(), long.len(), Some(k));
        // Trimming may have made a formerly restrictive cutoff vacuous.
        // Keep the probe's proof state: never repeat a failed diagonal scan.
        if budget.cutoff.is_none() {
            return self.distance::<AUTO_PROBE>(None).map(Some);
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
        if AUTO_PROBE {
            if let Some(diagonal) = self.maybe_diagonal::<false>(k) {
                return Ok((diagonal.score <= k).then_some(diagonal.score));
            }
        }
        check_lengths(short.len(), long.len())?;
        if short.len() <= word::WIDTH {
            return Ok(word::short_at_most(short, long, k));
        }
        if k <= word::BAND {
            return Ok(attempt!(k, word::sliding(short, long, k)));
        }
        if embedded(short, long) {
            return Ok(Some(gap));
        }
        let profile = Profile::new(Sequence::new(short), &[])?;
        budget.score_global(&profile, Sequence::new(long), None)
    }

    fn align_runs<const AUTO_PROBE: bool>(
        self,
        limit: Option<usize>,
    ) -> Result<Option<RunAlignment>, AlignError> {
        let (m, n) = (self.query.len(), self.target.len());
        let budget = Budget::global(m, n, limit);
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
        if AUTO_PROBE {
            if let Some(diagonal) = self.maybe_diagonal::<true>(budget.ceiling()) {
                return self.finish_diagonal(diagonal, limit);
            }
        }
        check_lengths(m, n)?;
        let Some((score, mut runs)) =
            path::find_global::<Vec<Run>>(self.query, self.target, &[], budget, self.prefix)?
        else {
            return Ok(None);
        };
        runs.append_run(0, EditOperation::Match, self.suffix)?;
        Ok(Some(self.result(score, runs)))
    }

    fn maybe_diagonal<const COUNT_RUNS: bool>(self, budget: usize) -> Option<Diagonal> {
        // Avoid a whole-input scan on a short core or for a tight search.
        if self.query.len() >= 256 && budget >= 32 {
            certified_diagonal::<COUNT_RUNS>(self.query, self.target)
        } else {
            None
        }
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

fn certified_diagonal<const COUNT_RUNS: bool>(query: &[u8], target: &[u8]) -> Option<Diagonal> {
    if query.len() != target.len() {
        return None;
    }
    // Matched positions cancel from the byte counts. With disjoint mismatch
    // alphabets, each changed source byte is surplus; one edit removes at most
    // one surplus byte, and the diagonal changes exactly that many bytes.
    let (mut from, mut to) = ([0u64; 4], [0u64; 4]);
    let (mut score, mut groups, mut previous_end) = (0, 0, 0);
    for (i, (&x, &y)) in query.iter().zip(target).enumerate() {
        if x == y {
            continue;
        }
        let (xi, yi) = (usize::from(x / 64), usize::from(y / 64));
        let (xb, yb) = (1u64 << (x % 64), 1u64 << (y % 64));
        if to[xi] & xb != 0 || from[yi] & yb != 0 {
            return None;
        }
        from[xi] |= xb;
        to[yi] |= yb;
        if COUNT_RUNS {
            groups += usize::from(score == 0 || i != previous_end);
            previous_end = i + 1;
        }
        score += 1;
    }
    Some(Diagonal { score, groups })
}

// Build a feasible script across the *whole* trimmed core instead of
// extrapolating a burst or a quiet stretch. Skip equal runs and reconnect
// across short edits. False anchors can make the script dearer, never cheaper
// than the optimum. Dense or unrecognizable inputs keep the normal schedule.
fn sparse_bound(mut a: &[u8], mut b: &[u8]) -> Option<usize> {
    const ANCHOR: usize = 4;
    const LOOKAHEAD: usize = 16;
    let limit = a.len() / 16;
    if a.len() < 4096 || b.len() - a.len() > limit {
        return None;
    }

    // Visit anchors in increasing order of the longer skip. Prefer a
    // substitution to a change of diagonal when the skips are tied.
    fn reconnect(a: &[u8], b: &[u8]) -> Option<(usize, usize)> {
        for i in 1..=LOOKAHEAD {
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

    let mut cost = 0;
    while cost <= limit {
        let Some((i, j)) = reconnect(a, b) else {
            let tail = a.len().max(b.len());
            return (tail <= LOOKAHEAD + ANCHOR).then_some(cost + tail);
        };
        // Pair the skipped bytes on the diagonal and insert/delete the
        // remainder. Don't charge an entire cluster for two nearby edits.
        let changed = a[..i].iter().zip(&b[..j]).filter(|(x, y)| x != y).count();
        cost += changed + i.abs_diff(j);
        a = &a[i + ANCHOR..];
        b = &b[j + ANCHOR..];
        let matched = common_end::<false>(a, b);
        a = &a[matched..];
        b = &b[matched..];
    }
    None
}

// A large mandatory gap makes even a narrow-slack Myers pass wide. Try
// the linear proof only on skewed multiword cores. Failure is inconclusive.
fn embedded(short: &[u8], long: &[u8]) -> bool {
    long.len() - short.len() >= short.len() && subsequence_blocks(short, long, |_, _| {}).is_some()
}

// Earliest matches leave the most room for all remaining bytes. In a nonempty
// trimmed core, a successful pass alternates skips and match blocks, then has
// a trailing skip because the last bytes disagree.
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
