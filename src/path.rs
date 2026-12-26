use std::mem::size_of;

use crate::aligner::{AlignError, EditOperation, EqualityPair, Run};
use crate::kernel::tiles::History;
use crate::kernel::{
    Band, Block, Fresh, Profile, Scratch, Sequence, Trace, Workspace, distance_global, global,
    trace_single,
};
use crate::search::Budget;

mod cuts;

const WORD_BITS: usize = u64::BITS as usize;
pub(crate) const TRACE_BYTES: usize = 1024 * 1024;

#[cfg(test)]
#[test]
fn configured_zero_saved_recovery() {
    let q = [b'A'; 8192];
    let t = [b'B'; 8192];
    let pairs = [EqualityPair::new(b'A', b'B')];
    let budget = Budget::global(q.len(), t.len(), None);
    let (score, runs) = find_global::<Vec<Run>>(&q, &t, &pairs, budget, 0, false)
        .unwrap()
        .unwrap();
    assert_eq!(score, 0);
    assert_eq!(
        runs,
        [Run {
            op: EditOperation::Match,
            len: q.len()
        }]
    );
}

#[test]
fn widened_literal_traces_reserve_only_the_active_band() {
    // The first open pass uses 128. Cross each doubling boundary and
    // finish with a distance that needs the full rectangle.
    let query = [b'A'; 1000];
    let profile = Profile::new(Sequence::new(&query), &[]).unwrap();
    let n = query.len();
    let budget = Budget::global(n, n, None);
    for d in [128usize, 129, 256, 257, 512, 513, n] {
        let mut target = query;
        target[n - d..].fill(b'C');
        let (score, recorded) = score_for_traceback(&query, &target, &profile, budget, true, false)
            .unwrap()
            .unwrap();
        assert_eq!(score, d);
        let Recorded::Trace(trace) = recorded else {
            panic!("expected a recorded leaf");
        };
        let limit = d.next_power_of_two().min(n);
        let words = crate::kernel::trace_capacity(&profile, n, limit).words;
        assert_eq!(trace.block_capacity(), words * n, "distance {d}");
    }
}

/// A monomorphized output of the same forward traversal and backward leaves.
pub(crate) trait Output: Sized {
    // Unit paths preserve the historical placement across Hirschberg leaves.
    const LEGACY_SPLIT_TIES: bool = false;

    type Tail;

    fn single(operation: EditOperation, count: usize) -> Result<Self, AlignError>;
    fn buffer(m: usize, n: usize, distance: usize) -> Result<Self, AlignError>;
    fn begin_leaf(&mut self) -> (usize, Self::Tail);
    fn finish_leaf(&mut self, first: usize, tail: Self::Tail) -> Result<(), AlignError>;

    // Forward appends pass 0. A backward leaf may only coalesce operations
    // written since `first`, until its first forward run is known.
    fn append_run(&mut self, first: usize, op: EditOperation, len: usize)
    -> Result<(), AlignError>;

    #[inline]
    fn append_step(&mut self, first: usize, op: EditOperation) -> Result<(), AlignError> {
        self.append_run(first, op, 1)
    }
}

impl Output for Vec<EditOperation> {
    const LEGACY_SPLIT_TIES: bool = true;

    type Tail = ();

    fn single(operation: EditOperation, count: usize) -> Result<Self, AlignError> {
        let mut path = crate::kernel::buffer(count)?;
        path.resize(count, operation);
        Ok(path)
    }

    fn buffer(m: usize, n: usize, distance: usize) -> Result<Self, AlignError> {
        operation_buffer(m, n, distance)
    }

    #[inline]
    fn begin_leaf(&mut self) -> (usize, ()) {
        (self.len(), ())
    }

    #[inline]
    fn finish_leaf(&mut self, first: usize, (): ()) -> Result<(), AlignError> {
        self[first..].reverse();
        Ok(())
    }

    fn append_run(&mut self, _: usize, op: EditOperation, len: usize) -> Result<(), AlignError> {
        let end = self
            .len()
            .checked_add(len)
            .ok_or(AlignError::InputTooLong)?;
        debug_assert!(end <= self.capacity());
        self.resize(end, op);
        Ok(())
    }

    #[inline]
    fn append_step(&mut self, _: usize, op: EditOperation) -> Result<(), AlignError> {
        self.push(op);
        Ok(())
    }
}

