use super::{AlignError, EqualityPair, check_lengths, end_offset, global};
use crate::kernel::{self, Block, Fresh, Profile, Sequence, Workspace};
use crate::search::{Budget, anchored_extent};
use crate::word;
use std::ops::ControlFlow;

/// Reusable query for scoring substrings of many targets.
///
/// Borrows the query and builds its equality masks once. Distance calls
/// use independent scratch storage. [`Self::endpoints_at_most`] reuses
/// scratch across calls. No target, endpoint or path is retained.
/// Use [`Self::with_equalities`] for additional byte matches or
/// [`super::infix_distance`] for a single literal search.
///
/// ```
/// let query = rust_edlib::InfixQuery::new(b"ACGT")?;
/// assert_eq!(query.distance(b"TACGT")?, 0);
/// assert_eq!(query.distance_at_most(b"ACCT", 1)?, Some(1));
/// assert_eq!(query.distance_at_most(b"TT", 1)?, None);
/// # Ok::<(), rust_edlib::AlignError>(())
/// ```
pub struct InfixQuery<'a> {
    query: &'a [u8],
    profile: Option<Profile>,
    literal: bool,
    blocks: Vec<Block>,
}

impl<'a> InfixQuery<'a> {
    /// Prepare a query, using literal byte equality.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions or profile
    /// cannot be accommodated.
    pub fn new(query: &'a [u8]) -> Result<Self, AlignError> {
        Self::with_equalities(query, &[])
    }

    /// Prepare a query with additional symmetric byte equalities.
    ///
    /// Identical bytes always match. A pair matches in either order, but
    /// pairs do not chain: `A = B` and `B = C` do not imply `A = C`.
    /// Only `query` is borrowed; the pairs are folded into the masks once.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions or profile
    /// cannot be accommodated.
    ///
    /// ```
    /// use rust_edlib::{EqualityPair, InfixQuery};
    ///
    /// let query = InfixQuery::with_equalities(
    ///     b"A",
    ///     &[EqualityPair::new(b'B', b'A'), EqualityPair::new(b'B', b'C')],
    /// )?;
    /// assert_eq!(query.distance_at_most(b"B", 0)?, Some(0));
    /// assert_eq!(query.distance(b"C")?, 1);
    /// # Ok::<(), rust_edlib::AlignError>(())
    /// ```
    pub fn with_equalities(query: &'a [u8], pairs: &[EqualityPair]) -> Result<Self, AlignError> {
        check_lengths(query.len(), 0)?;
        let profile = if query.is_empty() {
            None
        } else {
            Some(Profile::new(Sequence::new(query), pairs)?)
        };
        Ok(Self {
            query,
            profile,
            literal: pairs.is_empty(),
            blocks: Vec::new(),
        })
    }

    /// Prepare shared masks only if at least two independent infix searches
    /// need them at cutoff `k`. Supply target lengths in bytes. This stops
    /// reading lengths once it can decide, and never retains the iterator.
    ///
    /// `None` means to score the targets independently with [`super::score`],
    /// not that they missed the cutoff. For an unrestricted search use
    /// `query.len()` as `k`. For repeated searches without known target
    /// lengths, use [`Self::with_equalities`] instead.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the query profile cannot be built.
    pub fn for_batch(
        query: &'a [u8],
        target_lengths: impl IntoIterator<Item = usize>,
        k: usize,
        pairs: &[EqualityPair],
    ) -> Result<Option<Self>, AlignError> {
        let m = query.len();
        if m == 0 || (pairs.is_empty() && (k == 0 || m == 1)) {
            return Ok(None);
        }
        let mut needs_masks = target_lengths.into_iter().filter(|&n| {
            let budget = Budget::semiglobal(m, n, Some(k));
            n != 0 && !budget.impossible() && !budget.gap_only()
        });
        if needs_masks.nth(1).is_none() {
            return Ok(None);
        }
        Self::with_equalities(query, pairs).map(Some)
    }

    /// Minimum distance to any substring, including the empty substring.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if dimensions or scratch
    /// storage cannot be accommodated.
    pub fn distance(&self, target: &[u8]) -> Result<usize, AlignError> {
        Ok(self
            .distance_at_most(target, self.query.len())?
            .expect("the empty substring is within the query-length bound"))
    }

