use super::{AlignError, EqualityPair, check_lengths, global};
use crate::kernel::{self, Block, Profile, Sequence};
use crate::search::{Budget, anchored_extent};

/// Reusable literal query for scoring substrings of many targets.
///
/// Borrows the query and builds its equality masks once. Each search uses
/// independent scratch storage. No target, endpoint or path is retained.
/// Use [`super::infix_distance`] for a single search.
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
}

impl<'a> InfixQuery<'a> {
    /// Prepare a query, using literal byte equality.
    ///
    /// # Errors
    /// Returns [`AlignError::InputTooLong`] if the dimensions or profile
    /// cannot be accommodated.
    pub fn new(query: &'a [u8]) -> Result<Self, AlignError> {
        check_lengths(query.len(), 0)?;
        let profile = if query.is_empty() {
            None
        } else {
            Some(Profile::new(Sequence::new(query), &[])?)
        };
        Ok(Self { query, profile })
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
        score(self.query, target, k, self.profile.as_ref())
    }
}

pub(super) fn score(
    query: &[u8],
    target: &[u8],
    k: usize,
    prepared: Option<&Profile>,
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
    if k == 0 {
        return Ok(find_exact(query, target).map(|_| 0));
    }
    if let [byte] = query {
        return Ok(Some(usize::from(!target.contains(byte))));
    }
    if budget.gap_only() {
        return global::distance_at_most(query, target, k);
    }
    let owned;
    let profile = match prepared {
        Some(profile) => profile,
        None => {
            owned = Profile::new(Sequence::new(query), &[])?;
            &owned
        }
    };
    // Score only: seek a strict improvement over the feasible empty span.
    let empty = budget.cutoff.is_none().then_some(m);
    let mut blocks = profile.scratch()?;
    let hit = budget.doubling(m - 1, |k| {
        kernel::semiglobal_first(profile, target.iter().copied(), k, true, 1, &mut blocks)
    });
    let Some((score, end)) = hit else {
        return Ok(empty);
    };
    // Only an exact match can improve on one edit. The first unexamined
    // end is end + 1, so retain the preceding m - 1 bytes for overlaps.
    if score == 1 && end < n && find_exact(query, &target[end + 1 - m..]).is_some() {
        return Ok(Some(0));
    }
    Ok(Some(score))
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
    if score == 0 {
        return Ok(end - m);
    }
    if score == m {
        // Even one matching byte anywhere would yield a span costing m - 1.
        // With no matches, every span of length <= m costs exactly m.
        return Ok(end.saturating_sub(m));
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