impl Output for Vec<Run> {
    type Tail = Option<Run>;

    fn single(op: EditOperation, len: usize) -> Result<Self, AlignError> {
        let mut runs = crate::kernel::buffer(usize::from(len != 0))?;
        if len != 0 {
            runs.push(Run { op, len });
        }
        Ok(runs)
    }

    fn buffer(_: usize, _: usize, _: usize) -> Result<Self, AlignError> {
        // Allocate for the actual runs, not for the path length or score.
        Ok(Vec::new())
    }

    fn begin_leaf(&mut self) -> (usize, Option<Run>) {
        // Hold the preceding run aside so a coalescing boundary never
        // requires allocating a temporary extra slot just to merge into it.
        let tail = self.pop();
        (self.len(), tail)
    }

    fn finish_leaf(&mut self, first: usize, tail: Option<Run>) -> Result<(), AlignError> {
        if let Some(Run { op, len }) = tail {
            self.append_run(first, op, len)?;
        }
        self[first..].reverse();
        Ok(())
    }

    #[inline]
    fn append_run(
        &mut self,
        first: usize,
        op: EditOperation,
        len: usize,
    ) -> Result<(), AlignError> {
        if len == 0 {
            return Ok(());
        }
        if self.len() > first {
            let last = self.last_mut().unwrap();
            if last.op == op {
                // Every step consumes at least one byte of the checked dimensions.
                last.len += len;
                return Ok(());
            }
        }
        if self.len() == self.capacity() {
            self.try_reserve(1).map_err(|_| AlignError::InputTooLong)?;
        }
        self.push(Run { op, len });
        Ok(())
    }
}

/// A global traceback with one byte on the shorter side. It pairs that byte
/// once and uses only gaps of the same type on either side of the pairing.
pub(crate) struct OneByte {
    gap: EditOperation,
    diagonal: EditOperation,
    before: usize,
    after: usize,
}

impl OneByte {
    pub(crate) fn literal(query: &[u8], target: &[u8]) -> Self {
        Self::find(query, target, &[], false)
    }

    fn find(query: &[u8], target: &[u8], pairs: &[EqualityPair], split: bool) -> Self {
        let (byte, long, gap) = if query.len() == 1 {
            (query[0], target, EditOperation::Delete)
        } else {
            debug_assert_eq!(target.len(), 1);
            (target[0], query, EditOperation::Insert)
        };
        let (before, matched) = if pairs.is_empty() {
            one_byte_position(long, |&b| b == byte, split)
        } else {
            let mut equal = [false; 256];
            equal[usize::from(byte)] = true;
            for &EqualityPair { first, second } in pairs {
                if first == byte {
                    equal[usize::from(second)] = true;
                } else if second == byte {
                    equal[usize::from(first)] = true;
                }
            }
            one_byte_position(long, |&b| equal[usize::from(b)], split)
        };
        Self {
            gap,
            diagonal: if matched {
                EditOperation::Match
            } else {
                EditOperation::Mismatch
            },
            before,
            after: long.len() - 1 - before,
        }
    }

    pub(crate) fn score(&self) -> usize {
        self.before + self.after + usize::from(self.diagonal == EditOperation::Mismatch)
    }

    pub(crate) fn run_count(&self) -> usize {
        1 + usize::from(self.before != 0) + usize::from(self.after != 0)
    }

    pub(crate) fn runs(self) -> impl Iterator<Item = Run> {
        [
            Run {
                op: self.gap,
                len: self.before,
            },
            Run {
                op: self.diagonal,
                len: 1,
            },
            Run {
                op: self.gap,
                len: self.after,
            },
        ]
        .into_iter()
        .filter(|run| run.len != 0)
    }
}