    /// Minimum distance if at most `k`, or `None` if the cutoff is missed.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if dimensions or scratch
    /// storage cannot be accommodated.
    pub fn distance_at_most(&self, target: &[u8], k: usize) -> Result<Option<usize>, AlignError> {
        score(self.query, target, k, Some(self), &mut Fresh)
    }

    /// Visit every exclusive `end` whose best suffix of `target[..end]`
    /// has distance `score <= k`. Ends are visited in increasing order,
    /// including overlaps, ties and end zero when `k >= query.len()`.
    /// The cutoff stays fixed even after an exact match.
    ///
    /// Return `ControlFlow::Break(())` to stop. Each call starts a fresh
    /// search and reuses the query masks and any previously allocated band.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if dimensions or scratch
    /// storage cannot be accommodated.
    ///
    /// ```
    /// use std::ops::ControlFlow;
    /// let mut query = rust_edlib::InfixQuery::new(b"abc")?;
    /// let mut hits = Vec::new();
    /// let flow = query.endpoints_at_most(b"_abc_", 1, |end, score| {
    ///     hits.push((end, score));
    ///     ControlFlow::Continue(())
    /// })?;
    /// assert!(flow.is_continue());
    /// assert_eq!(hits, [(3, 1), (4, 0), (5, 1)]);
    /// # Ok::<(), rust_edlib::AlignError>(())
    /// ```
    pub fn endpoints_at_most(
        &mut self,
        target: &[u8],
        k: usize,
        mut visit: impl FnMut(usize, usize) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, AlignError> {
        check_lengths(self.query.len(), target.len())?;
        let Some(profile) = &self.profile else {
            for end in 0..=target.len() {
                if visit(end, 0).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            return Ok(ControlFlow::Continue(()));
        };
        if profile.len.saturating_sub(target.len()) > k {
            return Ok(ControlFlow::Continue(()));
        }
        if profile.blocks > 1 && self.blocks.capacity() == 0 {
            self.blocks = profile.scratch()?;
        }
        Ok(kernel::infix_endpoints(
            profile,
            target,
            k,
            &mut self.blocks,
            visit,
        ))
    }
}

pub(super) fn score(
    query: &[u8],
    target: &[u8],
    k: usize,
    prepared: Option<&InfixQuery<'_>>,
    work: &mut impl Workspace,
) -> Result<Option<usize>, AlignError> {
    let (m, n) = (query.len(), target.len());
    check_lengths(m, n)?;
    let budget = Budget::semiglobal(m, n, Some(k));
    if budget.impossible() {
        return Ok(None);
    }
    if m == 0 || n == 0 {
        return Ok(Some(m));
    }
    let literal = prepared.is_none_or(|p| p.literal);
    if literal {
        if k == 0 {
            return Ok(find_exact(query, target).map(|_| 0));
        }
        if let [byte] = query {
            count!(exact_verify_bytes: n);
            return Ok(Some(usize::from(!target.contains(byte))));
        }
        if budget.gap_only() {
            return global::distance_at_most(query, target, k, work);
        }
        if prepared.is_none() && m <= word::WIDTH {
            return Ok(short_literal::<false>(query, target, budget).map(|hit| hit.0));
        }
    }
    let literal = literal.then_some(query);
    if let Some(profile) = prepared.and_then(|p| p.profile.as_ref()) {
        return score_profile(profile, target, budget, literal);
    }
    let profile = work.profile::<true>(Sequence::new(query), &[])?;
    work.run(profile, |profile, blocks| {
        search(profile, target, budget, literal, blocks)
    })
}

// The literal continuation can use byte search. With extra equalities, keep
// the masks in play until an exact match or the last end.
pub(super) fn score_profile(
    profile: &Profile,
    target: &[u8],
    budget: Budget,
    literal_query: Option<&[u8]>,
) -> Result<Option<usize>, AlignError> {
    Ok(search(profile, target, budget, literal_query, &mut profile.scratch()?))
}

fn search(
    profile: &Profile,
    target: &[u8],
    budget: Budget,
    literal_query: Option<&[u8]>,
    blocks: &mut Vec<Block>,
) -> Option<usize> {
    let m = profile.len;
    // Score only: seek a strict improvement over the feasible empty span.
    let empty = budget.cutoff.is_none().then_some(m);
    let hit = budget.doubling(m - 1, |k| {
        if let Some(query) = literal_query {
            first_literal(query, target, profile, k, blocks).map(|hit| hit.0)
        } else {
            kernel::semiglobal(profile, target.iter().copied(), k, true, blocks)
        }
    });
    hit.or(empty)
}

#[inline]
pub(super) fn short_literal<const LOCATE: bool>(
    query: &[u8],
    target: &[u8],
    budget: Budget,
) -> Option<(usize, usize)> {
    let k = budget.ceiling();
    let (score, end) = if query.len() == 1 {
        (1, 0) // The empty prefix already costs one.
    } else {
        attempt!(k, word::infix::<LOCATE>(query, target, k))?
    };
    Some(finish_literal(query, target, score, end))
}

/// First optimal literal score and exclusive end within this pass's bound.
#[inline]
pub(super) fn first_literal(
    query: &[u8],
    target: &[u8],
    profile: &Profile,
    k: usize,
    blocks: &mut Vec<Block>,
) -> Option<(usize, usize)> {
    let bytes = target.iter().copied();
    let (score, end) = kernel::semiglobal_first(profile, bytes, k, true, 1, blocks)?;
    Some(finish_literal(query, target, score, end))
}

// Only an exact match can improve on one edit. That hit consumed at least
// m - 1 bytes, so the first unchecked length-m window ends at end + 1.
// Keep the overlap, and keep the original end if later hits merely tie.
// Inline so score-only callers discard the absolute endpoint calculation.
#[inline(always)]
fn finish_literal(query: &[u8], target: &[u8], score: usize, end: usize) -> (usize, usize) {
    if score == 1 && end < target.len() {
        count!(exact_continuations: 1);
        if let Some(offset) = find_exact(query, &target[end + 1 - query.len()..]) {
            return (0, end + 1 + offset);
        }
    }
    (score, end)
}

/// Earliest start for a literal end known to cost exactly one edit.
pub(super) fn one_edit_start(query: &[u8], prefix: &[u8]) -> usize {
    let Some(base) = prefix.len().checked_sub(query.len()) else {
        return 0; // The minimum length m - 1 already uses the whole prefix.
    };
    // Strip the common suffix. A skipped target byte can always slide
    // left through matching bytes, so try skipping at the last mismatch.
    let window = &prefix[base..];
    let i = query
        .iter()
        .zip(window)
        .rposition(|(a, b)| a != b)
        .expect("a one-edit end cannot be exact");
    count!(start_bytes: query.len() - i);
    // Check longest first: m + 1 (skip), m (substitute), otherwise m - 1.
    if base != 0 {
        count!(start_bytes: i + 1);
        if prefix[base - 1..base + i] == query[..=i] {
            return base - 1;
        }
    }
    count!(start_bytes: i);
    if window[..i] == query[..i] {
        base
    } else {
        base + 1
    }
}

/// Select once for all tied ends. Exact hits span m bytes. At score m
/// no byte matches, so every span up to m ties; take the longest one.
#[inline]
pub(super) fn direct_start(m: usize, score: usize) -> Option<impl Fn(usize) -> usize> {
    (score == 0 || score == m).then_some(move |end: usize| end.saturating_sub(m))
}

/// Earliest start for one known optimal infix end.
#[inline]
pub(super) fn start(
    query: &[u8],
    prefix: &[u8],
    pairs: &[EqualityPair],
    score: usize,
    blocks: &mut Vec<Block>,
) -> Result<usize, AlignError> {
    let (m, end) = (query.len(), prefix.len());
    if end == 0 || end == m - score {
        return Ok(0); // Only start zero can supply the minimum required length.
    }
    if let Some(start) = direct_start(m, score) {
        return Ok(start(end));
    }
    let profile = Profile::new(Sequence::reversed(query), pairs)?;
    Ok(reverse_start(&profile, prefix, score, blocks))
}

fn reverse_start(profile: &Profile, prefix: &[u8], score: usize, blocks: &mut Vec<Block>) -> usize {
    let extent = anchored_extent(profile.len, prefix.len(), score);
    let window = prefix.iter().rev().take(extent).copied();
    #[cfg(edlib_counters)]
    let _phase = crate::counters::Phase::Reverse.start();
    let (reverse_score, len) = kernel::anchored_last(profile, window, score, blocks)
        .expect("the selected optimal end has an optimal start");
    debug_assert_eq!(reverse_score, score);
    prefix.len() - len
}

/// Multiple ends, 0 < score < m. At most the first can have length m - score,
/// so the ordinary recovery would always build the reverse profile here.
pub(super) fn tied_starts(
    query: &[u8],
    target: &[u8],
    pairs: &[EqualityPair],
    score: usize,
    ends: &[isize],
    starts: &mut Vec<usize>,
    blocks: &mut Vec<Block>,
) -> Result<(), AlignError> {
    let m = query.len();
    count!(start_bytes: m - 1);
    if query[1..] == query[..m - 1] {
        uniform_starts(query, target, pairs, score, ends, starts);
        return Ok(());
    }
    let profile = Profile::new(Sequence::reversed(query), pairs)?;

    // Every eligible suffix fits in m + score. Equal full windows imply
    // equal costs at *every* eligible length, including the longest optimum.
    // A truncated source could hide a longer answer: never copy from one.
    let width = m + score;
    let mut source = 0;
    let mut trials = 1;
    let mut shift = 0;
    let mut mask_cursor = 0;
    for (i, &inclusive) in ends.iter().enumerate() {
        let end = end_offset(inclusive);
        let old = end_offset(ends[source]);
        if i != 0 && old >= width {
            let delta = end - old;
            // At the same shift, the overlapping part was just proved equal.
            let len = if shift == delta {
                width.min(end - end_offset(ends[i - 1]))
            } else {
                width
            };
            let a = &target[old - len..old];
            let b = &target[end - len..end];
            count!(start_probes: 1, start_bytes: len);
            // Even a failed alias probe can read a full profile row per
            // byte. Never scan the same position of the newer window twice
            // this way. A continuing shift only needs the unscanned suffix.
            let same = if a == b {
                true
            } else if !pairs.is_empty() && end - len >= mask_cursor {
                mask_cursor = end - len;
                equal_masks(&profile, a, b, &mut mask_cursor)
            } else {
                false
            };
            if same {
                count!(start_reuses: 1);
                starts.push(starts[source] + delta);
                shift = delta;
                source += 1;
                continue;
            }
            // A period can contain several distinct optimal ends. Give
            // successive anchors 1, 2, 4, ... chances to find their phase,
            // so a single interruption doesn't poison a whole window.
            // Only the hit rate depends on which shifts we try.
            if shift != 0 || delta >= width {
                source = i;
                trials = 1;
            } else if i - source == trials {
                source = i;
                trials *= 2;
            }
            shift = 0;
        } else {
            source = i;
        }
        starts.push(if end == m - score {
            0
        } else {
            reverse_start(&profile, &target[..end], score, blocks)
        });
    }
    Ok(())
}

// Equalities need not be transitive. Compare the actual query masks rather
// than asking whether the two target symbols match each other.
fn equal_masks(profile: &Profile, a: &[u8], b: &[u8], cursor: &mut usize) -> bool {
    a.iter().zip(b).all(|(&x, &y)| {
        *cursor += 1;
        count!(start_bytes: 1);
        x == y || {
            count!(start_mask_words: profile.blocks);
            profile.row(x) == profile.row(y)
        }
    })
}

// For a uniform query, a length L containing c matching bytes costs
// max(m,L) - min(m,c): align as many matches as possible, then substitute
// and pay the length gap. Thus min(m,end) is optimal. Extending it left
// stays optimal for at most score more bytes, up to the first nonmatch.
fn uniform_starts(
    query: &[u8],
    target: &[u8],
    pairs: &[EqualityPair],
    score: usize,
    ends: &[isize],
    starts: &mut Vec<usize>,
) {
    // With just one query symbol, nonzero rows are precisely that symbol
    // and its direct partners. No reverse mask allocation is needed.
    count!(profiles: 1);
    let layout = kernel::ProfileLayout::new([Sequence::new(&query[..1])], pairs);
    let (mut start, mut scanned) = (0, 0);
    for &inclusive in ends {
        let split = end_offset(inclusive).saturating_sub(query.len());
        start = start.max(split.saturating_sub(score));
        scanned = scanned.max(start);
        count!(start_bytes: split - scanned, start_uniform: 1);
        while scanned < split {
            if layout.indices[target[scanned] as usize] == 0 {
                start = scanned + 1;
            }
            scanned += 1;
        }
        starts.push(start);
    }
}

/// Literal infix search after the empty-input and length-gap checks.
/// Returns the first match in linear time and constant space.
pub(super) fn find_exact(query: &[u8], target: &[u8]) -> Option<usize> {
    const EDGE: usize = 8;
    let m = query.len();
    debug_assert!(m > 0 && m <= target.len());
    if let [byte] = query {
        return target.iter().position(|b| {
            count!(exact_windows: 1);
            b == byte
        });
    }
    if m < EDGE {
        // Two (possibly overlapping) fixed-width comparisons cover the
        // window, without a variable-length comparison at every offset.
        fn small<const N: usize>(query: &[u8], target: &[u8]) -> Option<usize> {
            let first = &query[..N];
            let last = &query[query.len() - N..];
            target.windows(query.len()).position(|window| {
                count!(exact_windows: 1);
                &window[..N] == first && &window[window.len() - N..] == last
            })
        }
        return if m < 4 {
            small::<2>(query, target)
        } else {
            small::<4>(query, target)
        };
    }

    // Filter both ends before charging for a full comparison. Allow a near
    // miss followed by a hit even when the target barely fits the query.
    let first = query.first_chunk::<EDGE>();
    let last = query.last_chunk::<EDGE>();
    let mut budget = target.len() + m;
    let mut probe = 0;
    for (start, window) in target.windows(m).enumerate() {
        count!(exact_windows: 1);
        if window.first_chunk::<EDGE>() != first
            || window.last_chunk::<EDGE>() != last
            || window[probe] != query[probe]
        {
            continue;
        }
        if budget < m {
            return two_way(query, target, start);
        }
        count!(exact_verify_bytes: m.saturating_sub(2 * EDGE));
        if m <= 2 * EDGE || window[EDGE..m - EDGE] == query[EDGE..m - EDGE] {
            return Some(start);
        }
        // Repeated flanks can hide the only distinguishing byte. Check it
        // first on later candidates, within the same linear work budget.
        probe = EDGE
            + window[EDGE..m - EDGE]
                .iter()
                .zip(&query[EDGE..])
                .position(|(a, b)| a != b)
                .unwrap();
        count!(exact_verify_bytes: probe - EDGE + 1);
        budget -= m;
    }
    None
}

// Crochemore–Perrin Two-Way search, starting at the first unchecked window.
// The later of the two maximal suffixes gives the critical split.
fn two_way(query: &[u8], target: &[u8], mut start: usize) -> Option<usize> {
    count!(exact_fallbacks: 1);
    let m = query.len();
    let (split, period) = maximal_suffix(query, false).max(maximal_suffix(query, true));
    let (shift, overlap) = if query[..split] == query[period..period + split] {
        // The suffix period extends across the split. After shifting by it,
        // the matched suffix already proves the new window's prefix.
        (period, m - period)
    } else {
        // The full period is longer than either half.
        (split.max(m - split) + 1, 0)
    };

    let mut known = 0;
    while start <= target.len() - m {
        let window = &target[start..start + m];
        let mut i = split.max(known);
        while i < m && window[i] == query[i] {
            i += 1;
        }
        count!(
            exact_windows: 1,
            exact_verify_bytes: i - split.max(known) + usize::from(i < m)
                + if i == m { split.saturating_sub(known) } else { 0 },
        );
        if i < m {
            start += i - split + 1;
            known = 0;
        } else if known >= split || window[known..split] == query[known..split] {
            return Some(start);
        } else {
            start += shift;
            known = overlap;
        }
    }
    None
}

// Start and period of the lexicographically maximal suffix in this byte order.
fn maximal_suffix(query: &[u8], reverse_order: bool) -> (usize, usize) {
    let (mut best, mut next, mut matched, mut period) = (0, 1, 0, 1);
    while next + matched < query.len() {
        let a = query[best + matched];
        let b = query[next + matched];
        if a == b {
            matched += 1;
            if matched == period {
                next += period;
                matched = 0;
            }
        } else if (a < b) != reverse_order {
            best = next;
            next += 1;
            matched = 0;
            period = 1;
        } else {
            next += matched + 1;
            matched = 0;
            period = next - best;
        }
    }
    (best, period)
}
