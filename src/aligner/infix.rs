use super::{AlignError, EqualityPair, check_lengths, global};
use crate::kernel::{self, Block, Profile, Sequence};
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
        score(self.query, target, k, Some(self))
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
            return Ok(Some(usize::from(!target.contains(byte))));
        }
        if budget.gap_only() {
            return global::distance_at_most(query, target, k);
        }
        if prepared.is_none() && m <= word::WIDTH {
            let hit = attempt!(budget.ceiling(), word::infix(query, target, k));
            return Ok(hit.map(|(score, end)| finish_literal(query, target, score, end)));
        }
    }
    let owned;
    let profile = match prepared.and_then(|p| p.profile.as_ref()) {
        Some(profile) => profile,
        None => {
            owned = Profile::new(Sequence::new(query), &[])?;
            &owned
        }
    };
    score_profile(profile, target, budget, literal.then_some(query))
}

// The literal continuation can use byte search. With extra equalities, keep
// the masks in play until an exact match or the last end.
pub(super) fn score_profile(
    profile: &Profile,
    target: &[u8],
    budget: Budget,
    literal_query: Option<&[u8]>,
) -> Result<Option<usize>, AlignError> {
    let m = profile.len;
    // Score only: seek a strict improvement over the feasible empty span.
    let empty = budget.cutoff.is_none().then_some(m);
    let mut blocks = profile.scratch()?;
    let hit = budget.doubling(m - 1, |k| {
        let bytes = target.iter().copied();
        let Some(query) = literal_query else {
            return kernel::semiglobal(profile, bytes, k, true, &mut blocks);
        };
        let (score, end) = kernel::semiglobal_first(profile, bytes, k, true, 1, &mut blocks)?;
        Some(finish_literal(query, target, score, end))
    });
    Ok(hit.or(empty))
}

// Only an exact match can improve on one edit. The first unexamined
// end is end + 1, so retain the preceding m - 1 bytes for overlaps.
#[inline]
fn finish_literal(query: &[u8], target: &[u8], score: usize, end: usize) -> usize {
    let m = query.len();
    if score == 1 && end < target.len() && find_exact(query, &target[end + 1 - m..]).is_some() {
        0
    } else {
        score
    }
}

/// Select once for all tied ends. Exact hits span m bytes. At score m
/// no byte matches, so every span up to m ties; take the longest one.
#[inline]
pub(super) fn direct_start(m: usize, score: usize) -> Option<impl Fn(usize) -> usize> {
    (score == 0 || score == m).then_some(move |end: usize| end.saturating_sub(m))
}

/// Earliest start for a known optimal infix end. `prefix` ends at that
/// exclusive offset. Share the reverse profile and band across ambiguous ties.
#[inline]
pub(super) fn start(
    query: &[u8],
    prefix: &[u8],
    pairs: &[EqualityPair],
    score: usize,
    reverse: &mut Option<Profile>,
    blocks: &mut Vec<Block>,
) -> Result<usize, AlignError> {
    let (m, end) = (query.len(), prefix.len());
    if end == 0 || end == m - score {
        return Ok(0); // Only start zero can supply the minimum required length.
    }
    if let Some(start) = direct_start(m, score) {
        return Ok(start(end));
    }

    let profile = match reverse {
        Some(profile) => profile,
        None => reverse.insert(Profile::new(Sequence::reversed(query), pairs)?),
    };
    let extent = anchored_extent(m, end, score);
    let window = prefix.iter().rev().take(extent).copied();
    count!(reverse_searches: 1);
    let (reverse_score, len) = kernel::anchored_last(profile, window, score, blocks)
        .expect("the selected optimal end has an optimal start");
    debug_assert_eq!(reverse_score, score);
    Ok(end - len)
}

/// Literal infix search after the empty-input and length-gap checks.
/// Returns the first match in linear time and constant space.
pub(super) fn find_exact(query: &[u8], target: &[u8]) -> Option<usize> {
    const EDGE: usize = 8;
    let m = query.len();
    debug_assert!(m > 0 && m <= target.len());
    if let [byte] = query {
        return target.iter().position(|b| b == byte);
    }
    if m < EDGE {
        return target.windows(m).position(|window| window == query);
    }

    // Filter both ends before charging for a full comparison. Allow a near
    // miss followed by a hit even when the target barely fits the query.
    let first = query.first_chunk::<EDGE>();
    let last = query.last_chunk::<EDGE>();
    let mut budget = target.len() + m;
    let mut probe = 0;
    for (start, window) in target.windows(m).enumerate() {
        if window.first_chunk::<EDGE>() != first
            || window.last_chunk::<EDGE>() != last
            || window[probe] != query[probe]
        {
            continue;
        }
        if budget < m {
            return two_way(query, target, start);
        }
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
        budget -= m;
    }
    None
}

// Crochemore–Perrin Two-Way search, starting at the first unchecked window.
// The later of the two maximal suffixes gives the critical split.
fn two_way(query: &[u8], target: &[u8], mut start: usize) -> Option<usize> {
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