fn one_byte_position(long: &[u8], equal: impl Fn(&u8) -> bool, split: bool) -> (usize, bool) {
    // Backward traceback prefers gaps over a diagonal, leaving the first
    // match (or the first byte on a miss) inside a leaf.
    if !split {
        return long
            .iter()
            .position(equal)
            .map_or((0, false), |i| (i, true));
    }

    // Hirschberg tries row 0 before row 1: the right half wins if it has a
    // match, or if both halves miss. Locate that leaf with the last match,
    // then search its unvisited prefix for the first match within the leaf.
    let last = long.iter().rposition(&equal);
    let pivot = last.unwrap_or(long.len() - 1);
    let (mut start, mut len) = (0, long.len());
    while !trace_fits(1, len) {
        let middle = len / 2;
        if pivot - start < middle {
            len = middle;
        } else {
            start += middle;
            len -= middle;
        }
    }
    match last {
        Some(i) => (
            start + long[start..i].iter().position(equal).unwrap_or(i - start),
            true,
        ),
        None => (start, false),
    }
}

/// Score and recover one global path. Never called for a locations or distance task.
/// `prefix` prepends already matched bytes without shifting the recovered output.
pub(crate) fn find_global<O: Output>(
    query: &[u8],
    target: &[u8],
    pairs: &[EqualityPair],
    budget: Budget,
    prefix: usize,
    predicted: bool,
) -> Result<Option<(usize, O)>, AlignError> {
    let (m, n) = (query.len(), target.len());
    let buffer = |d| {
        let mut output = O::buffer(prefix + m, prefix + n, d)?;
        if prefix != 0 {
            output.append_run(0, EditOperation::Match, prefix)?;
        }
        Ok::<O, AlignError>(output)
    };
    if m.min(n) == 1 {
        let split = O::LEGACY_SPLIT_TIES && m == 1 && !trace_fits(1, n);
        let single = OneByte::find(query, target, pairs, split);
        let score = single.score();
        if budget.cutoff.is_some_and(|k| score > k) {
            return Ok(None);
        }
        if score == 0 {
            return Ok(Some((0, O::single(EditOperation::Match, prefix + m)?)));
        }
        let mut output = buffer(score)?;
        for Run { op, len } in single.runs() {
            output.append_run(0, op, len)?;
        }
        return Ok(Some((score, output)));
    }
    // Distance zero has no DP replay to save. Literal equality suffices even
    // with extra equality pairs; differing bytes must still go through Myers.
    if query == target {
        return Ok(Some((0, O::single(EditOperation::Match, prefix + m)?)));
    }

    let profile = Profile::new(Sequence::new(query), pairs)?;
    // Only literal runs permit a different optimal crossing at a tile edge.
    let allow_tiles = !O::LEGACY_SPLIT_TIES && pairs.is_empty();
    let Some((d, recorded)) =
        score_for_traceback(query, target, &profile, budget, allow_tiles, predicted)?
    else {
        return Ok(None);
    };
    match recorded {
        // An unrecorded bounded hit uses ordinary reconstruction, even for
        // a custom-equality zero. Recorded zeros need only a single match.
        Recorded::ScoreOnly => {}
        _ if d == 0 => {
            drop(recorded);
            drop(profile);
            return Ok(Some((0, O::single(EditOperation::Match, prefix + m)?)));
        }
        Recorded::Trace(trace) => {
            // Even at distance one, a saved trace fixes the gap placement.
            drop(profile);
            let mut output = buffer(d)?;
            if allow_tiles && d <= m.min(n) / 4 {
                append_literal_runs(query, target, d, &trace, &mut output)?;
            } else {
                append_traceback(m, n, d, &trace, &mut output)?;
            }
            return Ok(Some((d, output)));
        }
        Recorded::Tiles(history) => {
            let mut output = buffer(d)?;
            if history.recover(&profile, query, target, d, &mut output)? {
                return Ok(Some((d, output)));
            }
            // History was consumed. Discard the whole partial result, including
            // any merged prefix, before rebuilding at the already proven score.
        }
        Recorded::Checkpoints {
            mut cuts,
            mut blocks,
        } => {
            // A single edit reproduces split ties without a reverse sweep.
            // Otherwise an exhausted plan also falls back to the known score.
            if d > 1 && !cuts.is_empty() {
                drop(profile);
                cuts.resolve(query, target, pairs, d, &mut blocks)?;
                drop(blocks);
                let mut output = buffer(d)?;
                cuts.append(
                    query,
                    target,
                    &mut Recovery::new(pairs),
                    d,
                    (0, 0, 0),
                    &mut output,
                )?;
                return Ok(Some((d, output)));
            }
        }
    }

    // No usable recording. Resolve a single edit with the original masks,
    // then free them before reserving a potentially large unit path.
    if d == 1 {
        let edit = one_edit(query, target, (!pairs.is_empty()).then_some(&profile));
        drop(profile);
        let mut output = buffer(d)?;
        edit.append(&mut output)?;
        return Ok(Some((d, output)));
    }
    let mut output = buffer(d)?;
    append_alignment(
        query,
        target,
        &mut Recovery::new(pairs),
        d,
        Some(profile),
        &mut output,
    )?;
    Ok(Some((d, output)))
}

// Only a successful pass can hand off a recording. The forward profile stays
// with the caller; only the reverse checkpoint sweep reuses scoring scratch.
enum Recorded {
    ScoreOnly,
    Trace(Trace),
    Tiles(History),
    Checkpoints {
        cuts: cuts::Cuts,
        blocks: Vec<Block>,
    },
}

// Use only for a logical leaf. The backend's width bound covers all saved
// columns, even on a miss. Allocation refusal leaves the full leaf available.
fn compact_leaf(profile: &Profile, n: usize, k: usize) -> Option<Trace> {
    let width = crate::kernel::trace_capacity(profile, n, k).words;
    if width == profile.blocks {
        return None;
    }
    Trace::new(width, n).ok()
}

fn score_for_traceback(
    query: &[u8],
    target: &[u8],
    profile: &Profile,
    budget: Budget,
    allow_tiles: bool,
    predicted: bool,
) -> Result<Option<(usize, Recorded)>, AlignError> {
    let (m, n) = (query.len(), target.len());
    let seq = Sequence::new(target);
    let mut blocks = profile.scratch()?;
    let limit = budget.cutoff;
    if trace_fits(profile.blocks, n) {
        // An inconclusive diagonal certificate is not a miss. Avoid reserving
        // the full rectangle until we know that the restrictive bound holds.
        if let Some(k) = limit
            && (k == 0 || !diagonal_fits(query, target, k - budget.lower))
        {
            let Some(d) = distance_global(profile, seq, k, &mut blocks) else {
                return Ok(None);
            };
            // The prepass proved d, so replay only that band and reuse its
            // scratch. Refusal still has the original known-score recovery.
            if allow_tiles
                && d > 1
                && let Some(mut trace) = compact_leaf(profile, n, d)
            {
                #[cfg(edlib_counters)]
                let _phase = crate::counters::Phase::Replay.start();
                let hit = global(profile, seq, d, n, &mut blocks, Some(&mut trace))
                    .expect("an optimal path must survive its exact bound");
                debug_assert_eq!(hit.distance(m, d), Some(d));
                return Ok(Some((d, Recorded::Trace(trace))));
            }
            return Ok(Some((d, Recorded::ScoreOnly)));
        }
        let mut trace = Trace::default();
        let distance = if profile.blocks == 1 {
            trace.reset_leaf(1, n)?;
            // The complete column recurrence is exact, independently of k.
            let score = trace_single(profile, seq, &mut trace) as usize;
            (score <= budget.ceiling()).then_some(score)
        } else {
            // Skip the first recording on open literal leaves with at most
            // one word of mandatory gap. Start exactly at the old second
            // bound, 2 * (gap + 64), so no later attempt moves.
            let mut compact = allow_tiles && budget.lower <= WORD_BITS;
            let slack = if compact && limit.is_none() {
                budget.lower + 2 * WORD_BITS
            } else {
                WORD_BITS
            };
            budget
                .trace_leaf(slack, |k| {
                    // A miss widens the band, often still well short of
                    // the rectangle. Ask the selected kernel for its new
                    // width. reset_leaf releases the previous allocation
                    // before growing it. Once full, reuse it on every retry.
                    if compact {
                        let width = crate::kernel::trace_capacity(profile, n, k).words;
                        compact = width < profile.blocks && trace.reset_leaf(width, n).is_ok();
                    }
                    if !compact && let Err(err) = trace.reset_leaf(profile.blocks, n) {
                        return Some(Err(err));
                    }
                    global(profile, seq, k, n, &mut blocks, Some(&mut trace))?
                        .distance(m, k)
                        .map(Ok)
                })
                .transpose()?
        };
        return Ok(distance.map(|d| (d, Recorded::Trace(trace))));
    }

    let first_bound = budget.first_pass(m.max(n), None);
    let capacity = crate::kernel::trace_capacity(profile, n, first_bound);
    // A predicted hit can reuse its exact band rather than searching for
    // splits again. Don't buy that history for a hard cutoff: misses are
    // common there, and the original cut plan needs less storage.
    let tiled = allow_tiles && (predicted || limit.is_none());
    // Only the cut plan persists across misses. Once chosen, even an
    // exhausted plan stays on the distance-only path rather than retrying tiles.
    let mut cuts = None;
    Ok(budget.search_global(profile, seq, None, |k, _| {
        // Try a compact trace only on the first pass. Portable recording
        // avoids doubtful tight hits; strips keep their own rounding policy.
        if k == first_bound
            && trace_fits(capacity.words, n)
            && (capacity.strip_slack.is_some()
                || limit.is_none_or(|bound| diagonal_fits(query, target, bound - budget.lower)))
            && let Ok(mut trace) = Trace::new(capacity.words, n)
        {
            // Spending strip slack adds no words and never widens a cutoff.
            let k =
                limit.unwrap_or_else(|| (k + capacity.strip_slack.unwrap_or(0)).min(budget.upper));
            let d = global(profile, seq, k, n, &mut blocks, Some(&mut trace))?.distance(m, k)?;
            return Some((d, Recorded::Trace(trace)));
        }
        if tiled
            && cuts.is_none()
            && let Some(mut history) = History::plan(profile, n, k, TRACE_BYTES)
        {
            let d = history.score(profile, seq, k, &mut blocks)?;
            return Some((d, Recorded::Tiles(history)));
        }
        let cuts = cuts.get_or_insert_with(|| cuts::Cuts::new(m, n));
        let d = cuts.score(profile, seq, k, &mut blocks)?;
        let recorded = Recorded::Checkpoints {
            cuts: std::mem::take(cuts),
            blocks: std::mem::take(&mut blocks),
        };
        Some((d, recorded))
    }))
}

// The mandatory gap has already been charged. Compare complete chunks
// so the mismatch count can vectorize, but stop once the script is too dear.
fn diagonal_fits(query: &[u8], target: &[u8], mut slack: usize) -> bool {
    for (a, b) in query.chunks(64).zip(target.chunks(64)) {
        let edits = a.iter().zip(b).filter(|(x, y)| x != y).count();
        if edits > slack {
            return false;
        }
        slack -= edits;
    }
    true
}

/// Reconstructs an optimal global path for the selected query/target span.
///
/// `distance` is the exact distance already found by the distance kernel. All
/// recursive children retain that invariant; no unbounded scalar DP is needed.
/// `profile`, when present, is the caller's forward profile of `query` with `pairs`.
pub(crate) fn reconstruct<O: Output>(
    query: &[u8],
    target: &[u8],
    pairs: &[EqualityPair],
    distance: usize,
    profile: Option<Profile>,
) -> Result<O, AlignError> {
    let mut output = O::buffer(query.len(), target.len(), distance)?;
    append_alignment(
        query,
        target,
        &mut Recovery::new(pairs),
        distance,
        profile,
        &mut output,
    )?;
    Ok(output)
}

fn operation_buffer(m: usize, n: usize, distance: usize) -> Result<Vec<EditOperation>, AlignError> {
    let difference = m.abs_diff(n);
    let excess = distance
        .checked_sub(difference)
        .expect("an optimal distance is at least the length difference");
    // A path has at most floor((m + n + distance) / 2) operations. This
    // equivalent expression avoids overflowing m + n and reserves only once.
    let capacity = m
        .max(n)
        .checked_add(excess / 2)
        .ok_or(AlignError::InputTooLong)?;
    crate::kernel::buffer(capacity)
}

// Sibling leaves are traced in order, so only one trace is live per path.
pub(crate) struct Recovery<'a, W = Fresh> {
    pairs: &'a [EqualityPair],
    trace: Trace,
    work: W,
}

impl<'a> Recovery<'a> {
    pub(crate) fn new(pairs: &'a [EqualityPair]) -> Self {
        Self {
            pairs,
            trace: Trace::default(),
            work: Fresh,
        }
    }
}

impl Recovery<'static, Scratch> {
    pub(crate) fn pieces() -> Self {
        Self {
            pairs: &[],
            trace: Trace::default(),
            work: Scratch::default(),
        }
    }

    /// Append a certified piece without scoring the enclosing problem again.
    pub(crate) fn append(
        &mut self,
        query: &[u8],
        target: &[u8],
        distance: usize,
        output: &mut Vec<Run>,
    ) -> Result<(), AlignError> {
        if distance > 1
            && distance <= crate::word::BAND
            && query.len().min(target.len()) > crate::word::WIDTH
            && trace_fits(1, query.len().max(target.len()))
        {
            return crate::word::replay(query, target, distance, &mut self.trace, output);
        }
        append_alignment(query, target, self, distance, None, output)
    }
}

// Compare a query prefix against the same number of target bytes. Even when
// scanning backward the profile is forward, indexed by the original query row.
fn matching_end<const REVERSE: bool>(
    query: &[u8],
    target: &[u8],
    masks: Option<&Profile>,
) -> usize {
    let len = query.len().min(target.len());
    let matched = if let Some(profile) = masks {
        let equal = |&i: &usize| profile.matches(i, target[i]);
        if REVERSE {
            (0..len).rev().take_while(equal).count()
        } else {
            (0..len).take_while(equal).count()
        }
    } else {
        crate::aligner::global::common_end::<REVERSE>(query, target)
    };
    count!(direct_bytes: (matched + 1).min(len));
    matched
}

struct OneEdit {
    op: EditOperation,
    before: usize,
    after: usize,
}

impl OneEdit {
    fn append(self, output: &mut impl Output) -> Result<(), AlignError> {
        output.append_run(0, EditOperation::Match, self.before)?;
        output.append_step(0, self.op)?;
        output.append_run(0, EditOperation::Match, self.after)
    }
}

// Exactly one edit. The equal-length mismatch is unique. For a gap, the
// unshifted prefix must match before it and the shifted suffix after it.
// Thus the prefix length is the rightmost valid gap, preferred by backward
// leaf traceback. An insertion also keeps that choice across splits: at
// column h the smaller row h (gap still to come) wins over h+1.
fn one_edit(query: &[u8], target: &[u8], masks: Option<&Profile>) -> OneEdit {
    count!(direct_tracebacks: 1);
    let (m, n) = (query.len(), target.len());
    let edit = |op, before| OneEdit {
        op,
        before,
        after: m.max(n) - before - 1,
    };
    let last = matching_end::<false>(query, target, masks);
    if m == n {
        return edit(EditOperation::Mismatch, last);
    }
    if m > n {
        return edit(EditOperation::Insert, last);
    }
    if trace_fits(m.div_ceil(WORD_BITS), n) {
        return edit(EditOperation::Delete, last);
    }

    // Deletion instead prefers row h-1 over h, so follow the leaf containing
    // the FIRST valid gap. The suffix beyond `last` is already known to match.
    // A child containing the deletion always has one fewer row than columns.
    let shift = matching_end::<true>(&query[..last], &target[1..][..last], masks);
    let first = last - shift;
    let (mut start, mut end) = (0, n);
    while !trace_fits((end - start - 1).div_ceil(WORD_BITS), end - start) {
        let middle = start + (end - start) / 2;
        if first < middle {
            end = middle;
        } else {
            start = middle;
        }
    }
    edit(EditOperation::Delete, last.min(end - 1))
}

/// `profile`, when present, is the forward profile of exactly `query` and
/// `recovery.pairs`. It is consumed here, before either recursive child.
fn append_alignment<O: Output>(
    query: &[u8],
    target: &[u8],
    recovery: &mut Recovery<'_, impl Workspace>,
    distance: usize,
    profile: Option<Profile>,
    output: &mut O,
) -> Result<(), AlignError> {
    if query.is_empty() {
        return output.append_run(0, EditOperation::Delete, target.len());
    }
    if target.is_empty() {
        return output.append_run(0, EditOperation::Insert, query.len());
    }
    if distance == 0 {
        debug_assert_eq!(query.len(), target.len());
        return output.append_run(0, EditOperation::Match, query.len());
    }

    if distance == 1 {
        let masks = match (recovery.pairs, profile) {
            ([], _) => None,
            (_, Some(profile)) => Some(profile),
            (pairs, None) => Some(Profile::new(Sequence::new(query), pairs)?),
        };
        let edit = one_edit(query, target, masks.as_ref());
        drop(masks);
        return edit.append(output);
    }

    let blocks = (query.len() - 1) / WORD_BITS + 1;
    // A one-column matrix cannot be divided further. Its trace is linear in
    // the query even when it exceeds the usual small-trace memory threshold.
    let fits = trace_fits(blocks, target.len());
    if fits || target.len() == 1 {
        #[cfg(edlib_counters)]
        let _phase = crate::counters::Phase::Replay.start();
        let profile = match profile {
            Some(profile) => profile,
            None => recovery
                .work
                .profile::<true>(Sequence::new(query), recovery.pairs)?,
        };
        debug_assert_eq!(profile.len, query.len());
        let trace = &mut recovery.trace;
        trace.reset_leaf(blocks, target.len())?;
        let score = recovery.work.run(profile, |profile, frontier| {
            if blocks == 1 {
                Some(trace_single(profile, Sequence::new(target), trace))
            } else {
                global(
                    profile,
                    Sequence::new(target),
                    distance,
                    target.len(),
                    frontier,
                    Some(trace),
                )
                .expect("a known optimal path must remain in the global band")
                .value(query.len())
            }
        })?;
        debug_assert_eq!(
            score,
            Some(isize::try_from(distance).map_err(|_| AlignError::InputTooLong)?)
        );
        append_traceback(query.len(), target.len(), distance, trace, output)?;
        if !fits {
            // The one-column exception applies only to this leaf.
            *trace = Trace::default();
        }
        return Ok(());
    }

    let middle = target.len() / 2;
    let (row, left_distance) = split(query, target, recovery, distance, profile)?;
    // The split bands are gone before either child starts.
    append_alignment(
        &query[..row],
        &target[..middle],
        recovery,
        left_distance,
        None,
        output,
    )?;
    append_alignment(
        &query[row..],
        &target[middle..],
        recovery,
        distance - left_distance,
        None,
        output,
    )
}

fn trace_fits(blocks: usize, columns: usize) -> bool {
    trace_fits_budget(blocks, columns, TRACE_BYTES)
}

fn trace_fits_budget(blocks: usize, columns: usize, budget: usize) -> bool {
    // This logical leaf threshold also fixes the legacy split tie rules.
    // Charge the original index even for physically implicit one-word columns.
    size_of::<crate::kernel::Block>()
        .checked_mul(blocks)
        .and_then(|bytes| bytes.checked_add(size_of::<(usize, std::ops::Range<usize>)>()))
        .and_then(|bytes| bytes.checked_mul(columns))
        .is_some_and(|bytes| bytes < budget)
}

// Only literal global runs may choose another optimum. An equal diagonal
// preserves the prefix score, so the whole common suffix lies on an optimal
// path and survives band pruning. Decode neighbors only at actual edits.
#[inline(never)]
fn append_literal_runs(
    query: &[u8],
    target: &[u8],
    mut score: usize,
    trace: &Trace,
    output: &mut impl Output,
) -> Result<(), AlignError> {
    let (mut row, mut col) = (query.len(), target.len());
    let (first, tail) = output.begin_leaf();
    while row != 0 && col != 0 {
        let same = matching_end::<true>(&query[..row], &target[..col], None);
        if same != 0 {
            output.append_run(first, EditOperation::Match, same)?;
            row -= same;
            col -= same;
            if row == 0 || col == 0 {
                break;
            }
        }
        score -= 1;
        let op = if trace.can_insert(row, col) {
            row -= 1;
            EditOperation::Insert
        } else if trace.scores(row, col - 1).0 == Some(score as isize) {
            col -= 1;
            EditOperation::Delete
        } else {
            row -= 1;
            col -= 1;
            EditOperation::Mismatch
        };
        output.append_step(first, op)?;
    }
    debug_assert_eq!(score, row.max(col));
    output.append_run(first, EditOperation::Insert, row)?;
    output.append_run(first, EditOperation::Delete, col)?;
    output.finish_leaf(first, tail)
}

#[inline(never)]
fn append_traceback<O: Output>(
    mut row: usize,
    mut column: usize,
    distance: usize,
    trace: &Trace,
    output: &mut O,
) -> Result<(), AlignError> {
    let mut score = isize::try_from(distance).map_err(|_| AlignError::InputTooLong)?;
    let (first, tail) = output.begin_leaf();
    while row != 0 && column != 0 {
        // The current cell is retained. Its positive vertical delta tests an
        // insertion without decoding another score. Other predecessors may
        // be absent from the band. Preserve insertion/deletion/diagonal order.
        let lower_score = score.checked_sub(1);
        if lower_score.is_some() && trace.can_insert(row, column) {
            output.append_step(first, EditOperation::Insert)?;
            row -= 1;
            score -= 1;
        } else {
            let (left, diagonal) = trace.scores(row, column - 1);
            if lower_score.is_some() && left == lower_score {
                output.append_step(first, EditOperation::Delete)?;
                column -= 1;
                score -= 1;
            } else {
                let diagonal =
                    diagonal.expect("an optimal traceback must have a retained predecessor");
                debug_assert!(diagonal == score || Some(diagonal) == lower_score);
                output.append_step(
                    first,
                    if diagonal == score {
                        EditOperation::Match
                    } else {
                        EditOperation::Mismatch
                    },
                )?;
                row -= 1;
                column -= 1;
                score = diagonal;
            }
        }
    }
    debug_assert_eq!(score as usize, row.max(column));
    output.append_run(first, EditOperation::Insert, row)?;
    output.append_run(first, EditOperation::Delete, column)?;
    // Only this child's appended suffix is backward.
    output.finish_leaf(first, tail)
}

fn split(
    query: &[u8],
    target: &[u8],
    recovery: &mut Recovery<'_, impl Workspace>,
    distance: usize,
    forward: Option<Profile>,
) -> Result<(usize, usize), AlignError> {
    // Ordinary splits release a sibling's trace before allocating. Across
    // bounded partition pieces retain one leaf (never two) for reuse.
    let work = &mut recovery.work;
    if work.reusable().is_none() {
        recovery.trace = Trace::default();
    }
    let pairs = recovery.pairs;
    let profile = match forward {
        Some(profile) => profile,
        None => work.profile::<true>(Sequence::new(query), pairs)?,
    };
    let middle = target.len() / 2;
    #[cfg(edlib_counters)]
    let _phase = crate::counters::Phase::Split.start();
    // Keep the full target length: pruning depends on the far endpoint.
    // Even one-word split passes retain their column for split_rows.
    let mut forward_blocks = work.frontier::<false>(profile.blocks)?;
    let mut reverse_blocks = work.frontier::<true>(profile.blocks)?;
    let left = global(
        &profile,
        Sequence::new(target),
        distance,
        middle,
        &mut forward_blocks,
        None,
    )
    .expect("a known optimal path must cross the forward split column");
    work.release(profile);
    let reverse_profile = work.profile::<true>(Sequence::reversed(query), pairs)?;
    let right = global(
        &reverse_profile,
        Sequence::reversed(target),
        distance,
        target.len() - middle,
        &mut reverse_blocks,
        None,
    )
    .expect("a known optimal path must cross the reverse split column");
    work.release(reverse_profile);
    let crossing = split_rows(query.len(), target.len(), middle, distance, left, right)
        .next()
        .expect("an optimum crosses the retained split columns");
    work.restore::<false>(forward_blocks);
    work.restore::<true>(reverse_blocks);
    Ok(crossing)
}

fn split_rows<'a>(
    m: usize,
    n: usize,
    middle: usize,
    distance: usize,
    left: Band<'a>,
    right: Band<'a>,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    let rows = |band: Band<'_>| {
        (
            band.first * WORD_BITS + 1,
            ((band.first + band.blocks.len()) * WORD_BITS).min(m),
        )
    };
    let (lf, ll) = rows(left);
    let (rf, rl) = rows(right);
    let first = lf.max(m - rl).max(1);
    let last = ll.min(m - rf).min(m - 1);
    // Original Hirschberg tie order: increasing interior rows, then 0, then m.
    (first..=last).chain([0, m]).filter_map(move |row| {
        let f = if row == 0 {
            middle
        } else {
            left.value(row)? as usize
        };
        let r = if row == m {
            n - middle
        } else {
            right.value(m - row)? as usize
        };
        (f <= distance && r == distance - f).then_some((row, f))
    })
}
